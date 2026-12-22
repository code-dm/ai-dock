//! 工具清单的在线更新：从 CDN 下载签名清单，验签后保存到 `~/.aidock/catalog.json`。
//!
//! 选用规则：
//!
//! * 在线清单（保存在本机的那份）有效，并且版本不低于内置清单时，用在线清单；否则用内置清单。
//!   两者的版本号都是“所在提交的历史提交数”，可以直接比较。刚升级的 AIDock 自带更新的清单，就用自带的。
//! * 保存在本机的文件不可信，每次读取都重新验签、检查有效期、校验每一条内容。
//! * 过期的在线清单不再使用，退回内置清单；但文件会留着，用来拒绝比它更旧的清单（防回滚）。
//! * 看不懂的条目只跳过那一条，内置清单里有同名的就用内置的。
//! * 更新失败不影响使用，继续用现有的。
//!
//! 没有内置公钥或构建时没有给出域名（`AIDOCK_DOMAIN`）时，或者环境变量 `AIDOCK_CATALOG_URL` 设为 `off` 时，只用内置清单，不联网。

use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use aidock_types::{
    Category, Detect, Method, Platform, PlatformRecipe, Platforms, Recipe, SignedCatalog, Source,
};

use crate::builtin;
use crate::catalog::{self, CatalogError, Header, Skipped, TrustedKey, Verified};
use crate::download::Downloader;
use crate::engine::Engine;
use crate::recipe::RecipeError;
use crate::state::{State, ToolState, now_secs};

/// 官网域名，发布时由 CI 给出。没有时不在线更新，避免连到不属于我们的域名。
const DOMAIN: Option<&str> = option_env!("AIDOCK_DOMAIN");
const FILE: &str = "catalog.json";
/// 每个工具不到 2 KB，1 MB 足够放几百个。
const MAX_SIZE: usize = 1024 * 1024;

/// 多久检查一次更新。
const INTERVAL: Duration = Duration::from_secs(6 * 3600);
/// 更新失败后多久再试。
const RETRY: Duration = Duration::from_secs(30 * 60);

const DELISTED: &str =
    "这个工具不在当前的工具清单里，可能已经下架，或者需要升级 AIDock。仍然可以打开和卸载";

#[derive(Debug, thiserror::Error)]
pub enum UpdateError {
    #[error("没有启用在线更新")]
    Disabled,
    #[error("{0}")]
    Network(String),
    #[error("服务器返回的不是工具清单")]
    NotACatalog,
    #[error("{0}")]
    Catalog(#[from] CatalogError),
    #[error("无法保存清单：{0}")]
    Io(#[from] io::Error),
}

/// 当前可用的工具清单。
#[derive(Debug, Clone, Default)]
pub struct ToolList {
    pub recipes: Vec<Recipe>,
    /// 0 表示不知道（本地构建时没有完整的 git 历史）。
    pub version: u64,
    pub origin: Origin,
    /// 在线清单里被跳过的条目。
    pub skipped: Vec<Skipped>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Origin {
    Builtin(Why),
    Online { expires_at: i64 },
}

/// 为什么没有用在线清单。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Why {
    Disabled,
    /// 还没有成功下载过。
    Missing,
    /// 内置清单更新（AIDock 刚升级）。
    Newer,
    /// 本机保存的在线清单不能用：过期、被改动等。
    Rejected(String),
}

impl Default for Origin {
    fn default() -> Origin {
        Origin::Builtin(Why::Disabled)
    }
}

impl Origin {
    pub fn describe(&self, now: i64) -> String {
        match self {
            Origin::Online { expires_at } => {
                format!(
                    "在线清单，还有 {} 天到期",
                    (expires_at - now).max(0) / 86_400
                )
            }
            Origin::Builtin(Why::Disabled) => "内置清单（没有启用在线更新）".into(),
            Origin::Builtin(Why::Missing) => "内置清单（还没有下载过在线清单）".into(),
            Origin::Builtin(Why::Newer) => "内置清单（比在线清单新）".into(),
            Origin::Builtin(Why::Rejected(e)) => format!("内置清单（保存的在线清单不能用：{e}）"),
        }
    }
}

impl ToolList {
    /// 可以安装的工具。
    pub fn find(&self, id: &str) -> Option<&Recipe> {
        self.recipes.iter().find(|r| r.id == id)
    }

    /// 可以打开和卸载的工具：除了清单里的，还包括 [`ToolList::delisted`]。
    pub fn find_installed(&self, id: &str, engine: &Engine) -> Option<Recipe> {
        self.find(id)
            .cloned()
            .or_else(|| self.delisted(engine).into_iter().find(|r| r.id == id))
    }

    /// 通过 AIDock 装过、但已经不在清单里的工具。只能用来检测、打开和卸载，**不能安装**。
    pub fn delisted(&self, engine: &Engine) -> Vec<Recipe> {
        let Some(platform) = engine.environment().platform else {
            return vec![];
        };
        let state = State::load(engine.home()).unwrap_or_default();
        state
            .tools
            .iter()
            .filter(|(id, _)| self.find(id).is_none())
            .map(|(id, tool)| {
                // 内置清单里还有它时信息更全，例如静默卸载参数
                let mut r = builtin::find(id)
                    .ok()
                    .flatten()
                    .filter(|r| r.platforms.get(platform).is_some())
                    .unwrap_or_else(|| recipe_from_state(id, tool, platform));
                r.notes = Some(DELISTED.into());
                r
            })
            .collect()
    }
}

/// 根据安装记录拼出检测、打开和卸载所需的信息。
fn recipe_from_state(id: &str, tool: &ToolState, platform: Platform) -> Recipe {
    let mut detect = Detect::default();
    let mut category = Category::Chat;
    let name = match tool {
        ToolState::Npm {
            package, commands, ..
        } => {
            category = Category::Coding;
            detect.command = commands.first().map(|c| format!("{c} --version"));
            package.clone()
        }
        ToolState::MacApp {
            path, bundle_id, ..
        } => {
            detect.bundle_id = Some(bundle_id.clone());
            path.file_stem()
                .map_or(id.into(), |n| n.to_string_lossy().into_owned())
        }
        ToolState::MacPkg { bundle_id, .. } => {
            detect.bundle_id = Some(bundle_id.clone());
            id.to_string()
        }
        ToolState::Msix { name, .. } => {
            detect.appx_name = Some(name.clone());
            id.to_string()
        }
        ToolState::WinApp { display_name, .. } => {
            detect.registry_display_name = Some(display_name.clone());
            display_name.clone()
        }
    };
    // 来源留空：即使误用来安装，引擎也会拒绝
    let pr = PlatformRecipe {
        source: Source::Web { url: String::new() },
        method: Method::Shortcut,
        min_os: None,
        x64_min_os: None,
        depends: vec![],
        verify: Default::default(),
        detect,
    };
    let (macos, windows) = match platform {
        Platform::Macos => (Some(pr), None),
        Platform::Windows => (None, Some(pr)),
    };
    Recipe {
        id: id.into(),
        name,
        description: "通过 AIDock 安装的工具".into(),
        category,
        homepage: String::new(),
        notes: None,
        platforms: Platforms { macos, windows },
    }
}

/// 本机保存的在线清单，以及更新它所需的信息。
pub struct Store {
    file: PathBuf,
    keys: Vec<TrustedKey>,
    url: String,
    builtin_version: u64,
}

impl Store {
    pub fn new(home: &Path) -> Store {
        let var = std::env::var("AIDOCK_CATALOG_URL").ok();
        // 换地址不影响安全：清单仍然要用内置公钥验签
        let url = var
            .clone()
            .filter(|u| u.starts_with("https://"))
            .or_else(|| {
                let domain = DOMAIN.filter(|d| !d.is_empty())?;
                Some(format!("https://dl.{domain}/aidock/catalog.json"))
            });
        let off = var.as_deref() == Some("off") || url.is_none();
        Store {
            // 不放在 cache 目录：清理空间时不能丢，否则防回滚就失效了
            file: home.join(FILE),
            keys: if off { vec![] } else { builtin::catalog_keys() },
            url: url.unwrap_or_default(),
            builtin_version: builtin::BUILTIN_VERSION,
        }
    }

    /// 选出当前该用的清单。只读本机文件，不联网。
    pub fn load(&self) -> Result<ToolList, RecipeError> {
        self.load_at(now_secs() as i64)
    }

    fn load_at(&self, now: i64) -> Result<ToolList, RecipeError> {
        let mut recipes = builtin::recipes()?;
        let why = match self.saved(now) {
            Ok(v) if v.catalog.version >= self.builtin_version => {
                let c = v.catalog;
                // 看不懂的条目改用内置的；其余的以在线清单为准，包括被删掉的
                recipes.retain(|r| v.skipped.iter().any(|s| s.id.as_ref() == Some(&r.id)));
                recipes.extend(c.recipes);
                recipes.sort_by(|a, b| a.id.cmp(&b.id));
                return Ok(ToolList {
                    recipes,
                    version: c.version,
                    origin: Origin::Online {
                        expires_at: c.expires_at,
                    },
                    skipped: v.skipped,
                });
            }
            Ok(_) => Why::Newer,
            Err(why) => why,
        };
        Ok(ToolList {
            recipes,
            version: self.builtin_version,
            origin: Origin::Builtin(why),
            skipped: vec![],
        })
    }

    fn saved(&self, now: i64) -> Result<Verified, Why> {
        if self.keys.is_empty() {
            return Err(Why::Disabled);
        }
        let signed = match self.read() {
            Ok(s) => s,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Err(Why::Missing),
            Err(e) => return Err(Why::Rejected(e.to_string())),
        };
        catalog::verify(&signed, &self.keys, now, None).map_err(|e| Why::Rejected(e.to_string()))
    }

    fn read(&self) -> io::Result<SignedCatalog> {
        let mut bytes = Vec::new();
        std::fs::File::open(&self.file)?
            .take(MAX_SIZE as u64 + 1)
            .read_to_end(&mut bytes)?;
        serde_json::from_slice(&bytes)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "文件已损坏"))
    }

    /// 本机接受过的最新清单。过期了也算；被改动过、验签不通过的不算。
    fn accepted(&self) -> Option<Header> {
        catalog::verify_header(&self.read().ok()?, &self.keys).ok()
    }

    /// 是否该检查更新了。
    pub fn is_stale(&self) -> bool {
        let age = std::fs::metadata(&self.file)
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.elapsed().ok());
        age.is_none_or(|a| a > INTERVAL)
    }

    /// 下载并保存最新的在线清单，最多等待 `limit`。失败时本机已有的清单保持不变。
    pub async fn update(&self, engine: &Engine, limit: Duration) -> Result<(), UpdateError> {
        self.update_at(engine.downloader(), limit, now_secs() as i64)
            .await
    }

    async fn update_at(
        &self,
        dl: &Downloader,
        limit: Duration,
        now: i64,
    ) -> Result<(), UpdateError> {
        if self.keys.is_empty() {
            return Err(UpdateError::Disabled);
        }
        let body = tokio::time::timeout(limit, dl.small(&self.url, MAX_SIZE))
            .await
            .map_err(|_| UpdateError::Network("连接超时".into()))?
            .map_err(UpdateError::Network)?;
        let signed: SignedCatalog =
            serde_json::from_slice(&body).map_err(|_| UpdateError::NotACatalog)?;
        // 下载完再读：等待期间，桌面应用或命令行可能已经保存了更新的一份
        let have = self.accepted();
        let new = catalog::verify(&signed, &self.keys, now, have.map(|h| h.version))?.catalog;
        // 同一版本会定期重新签名。CDN 节点可能还在返回上次签名的那份，不要用它覆盖
        if have.is_some_and(|h| h.version == new.version && h.issued_at > new.issued_at) {
            return Ok(());
        }
        Ok(self.save(&body)?)
    }

    /// 先写临时文件再替换，避免写到一半断电留下损坏的文件。
    fn save(&self, body: &[u8]) -> io::Result<()> {
        static SEQ: AtomicU32 = AtomicU32::new(0);
        if let Some(dir) = self.file.parent() {
            std::fs::create_dir_all(dir)?;
        }
        // 桌面应用和命令行可能同时更新，各用各的临时文件
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp = self
            .file
            .with_extension(format!("{}-{n}.tmp", std::process::id()));
        let done = std::fs::write(&tmp, body).and_then(|()| std::fs::rename(&tmp, &self.file));
        if done.is_err() {
            let _ = std::fs::remove_file(&tmp);
        }
        done
    }
}

/// 桌面应用在后台一直运行：启动后更新一次，之后定期更新。只更新本机文件，不改动正在用的清单。
pub async fn keep_updated(engine: &Engine) {
    let store = Store::new(engine.home());
    loop {
        let wait = match store.update(engine, Duration::from_secs(30)).await {
            Ok(()) => INTERVAL,
            Err(UpdateError::Disabled) => return,
            Err(_) => RETRY,
        };
        tokio::time::sleep(wait).await;
    }
}

#[cfg(test)]
mod tests {
    use base64::Engine as _;
    use base64::engine::general_purpose::STANDARD as B64;
    use ed25519_dalek::{Signer, SigningKey};
    use serde_json::json;

    use super::*;
    use crate::download::test_server::{Route, start};
    use crate::engine::tests::engine;

    const NOW: i64 = 1_800_000_000;
    const DAY: i64 = 86_400;
    const LIMIT: Duration = Duration::from_secs(5);

    fn key() -> SigningKey {
        SigningKey::from_bytes(&[1; 32])
    }

    fn store(home: &Path) -> Store {
        Store {
            file: home.join(FILE),
            keys: vec![TrustedKey {
                key_id: "k1".into(),
                key: key().verifying_key(),
            }],
            url: String::new(),
            builtin_version: 10,
        }
    }

    /// 以内置清单为基础签一份在线清单；`edit` 可以改动其中的 JSON。
    fn signed(version: u64, issued_at: i64, edit: impl FnOnce(&mut serde_json::Value)) -> Vec<u8> {
        let recipes = builtin::recipes().unwrap();
        let c = catalog::build(recipes, version, issued_at, 30 * DAY).unwrap();
        let mut v = serde_json::to_value(&c).unwrap();
        edit(&mut v);
        let payload = v.to_string();
        let signature = B64.encode(key().sign(payload.as_bytes()).to_bytes());
        json!({ "key_id": "k1", "payload": payload, "signature": signature })
            .to_string()
            .into_bytes()
    }

    fn rename(v: &mut serde_json::Value, id: &str, name: &str) {
        let list = v["recipes"].as_array_mut().unwrap();
        list.iter_mut().find(|r| r["id"] == id).unwrap()["name"] = name.into();
    }

    fn remove(v: &mut serde_json::Value, id: &str) {
        v["recipes"]
            .as_array_mut()
            .unwrap()
            .retain(|r| r["id"] != id);
    }

    async fn serve(s: &mut Store, route: Route, now: i64) -> Result<(), UpdateError> {
        let server = start([("/c", route)].into());
        s.url = format!("{}/c", server.base);
        s.update_at(&Downloader::insecure_for_tests(), LIMIT, now)
            .await
    }

    fn name(l: &ToolList, id: &str) -> String {
        l.find(id).unwrap().name.clone()
    }

    #[tokio::test]
    async fn online_catalog_replaces_builtin() {
        let home = tempfile::tempdir().unwrap();
        let mut s = store(home.path());
        let before = s.load_at(NOW).unwrap();
        assert_eq!(before.origin, Origin::Builtin(Why::Missing));
        assert_eq!(before.version, 10);
        assert!(s.is_stale());

        let body = signed(11, NOW, |v| {
            rename(v, "kimi", "新名称");
            remove(v, "doubao");
        });
        serve(&mut s, Route::ok(&body), NOW).await.unwrap();
        let l = s.load_at(NOW).unwrap();
        assert!(matches!(l.origin, Origin::Online { .. }));
        assert_eq!(l.version, 11);
        assert_eq!(name(&l, "kimi"), "新名称");
        assert!(
            l.find("doubao").is_none(),
            "被删掉的不能再从内置清单里冒出来"
        );
        assert!(!s.is_stale());
        // 没有留下临时文件
        assert_eq!(std::fs::read_dir(home.path()).unwrap().count(), 1);
    }

    #[tokio::test]
    async fn failures_keep_what_we_have() {
        let home = tempfile::tempdir().unwrap();
        let mut s = store(home.path());
        let good = signed(20, NOW, |v| rename(v, "kimi", "好的"));
        serve(&mut s, Route::ok(&good), NOW).await.unwrap();

        let mut tampered: SignedCatalog = serde_json::from_slice(&signed(21, NOW, |_| {})).unwrap();
        tampered.payload = tampered.payload.replace("moonshot.cn", "evil.example");
        let mut unknown = tampered.clone();
        unknown.key_id = "k2".into();
        let expired = signed(21, NOW - 31 * DAY, |_| {});
        let huge = vec![b' '; MAX_SIZE + 1];
        let (tampered, unknown) = (
            serde_json::to_vec(&tampered).unwrap(),
            serde_json::to_vec(&unknown).unwrap(),
        );
        type Expect = fn(&UpdateError) -> bool;
        use CatalogError as C;
        use UpdateError as U;
        let cases: [(Route, Expect); 7] = [
            (Route::ok(&tampered), |e| {
                matches!(e, U::Catalog(C::BadSignature))
            }),
            (Route::ok(&unknown), |e| {
                matches!(e, U::Catalog(C::UnknownKey(_)))
            }),
            (Route::ok(&expired), |e| matches!(e, U::Catalog(C::Expired))),
            (Route::ok(&signed(19, NOW, |_| {})), |e| {
                matches!(e, U::Catalog(C::Rollback { got: 19, min: 20 }))
            }),
            (Route::ok(b"<html>"), |e| matches!(e, U::NotACatalog)),
            (Route::ok(&huge), |e| matches!(e, U::Network(_))),
            (Route::status(503), |e| matches!(e, U::Network(_))),
        ];
        for (route, expected) in cases {
            let e = serve(&mut s, route, NOW).await.unwrap_err();
            assert!(expected(&e), "{e:?}");
            assert_eq!(name(&s.load_at(NOW).unwrap(), "kimi"), "好的", "{e:?}");
        }

        // 连不上服务器；只允许 https 的客户端拒绝 http 地址
        s.url = "http://127.0.0.1:1/c".into();
        for dl in [
            Downloader::insecure_for_tests(),
            Downloader::with_user_agent("test").unwrap(),
        ] {
            let e = s.update_at(&dl, LIMIT, NOW).await.unwrap_err();
            assert!(matches!(e, U::Network(_)), "{e:?}");
        }
        assert_eq!(s.load_at(NOW).unwrap().version, 20);
    }

    #[test]
    fn saved_file_is_verified_every_time() {
        let home = tempfile::tempdir().unwrap();
        let s = store(home.path());
        let good = signed(20, NOW, |_| {});
        s.save(&good).unwrap();
        assert_eq!(s.load_at(NOW).unwrap().version, 20);

        let mut bad: SignedCatalog = serde_json::from_slice(&good).unwrap();
        bad.payload = bad.payload.replace("moonshot.cn", "evil.example");
        for body in [serde_json::to_vec(&bad).unwrap(), b"{".to_vec(), vec![]] {
            s.save(&body).unwrap();
            let l = s.load_at(NOW).unwrap();
            assert!(matches!(l.origin, Origin::Builtin(Why::Rejected(_))));
            assert_eq!(l.version, 10);
            assert_eq!(s.accepted(), None);
        }
    }

    #[tokio::test]
    async fn expired_catalog_falls_back_but_still_blocks_rollback() {
        let home = tempfile::tempdir().unwrap();
        let mut s = store(home.path());
        s.save(&signed(20, NOW, |v| rename(v, "kimi", "在线")))
            .unwrap();
        let later = NOW + 31 * DAY;
        let l = s.load_at(later).unwrap();
        assert!(matches!(&l.origin, Origin::Builtin(Why::Rejected(e)) if e.contains("过期")));
        assert_eq!(name(&l, "kimi"), "Kimi");

        let old = signed(19, later, |_| {});
        assert!(matches!(
            serve(&mut s, Route::ok(&old), later).await,
            Err(UpdateError::Catalog(CatalogError::Rollback { .. }))
        ));
        // 重新签名后（版本号不变）恢复使用
        let renewed = signed(20, later, |_| {});
        serve(&mut s, Route::ok(&renewed), later).await.unwrap();
        assert!(matches!(
            s.load_at(later).unwrap().origin,
            Origin::Online { .. }
        ));
        // 之后某个 CDN 节点还在返回上次签名的那份：不覆盖
        let stale = signed(20, later - DAY, |_| {});
        serve(&mut s, Route::ok(&stale), later).await.unwrap();
        assert_eq!(std::fs::read(&s.file).unwrap(), renewed);
    }

    #[test]
    fn newer_builtin_wins() {
        let home = tempfile::tempdir().unwrap();
        let mut s = store(home.path());
        s.save(&signed(20, NOW, |v| remove(v, "kimi"))).unwrap();
        assert!(s.load_at(NOW).unwrap().find("kimi").is_none());
        s.builtin_version = 21;
        let l = s.load_at(NOW).unwrap();
        assert_eq!((&l.origin, l.version), (&Origin::Builtin(Why::Newer), 21));
        assert!(l.find("kimi").is_some());
    }

    #[test]
    fn unknown_recipes_use_the_builtin_one() {
        let home = tempfile::tempdir().unwrap();
        let s = store(home.path());
        let body = signed(20, NOW, |v| {
            rename(v, "codex", "在线");
            for r in v["recipes"].as_array_mut().unwrap() {
                if r["id"] == "kimi" {
                    r["platforms"]["macos"]["method"] = json!({ "type": "teleport" });
                    r["name"] = "看不懂".into();
                }
            }
            let mut extra = v["recipes"][0].clone();
            extra["id"] = "brand-new".into();
            extra["category"] = "video".into();
            v["recipes"].as_array_mut().unwrap().push(extra);
        });
        s.save(&body).unwrap();
        let l = s.load_at(NOW).unwrap();
        assert_eq!(name(&l, "kimi"), "Kimi");
        assert_eq!(name(&l, "codex"), "在线");
        assert!(l.find("brand-new").is_none());
        assert_eq!(l.skipped.len(), 2);
        assert_eq!(l.recipes.len(), builtin::recipes().unwrap().len());
        assert!(l.recipes.is_sorted_by(|a, b| a.id < b.id));
    }

    #[tokio::test]
    async fn without_keys_nothing_is_downloaded_or_trusted() {
        let home = tempfile::tempdir().unwrap();
        let mut s = store(home.path());
        s.save(&signed(20, NOW, |_| {})).unwrap();
        s.keys.clear();
        let l = s.load_at(NOW).unwrap();
        assert_eq!(l.origin, Origin::Builtin(Why::Disabled));
        let server = start([("/c", Route::ok(b"x"))].into());
        s.url = format!("{}/c", server.base);
        let dl = Downloader::insecure_for_tests();
        assert!(matches!(
            s.update_at(&dl, LIMIT, NOW).await,
            Err(UpdateError::Disabled)
        ));
        assert!(server.requests.lock().unwrap().is_empty());
    }

    #[test]
    fn several_keys_can_be_trusted() {
        let home = tempfile::tempdir().unwrap();
        let mut s = store(home.path());
        s.save(&signed(20, NOW, |_| {})).unwrap();
        s.keys.insert(
            0,
            TrustedKey {
                key_id: "k0".into(),
                key: SigningKey::from_bytes(&[9; 32]).verifying_key(),
            },
        );
        assert_eq!(s.load_at(NOW).unwrap().version, 20);
        s.keys.pop();
        assert_eq!(s.load_at(NOW).unwrap().version, 10);
    }

    #[cfg(unix)]
    fn tool(id: &str) -> (String, ToolState) {
        let t = ToolState::Npm {
            package: format!("@x/{id}"),
            version: "1.0.0".into(),
            commands: vec![id.into()],
            installed_at: 0,
        };
        (id.into(), t)
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn delisted_tools_can_still_be_uninstalled() {
        let home = tempfile::tempdir().unwrap();
        let s = store(home.path());
        let e = engine(home.path(), Some(Platform::Macos));
        let state = State {
            schema: 1,
            tools: [tool("codex"), tool("only-online"), tool("claude-code")].into(),
        };
        state.save(home.path()).unwrap();
        s.save(&signed(20, NOW, |v| remove(v, "codex"))).unwrap();
        let l = s.load_at(NOW).unwrap();

        let gone = l.delisted(&e);
        let ids: Vec<_> = gone.iter().map(|r| r.id.as_str()).collect();
        assert_eq!(ids, ["codex", "only-online"]);
        assert!(gone.iter().all(|r| r.notes.as_deref() == Some(DELISTED)));
        for id in ids {
            assert!(l.find(id).is_none(), "不能再安装");
            let r = l.find_installed(id, &e).unwrap();
            let pkg =
                crate::npm::package_dir(&crate::npm::prefix(home.path()), &format!("@x/{id}"));
            std::fs::create_dir_all(&pkg).unwrap();
            assert!(e.managed(&r));
            e.uninstall(&r, &|_| {}).await.unwrap();
            assert!(!pkg.exists());
        }
        assert!(l.delisted(&e).is_empty());
        assert!(l.find_installed("codex", &e).is_none());
    }

    #[tokio::test]
    async fn records_are_enough_to_find_installed_apps() {
        let home = tempfile::tempdir().unwrap();
        let e = engine(home.path(), Some(Platform::Windows));
        let app = ToolState::WinApp {
            display_name: "Some App".into(),
            version: "1".into(),
            etag: None,
            installed_at: 0,
        };
        let r = recipe_from_state("some-app", &app, Platform::Windows);
        assert_eq!(r.name, "Some App");
        let pr = r.platforms.windows.as_ref().unwrap();
        assert_eq!(pr.detect.registry_display_name.as_deref(), Some("Some App"));
        assert!(e.install(&r, &|_| {}).await.is_err(), "不能用来安装");
    }
}
