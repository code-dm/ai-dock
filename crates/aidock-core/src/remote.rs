//! AIDock 自己的后台：客服、交流群、工具展示、灰度更新，以及匿名安装统计。
//!
//! * 后台地址在构建时由环境变量 `AIDOCK_API_URL` 给出（例如 `https://api.example.com/api/v1`）。
//!   没有配置时，这里的功能全部关闭，不联网。运行时可以用同名变量换地址，或设为 `off` 关闭。
//! * 配置没有签名，只影响展示，不能决定下载什么、怎么安装。
//! * 配置保存在 `~/.aidock/config.json`，离线时继续用上次的。
//! * 用户明确同意之前，不上报任何统计；上报失败直接丢弃，不重试、不保存。

use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::time::Duration;

use aidock_types::{InstallEvent, PublicConfig};
use serde::{Deserialize, Serialize};

use crate::download::Downloader;
use crate::state::now_secs;

const CONFIG: &str = "config.json";
const SETTINGS: &str = "settings.json";
const MAX_SIZE: usize = 256 * 1024;
const LIMIT: Duration = Duration::from_secs(20);

/// 多久更新一次配置。换群二维码、改客服信息后，用户最多晚这么久看到。
const INTERVAL: Duration = Duration::from_secs(30 * 60);

/// 用户自己的选择，保存在本机。
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// 是否同意上报匿名安装统计；`None` 表示还没有问过。
    pub stats: Option<bool>,
    /// 0-99 的随机数，决定灰度发布时先收到还是后收到新版本。
    /// 100 个人里就有一个相同，不能用来识别用户。
    pub bucket: Option<u8>,
}

impl Settings {
    /// 文件不存在或已损坏时返回默认值：重新询问，不会误当成已经同意。
    pub fn load(home: &Path) -> Settings {
        read(&home.join(SETTINGS)).unwrap_or_default()
    }

    pub fn save(&self, home: &Path) -> io::Result<()> {
        write(
            &home.join(SETTINGS),
            &serde_json::to_vec_pretty(self).map_err(io::Error::other)?,
        )
    }
}

/// 后台的地址和本机缓存。
#[derive(Debug, Clone)]
pub struct Remote {
    base: Option<String>,
    home: PathBuf,
}

impl Remote {
    pub fn new(home: &Path) -> Remote {
        let var = std::env::var("AIDOCK_API_URL").ok();
        Remote {
            base: pick_base(var.as_deref(), option_env!("AIDOCK_API_URL")),
            home: home.to_path_buf(),
        }
    }

    /// 有没有配置后台。
    pub fn enabled(&self) -> bool {
        self.base.is_some()
    }

    /// 上次从后台得到的配置，已去掉过期的群二维码。没有时返回 `None`，应改用内置的默认配置。
    pub fn config(&self) -> Option<PublicConfig> {
        self.base.as_ref()?;
        let mut c: PublicConfig = read(&self.home.join(CONFIG))?;
        c.hide_expired_qr(now_secs() as i64);
        Some(c)
    }

    /// 获取最新的配置并保存。返回内容有没有变化。
    pub async fn refresh(&self, dl: &Downloader) -> Result<bool, String> {
        let Some(base) = &self.base else {
            return Ok(false);
        };
        let body = tokio::time::timeout(LIMIT, dl.small(&format!("{base}/config"), MAX_SIZE))
            .await
            .map_err(|_| "连接超时".to_string())??;
        // 公共 Wi-Fi 的登录页等也会返回 200，不能用它覆盖已有的配置
        let new: PublicConfig =
            serde_json::from_slice(&body).map_err(|_| "服务器返回的内容不对".to_string())?;
        let file = self.home.join(CONFIG);
        if read::<PublicConfig>(&file).as_ref() == Some(&new) {
            return Ok(false);
        }
        write(&file, &body).map_err(|e| e.to_string())?;
        Ok(true)
    }

    /// 定期更新配置，内容有变化时调用 `changed`。没有配置后台时立即返回。
    pub async fn keep_updated(&self, dl: &Downloader, changed: impl Fn()) {
        while self.enabled() {
            // 失败了也按同样的间隔再试，不影响使用
            if let Ok(true) = self.refresh(dl).await {
                changed();
            }
            tokio::time::sleep(INTERVAL).await;
        }
    }

    /// 上报一次安装结果。用户没有同意时什么也不做。
    pub async fn report(&self, dl: &Downloader, event: &InstallEvent) {
        let Some(base) = &self.base else { return };
        if Settings::load(&self.home).stats != Some(true) {
            return;
        }
        if let Ok(body) = serde_json::to_vec(event) {
            let _ = tokio::time::timeout(LIMIT, dl.post(&format!("{base}/events"), body)).await;
        }
    }

    /// 检查 AIDock 更新的地址；`{{…}}` 由更新插件替换。没有配置后台时返回 `None`。
    pub fn update_url(&self) -> Option<String> {
        let base = self.base.as_ref()?;
        let mut url = format!(
            "{base}/releases/latest?target={{{{target}}}}&arch={{{{arch}}}}\
             &current_version={{{{current_version}}}}"
        );
        // 保存不了就不带：只会收到全量发布的版本，不会每次启动都换一个数
        if let Some(b) = self.bucket() {
            url.push_str(&format!("&bucket={b}"));
        }
        Some(url)
    }

    fn bucket(&self) -> Option<u8> {
        let mut s = Settings::load(&self.home);
        if let Some(b) = s.bucket.filter(|b| *b < 100) {
            return Some(b);
        }
        let b = random_percent();
        s.bucket = Some(b);
        s.save(&self.home).ok()?;
        Some(b)
    }
}

/// 运行时的变量优先；只接受 https 地址。
fn pick_base(runtime: Option<&str>, builtin: Option<&str>) -> Option<String> {
    let clean = |u: &str| {
        let u = u.trim().trim_end_matches('/');
        u.starts_with("https://").then(|| u.to_string())
    };
    match runtime.map(str::trim) {
        Some("off") => None,
        Some(u) if !u.is_empty() => clean(u),
        _ => clean(builtin?),
    }
}

/// 标准库的哈希表每次启动都用随机种子，借它得到一个随机数，不用为此多引入一个库。
fn random_percent() -> u8 {
    use std::hash::{BuildHasher, Hasher, RandomState};
    (RandomState::new().build_hasher().finish() % 100) as u8
}

fn read<T: for<'de> Deserialize<'de>>(file: &Path) -> Option<T> {
    let mut bytes = Vec::new();
    std::fs::File::open(file)
        .ok()?
        .take(MAX_SIZE as u64 + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    serde_json::from_slice(&bytes).ok()
}

/// 先写临时文件再替换，避免写到一半断电留下损坏的文件。
fn write(file: &Path, body: &[u8]) -> io::Result<()> {
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = file.with_extension(format!("{}.tmp", std::process::id()));
    let done = std::fs::write(&tmp, body).and_then(|()| std::fs::rename(&tmp, file));
    if done.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    done
}

#[cfg(test)]
mod tests {
    use aidock_types::{EventAction, EventResult, Platform};

    use super::*;
    use crate::download::test_server::{Route, start};

    fn remote(base: &str, home: &Path) -> Remote {
        Remote {
            base: Some(base.into()),
            home: home.into(),
        }
    }

    #[test]
    fn address_must_be_https_and_can_be_turned_off() {
        let b = Some("https://a.example/api/v1/");
        assert_eq!(pick_base(None, b).unwrap(), "https://a.example/api/v1");
        assert_eq!(pick_base(Some(""), b).unwrap(), "https://a.example/api/v1");
        assert_eq!(pick_base(Some("off"), b), None);
        assert_eq!(pick_base(Some("http://b.example"), b), None);
        assert_eq!(
            pick_base(Some("https://b.example"), b).unwrap(),
            "https://b.example"
        );
        // CI 里没有配置变量时得到空字符串
        assert_eq!(pick_base(None, Some("")), None);
        assert_eq!(pick_base(None, None), None);
    }

    #[tokio::test]
    async fn keeps_the_last_good_config() {
        let dir = tempfile::tempdir().unwrap();
        let dl = Downloader::insecure_for_tests();
        let body = br#"{"support":{"wechat":"kefu"},"new_field":1,"groups":[
            {"name":"a","platforms":["macos"],"qr":{"kind":"group","image_url":"https://x/1.png","expires_at":1}}]}"#;
        let server = start([("/config", Route::ok(body))].into());
        let r = remote(&server.base, dir.path());
        assert_eq!(r.config(), None);
        assert_eq!(r.refresh(&dl).await, Ok(true));
        let c = r.config().unwrap();
        assert_eq!(c.support.wechat.as_deref(), Some("kefu"));
        // 二维码过期了，群还在
        assert_eq!((c.groups.len(), &c.groups[0].qr), (1, &None));
        assert_eq!(r.refresh(&dl).await, Ok(false));

        // 登录页、服务器出错：继续用上次的
        for route in [Route::ok(b"<html>login</html>"), Route::status(502)] {
            let server = start([("/config", route)].into());
            let r = remote(&server.base, dir.path());
            assert!(r.refresh(&dl).await.is_err());
            assert_eq!(r.config().unwrap(), c);
        }
    }

    #[tokio::test]
    async fn reports_only_after_consent() {
        let dir = tempfile::tempdir().unwrap();
        let dl = Downloader::insecure_for_tests();
        let server = start([("/events", Route::status(204))].into());
        let r = remote(&server.base, dir.path());
        let event = InstallEvent {
            tool_id: "kimi".into(),
            action: EventAction::Install,
            result: EventResult::Success,
            error_kind: None,
            platform: Platform::Windows,
            app_version: "0.1.0".into(),
        };
        let sent = || server.requests.lock().unwrap().len();
        for stats in [None, Some(false)] {
            let s = Settings {
                stats,
                bucket: None,
            };
            s.save(dir.path()).unwrap();
            r.report(&dl, &event).await;
            assert_eq!(sent(), 0);
        }
        // 文件损坏时当作没有同意
        std::fs::write(dir.path().join(SETTINGS), "{").unwrap();
        r.report(&dl, &event).await;
        assert_eq!(sent(), 0);

        let s = Settings {
            stats: Some(true),
            bucket: None,
        };
        s.save(dir.path()).unwrap();
        r.report(&dl, &event).await;
        assert_eq!(sent(), 1);
    }

    #[test]
    fn update_url_keeps_the_same_bucket() {
        let dir = tempfile::tempdir().unwrap();
        let s = Settings {
            stats: Some(true),
            bucket: None,
        };
        s.save(dir.path()).unwrap();
        let r = remote("https://a.example", dir.path());
        let url = r.update_url().unwrap();
        let bucket = Settings::load(dir.path()).bucket.unwrap();
        assert!(bucket < 100);
        assert_eq!(
            url,
            format!(
                "https://a.example/releases/latest?target={{{{target}}}}&arch={{{{arch}}}}\
                 &current_version={{{{current_version}}}}&bucket={bucket}"
            )
        );
        assert_eq!(r.update_url().unwrap(), url);
        // 不影响用户的其他选择
        assert_eq!(Settings::load(dir.path()).stats, Some(true));
    }
}
