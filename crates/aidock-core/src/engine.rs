//! 安装引擎：按清单完成"检查依赖 → 准备运行时 → 安装 → 配置"，桌面应用和命令行共用。

use std::io;
use std::path::{Path, PathBuf};

use aidock_types::{Dependency, Method, Platform, PlatformRecipe, Recipe, Source};
use serde::Serialize;

use crate::detect::{self, Status};
use crate::download::{DownloadError, Downloader};
use crate::env::Environment;
use crate::macapp::{self, MacAppError};
use crate::msix::{self, MsixError};
use crate::npm::{self, NpmError};
use crate::runtime::{self, NodeRuntime, RuntimeError};
use crate::state::{InstallLock, State, ToolState, now_secs};

/// 安装过程中的事件，用来显示进度。
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum Event {
    Step {
        step: Step,
    },
    Download {
        what: String,
        downloaded: u64,
        total: Option<u64>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Step {
    CheckDependencies,
    PrepareNode,
    Download,
    Verify,
    InstallApp,
    InstallPackage,
    Configure,
    RemovePackage,
}

impl Step {
    /// 面向普通用户的步骤说明。
    pub fn label(self) -> &'static str {
        match self {
            Step::CheckDependencies => "检查依赖",
            Step::PrepareNode => "准备运行环境（Node.js）",
            Step::Download => "下载安装包",
            Step::Verify => "验证安全（检查官方签名）",
            Step::InstallApp => "安装",
            Step::InstallPackage => "下载并安装",
            Step::Configure => "完成配置",
            Step::RemovePackage => "卸载",
        }
    }
}

pub type EventFn<'a> = &'a (dyn Fn(Event) + Send + Sync);

#[derive(Debug, thiserror::Error)]
pub enum EngineError {
    #[error("{0} 暂不支持当前系统")]
    Unsupported(String),
    #[error("当前版本还不支持这种安装方式（{0}），后续版本会支持")]
    MethodNotYet(&'static str),
    #[error("另一个安装或卸载正在进行，请等它完成后再试")]
    Busy,
    #[error(
        "需要先安装 Git。请从 https://git-scm.com 或国内镜像 \
         https://registry.npmmirror.com/binary.html?path=git-for-windows/ 下载安装后重试（后续版本会自动安装）"
    )]
    NeedGit,
    #[error("{0} 不是通过 AIDock 安装的，无法自动卸载")]
    NotManaged(String),
    #[error("{0}")]
    Runtime(#[from] RuntimeError),
    #[error("{0}")]
    Npm(#[from] NpmError),
    #[error("{0}")]
    Msix(#[from] MsixError),
    #[error("{0}")]
    MacApp(#[from] MacAppError),
    #[error("{name} 需要系统版本 {need} 或更高，当前是 {have}。请先升级系统")]
    OsTooOld {
        name: String,
        need: String,
        have: String,
    },
    #[error("{0}")]
    Download(#[from] DownloadError),
    #[error("{0}")]
    Io(#[from] io::Error),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "state", rename_all = "kebab-case")]
pub enum ToolStatus {
    /// 清单没有当前平台的安装方式。
    Unsupported,
    NotInstalled,
    Installed {
        version: Option<String>,
    },
    /// 本版本无法判断（检测方式尚未实现）。
    Unknown,
}

/// 安装结果。
#[derive(Debug, Clone, Serialize)]
pub struct Installed {
    pub version: Option<String>,
    /// 生成在 `~/.aidock/bin` 里的命令。
    pub commands: Vec<String>,
    /// 是否刚把 `~/.aidock/bin` 加入 PATH（需要打开新的终端窗口才生效）。
    pub path_changed: bool,
}

pub struct Engine {
    dl: Downloader,
    env: Environment,
    home: PathBuf,
}

impl Engine {
    pub fn new() -> Result<Engine, EngineError> {
        Ok(Engine {
            dl: Downloader::new()?,
            env: Environment::detect(),
            home: crate::paths::aidock_home()?,
        })
    }

    pub fn environment(&self) -> &Environment {
        &self.env
    }

    pub fn home(&self) -> &Path {
        &self.home
    }

    fn platform_recipe<'r>(&self, r: &'r Recipe) -> Option<(Platform, &'r PlatformRecipe)> {
        let p = self.env.platform?;
        r.platforms.get(p).map(|pr| (p, pr))
    }

    pub async fn status(&self, r: &Recipe) -> ToolStatus {
        let Some((_, pr)) = self.platform_recipe(r) else {
            return ToolStatus::Unsupported;
        };
        match detect::detect(&pr.detect, &self.home).await {
            Status::Installed { version } => ToolStatus::Installed { version },
            Status::NotInstalled => ToolStatus::NotInstalled,
            Status::Unknown => ToolStatus::Unknown,
        }
    }

    pub async fn install(&self, r: &Recipe, on: EventFn<'_>) -> Result<Installed, EngineError> {
        let (platform, pr) = self
            .platform_recipe(r)
            .ok_or_else(|| EngineError::Unsupported(r.name.clone()))?;
        let _lock = InstallLock::acquire(&self.home)?.ok_or(EngineError::Busy)?;

        on(Event::Step {
            step: Step::CheckDependencies,
        });
        if let Some(need) = &pr.min_os
            && let (Some(n), Some(h)) = (
                msix::parse_version(need),
                msix::parse_version(&self.env.os_version),
            )
            && h < n
        {
            return Err(EngineError::OsTooOld {
                name: r.name.clone(),
                need: need.clone(),
                have: self.env.os_version.clone(),
            });
        }
        if pr.depends.contains(&Dependency::Git) && !has_git().await {
            return Err(EngineError::NeedGit);
        }

        let (version, commands) = match (&pr.source, &pr.method) {
            (Source::Npm { package, version }, Method::Npm) => {
                on(Event::Step {
                    step: Step::PrepareNode,
                });
                let node = self.ensure_node(platform, on).await?;
                on(Event::Step {
                    step: Step::InstallPackage,
                });
                let pkg =
                    npm::install(&node, &self.home, &r.id, package, version.as_deref()).await?;
                let commands: Vec<String> = pkg.bins.iter().map(|(b, _)| b.clone()).collect();
                let mut state = State::load(&self.home)?;
                state.tools.insert(
                    r.id.clone(),
                    ToolState::Npm {
                        package: package.clone(),
                        version: pkg.version.clone(),
                        commands: commands.clone(),
                        installed_at: now_secs(),
                    },
                );
                state.save(&self.home)?;
                (Some(pkg.version), commands)
            }
            (
                Source::MsStore {
                    product_id,
                    fallback_direct: Some(url),
                },
                Method::Msix,
            ) => {
                let version = self.install_msix(r, pr, product_id, url, on).await?;
                (Some(version), Vec::new())
            }
            (Source::Direct { url, x64_url }, Method::Dmg { app }) => {
                let url = match (self.env.host_arch, x64_url) {
                    (Some(crate::env::Arch::X64), Some(u)) => u,
                    _ => url,
                };
                let version = self.install_dmg(r, pr, url, app, on).await?;
                (Some(version), Vec::new())
            }
            (_, m) => return Err(EngineError::MethodNotYet(method_name(m))),
        };

        on(Event::Step {
            step: Step::Configure,
        });
        // 桌面应用不提供命令，不需要改 PATH
        let path_changed =
            !commands.is_empty() && crate::paths::ensure_on_path(&self.home.join("bin"))?;
        Ok(Installed {
            version,
            commands,
            path_changed,
        })
    }

    /// 下载厂商 CDN 上的 MSIX，校验签名与包身份后按当前用户安装，返回版本号。
    async fn install_msix(
        &self,
        r: &Recipe,
        pr: &PlatformRecipe,
        product_id: &str,
        url: &str,
        on: EventFn<'_>,
    ) -> Result<String, EngineError> {
        let arch = self
            .env
            .host_arch
            .ok_or_else(|| EngineError::Unsupported(r.name.clone()))?;
        // 清单校验已保证两者存在；这里再次要求，绝不在缺少校验信息时安装
        let (Some(signer), Some(identity)) = (&pr.verify.authenticode, &pr.verify.msix_identity)
        else {
            return Err(MsixError::WrongPackage("清单缺少签名或包身份信息".into()).into());
        };

        let latest =
            crate::msstore::latest_version(self.dl.client(), product_id, &identity.name, arch)
                .await;
        let is_latest = |v: &str| {
            latest
                .as_deref()
                .and_then(msix::parse_version)
                .zip(msix::parse_version(v))
                .is_some_and(|(want, have)| have >= want)
        };
        if let Some(v) = msix::installed_version(&identity.name).await?
            && is_latest(&v)
        {
            // 不登记：可能是用户自己装的，不能让 AIDock 卸载它
            return Ok(v);
        }

        let file = self
            .home
            .join("cache")
            .join(format!("{}-{arch}.msix", r.id));
        // 上次下载好但没装成（例如应用正在运行）时直接复用，下面照样完整校验
        let reusable =
            file.is_file() && msix::read_manifest(&file).is_ok_and(|m| is_latest(&m.version));
        if !reusable {
            on(Event::Step {
                step: Step::Download,
            });
            let progress = |downloaded, total| {
                on(Event::Download {
                    what: r.name.clone(),
                    downloaded,
                    total,
                })
            };
            let urls = [crate::env::expand_url(url, arch)];
            self.dl
                .download(&urls, &file, pr.verify.sha256.as_deref(), &progress)
                .await?;
        }

        on(Event::Step { step: Step::Verify });
        let checked = async {
            msix::verify_signature(&file, signer).await?;
            let m = msix::read_manifest(&file)?;
            msix::check_manifest(&m, identity, arch, &self.env.os_version)?;
            Ok::<_, MsixError>(m)
        }
        .await;
        let manifest = match checked {
            Ok(m) => m,
            Err(e) => {
                // 没通过校验的文件不留在磁盘上
                let _ = tokio::fs::remove_file(&file).await;
                return Err(e.into());
            }
        };

        on(Event::Step {
            step: Step::InstallApp,
        });
        msix::install(&file).await?;
        self.record_msix(r, &identity.name, &manifest.version)?;
        let _ = tokio::fs::remove_file(&file).await;
        Ok(manifest.version)
    }

    /// 下载 dmg，校验签名、公证与 bundle id 后拷贝到“应用程序”，返回版本号。
    async fn install_dmg(
        &self,
        r: &Recipe,
        pr: &PlatformRecipe,
        url: &str,
        app_name: &str,
        on: EventFn<'_>,
    ) -> Result<String, EngineError> {
        let arch = self
            .env
            .host_arch
            .ok_or_else(|| EngineError::Unsupported(r.name.clone()))?;
        // 清单校验已保证两者存在；这里再次要求，绝不在缺少校验信息时安装
        let (Some(team), Some(bundle_id)) = (&pr.verify.apple_team_id, &pr.detect.bundle_id) else {
            return Err(MacAppError::WrongPackage("清单缺少签名或 bundle id".into()).into());
        };
        let url = crate::env::expand_url(url, arch);
        let etag = self.dl.etag(&url).await;

        let target = macapp::target_path(&macapp::app_dirs(), app_name)?;
        if let Some(have) = macapp::read_app(&target).filter(|a| a.bundle_id == *bundle_id) {
            let up_to_date = match State::load(&self.home)?.tools.get(&r.id) {
                Some(ToolState::MacApp { etag: old, .. }) => etag.is_some() && *old == etag,
                // 用户自己装的：这类应用会自行更新，不重复安装，也不登记（免得被 AIDock 卸载）
                _ => true,
            };
            if up_to_date {
                return Ok(have.version);
            }
        }
        // 下载前就检查，免得下完几百 MB 才发现装不了
        macapp::ensure_not_running(&target).await?;
        macapp::check_replaceable(&target, bundle_id, team).await?;

        let cache = self.home.join("cache");
        let file = cache.join(format!("{}-{arch}.dmg", r.id));
        let tag_file = cache.join(format!("{}-{arch}.dmg.etag", r.id));
        // 上次下载好但没装成时直接复用，下面照样完整校验
        let reusable = file.is_file()
            && etag.is_some()
            && std::fs::read_to_string(&tag_file).ok().as_deref() == etag.as_deref();
        if !reusable {
            on(Event::Step {
                step: Step::Download,
            });
            let _ = std::fs::remove_file(&tag_file);
            let progress = |downloaded, total| {
                on(Event::Download {
                    what: r.name.clone(),
                    downloaded,
                    total,
                })
            };
            self.dl
                .download(&[url], &file, pr.verify.sha256.as_deref(), &progress)
                .await?;
            if let Some(t) = &etag {
                std::fs::write(&tag_file, t)?;
            }
        }

        on(Event::Step { step: Step::Verify });
        let checked = async {
            let mnt = macapp::Mounted::attach(&file, &cache.join(format!("mnt-{}", r.id))).await?;
            let app = mnt.app(app_name);
            let info = macapp::read_app(&app)
                .ok_or_else(|| MacAppError::WrongPackage(format!("安装包中没有找到 {app_name}")))?;
            if info.bundle_id != *bundle_id {
                return Err(MacAppError::WrongPackage(format!(
                    "应用标识应为 {bundle_id}，实际是 {}",
                    info.bundle_id
                )));
            }
            macapp::verify_signature(&app, team).await?;
            Ok((mnt, app, info.version))
        }
        .await;
        let (mnt, app, version) = match checked {
            Ok(v) => v,
            Err(e) => {
                // 没通过校验的文件不留在磁盘上
                let _ = std::fs::remove_file(&file);
                let _ = std::fs::remove_file(&tag_file);
                return Err(e.into());
            }
        };

        on(Event::Step {
            step: Step::InstallApp,
        });
        macapp::ensure_not_running(&target).await?;
        macapp::install(&app, &target).await?;
        drop(mnt);
        let mut state = State::load(&self.home)?;
        state.tools.insert(
            r.id.clone(),
            ToolState::MacApp {
                path: target,
                bundle_id: bundle_id.clone(),
                version: version.clone(),
                etag,
                installed_at: now_secs(),
            },
        );
        state.save(&self.home)?;
        let _ = std::fs::remove_file(&file);
        let _ = std::fs::remove_file(&tag_file);
        Ok(version)
    }

    fn record_msix(&self, r: &Recipe, name: &str, version: &str) -> io::Result<()> {
        let mut state = State::load(&self.home)?;
        state.tools.insert(
            r.id.clone(),
            ToolState::Msix {
                name: name.into(),
                version: version.into(),
                installed_at: now_secs(),
            },
        );
        state.save(&self.home)
    }

    async fn ensure_node(
        &self,
        platform: Platform,
        on: EventFn<'_>,
    ) -> Result<NodeRuntime, EngineError> {
        let arch = self
            .env
            .host_arch
            .ok_or_else(|| EngineError::Unsupported("Node.js".into()))?;
        let dist = runtime::select(platform, arch, &self.env.os_version);
        let progress = |downloaded, total| {
            on(Event::Download {
                what: format!("Node.js {}", dist.version),
                downloaded,
                total,
            })
        };
        Ok(runtime::ensure(&self.dl, &self.home, &dist, &progress).await?)
    }

    pub async fn uninstall(&self, r: &Recipe, on: EventFn<'_>) -> Result<(), EngineError> {
        let _lock = InstallLock::acquire(&self.home)?.ok_or(EngineError::Busy)?;
        let mut state = State::load(&self.home)?;
        if let Some(ToolState::MacApp {
            path, bundle_id, ..
        }) = state.tools.get(&r.id)
        {
            on(Event::Step {
                step: Step::RemovePackage,
            });
            macapp::uninstall(path, bundle_id).await?;
            state.tools.remove(&r.id);
            state.save(&self.home)?;
            return Ok(());
        }
        if let Some(ToolState::Msix { name, .. }) = state.tools.get(&r.id) {
            on(Event::Step {
                step: Step::RemovePackage,
            });
            msix::uninstall(name).await?;
            state.tools.remove(&r.id);
            state.save(&self.home)?;
            return Ok(());
        }
        let (package, commands) = match state.tools.get(&r.id) {
            Some(ToolState::Npm {
                package, commands, ..
            }) => (package.clone(), commands.clone()),
            // 记录丢失但包还在（例如手动删了 state.json）：按清单和包信息卸载
            _ => match self.platform_recipe(r).map(|(_, pr)| &pr.source) {
                Some(Source::Npm { package, .. })
                    if npm::package_dir(&npm::prefix(&self.home), package).exists() =>
                {
                    let pkg_json =
                        npm::package_dir(&npm::prefix(&self.home), package).join("package.json");
                    let commands = std::fs::read_to_string(pkg_json)
                        .ok()
                        .and_then(|t| npm::parse_package_json(&t).ok())
                        .map(|i| i.bins.into_iter().map(|(b, _)| b).collect())
                        .unwrap_or_default();
                    (package.clone(), commands)
                }
                _ => return Err(EngineError::NotManaged(r.name.clone())),
            },
        };
        on(Event::Step {
            step: Step::RemovePackage,
        });
        let node = NodeRuntime::location(&self.home);
        let node = node.installed_version().is_some().then_some(&node);
        npm::uninstall(node, &self.home, &r.id, &package, &commands).await?;
        state.tools.remove(&r.id);
        state.save(&self.home)?;
        Ok(())
    }
}

fn method_name(m: &Method) -> &'static str {
    match m {
        Method::Dmg { .. } => "dmg",
        Method::Zip { .. } => "zip",
        Method::Pkg => "pkg",
        Method::Exe { .. } => "exe",
        Method::Msi => "msi",
        Method::Msix => "msix",
        Method::Npm => "npm",
        Method::Script => "script",
        Method::Shortcut => "shortcut",
    }
}

/// 系统里是否有可用的 git。
async fn has_git() -> bool {
    if find_in_path("git").is_some() {
        return true;
    }
    if cfg!(windows) {
        // Git for Windows 的默认安装位置（安装时选择不加入 PATH 的情况）
        let candidates = [
            ("ProgramFiles", r"Git\cmd\git.exe"),
            ("ProgramW6432", r"Git\cmd\git.exe"),
            ("LOCALAPPDATA", r"Programs\Git\cmd\git.exe"),
        ];
        return candidates.iter().any(|(var, rel)| {
            std::env::var_os(var).is_some_and(|base| Path::new(&base).join(rel).is_file())
        });
    }
    false
}

/// 在 PATH 中查找可执行文件（Windows 上补 `.exe` / `.cmd`）。
pub fn find_in_path(name: &str) -> Option<PathBuf> {
    let exts: &[&str] = if cfg!(windows) {
        &[".exe", ".cmd"]
    } else {
        &[""]
    };
    std::env::split_paths(&std::env::var_os("PATH")?).find_map(|dir| {
        exts.iter()
            .map(|e| dir.join(format!("{name}{e}")))
            .find(|p| p.is_file())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::env::Arch;

    fn engine(home: &Path, platform: Option<Platform>) -> Engine {
        Engine {
            dl: Downloader::insecure_for_tests(),
            env: Environment {
                platform,
                arch: Some(Arch::X64),
                host_arch: Some(Arch::X64),
                os_version: "14.0".into(),
                os_name: "test".into(),
            },
            home: home.to_path_buf(),
        }
    }

    fn recipe(id: &str) -> Recipe {
        crate::builtin::recipes()
            .unwrap()
            .into_iter()
            .find(|r| r.id == id)
            .unwrap()
    }

    #[tokio::test]
    async fn reports_unsupported_platform() {
        let home = tempfile::tempdir().unwrap();
        let e = engine(home.path(), Some(Platform::Macos));
        let mut chatgpt = recipe("chatgpt");
        chatgpt.platforms.macos = None;
        assert_eq!(e.status(&chatgpt).await, ToolStatus::Unsupported);
        assert!(matches!(
            e.install(&chatgpt, &|_| {}).await,
            Err(EngineError::Unsupported(_))
        ));
    }

    #[tokio::test]
    async fn old_systems_are_rejected_before_downloading() {
        let home = tempfile::tempdir().unwrap();
        let mut e = engine(home.path(), Some(Platform::Macos));
        e.env.os_version = "12.7.6".into();
        let no_download = |ev: Event| assert!(!matches!(ev, Event::Download { .. }));
        assert!(matches!(
            e.install(&recipe("chatgpt"), &no_download).await,
            Err(EngineError::OsTooOld { .. })
        ));
    }

    #[tokio::test]
    async fn unimplemented_methods_are_reported() {
        let home = tempfile::tempdir().unwrap();
        let mut e = engine(home.path(), Some(Platform::Windows));
        e.env.os_version = "10.0.26100".into();
        let mut r = recipe("chatgpt");
        r.platforms.windows.as_mut().unwrap().method = Method::Msi;
        assert!(matches!(
            e.install(&r, &|_| {}).await,
            Err(EngineError::MethodNotYet("msi"))
        ));
    }

    #[tokio::test]
    async fn refuses_concurrent_installs() {
        let home = tempfile::tempdir().unwrap();
        let e = engine(home.path(), Some(Platform::Macos));
        let _held = InstallLock::acquire(home.path()).unwrap().unwrap();
        assert!(matches!(
            e.install(&recipe("codex"), &|_| {}).await,
            Err(EngineError::Busy)
        ));
    }

    #[tokio::test]
    async fn uninstall_requires_management() {
        let home = tempfile::tempdir().unwrap();
        let e = engine(home.path(), Some(Platform::Macos));
        assert!(matches!(
            e.uninstall(&recipe("codex"), &|_| {}).await,
            Err(EngineError::NotManaged(_))
        ));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn uninstall_removes_package_and_wrappers() {
        let home = tempfile::tempdir().unwrap();
        let e = engine(home.path(), Some(Platform::Macos));
        // 模拟一次已完成的安装（私有 Node 不存在时直接删除文件）
        let pkg_dir = npm::package_dir(&npm::prefix(home.path()), "@openai/codex");
        std::fs::create_dir_all(&pkg_dir).unwrap();
        std::fs::write(
            pkg_dir.join("package.json"),
            r#"{"name":"@openai/codex","version":"1.0.0","bin":{"codex":"bin/codex.js"}}"#,
        )
        .unwrap();
        let installed = npm::Installed {
            version: "1.0.0".into(),
            bins: vec![("codex".into(), "bin/codex.js".into())],
        };
        npm::write_wrappers(home.path(), "codex", "@openai/codex", &installed).unwrap();
        let mut st = State::load(home.path()).unwrap();
        st.tools.insert(
            "codex".into(),
            ToolState::Npm {
                package: "@openai/codex".into(),
                version: "1.0.0".into(),
                commands: vec!["codex".into()],
                installed_at: 0,
            },
        );
        st.save(home.path()).unwrap();

        e.uninstall(&recipe("codex"), &|_| {}).await.unwrap();
        assert!(!pkg_dir.exists());
        assert!(!home.path().join("bin").join("codex").exists());
        assert!(State::load(home.path()).unwrap().tools.is_empty());
    }
}
