//! 安装引擎：按清单完成"检查依赖 → 准备运行时 → 安装 → 配置"，桌面应用和命令行共用。

use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use aidock_types::{Dependency, EventErrorKind, Method, Platform, PlatformRecipe, Recipe, Source};
use serde::Serialize;

use crate::detect::{self, Status};
use crate::disk;
use crate::download::{DownloadError, Downloader};
use crate::env::Environment;
use crate::git::{self, GitError};
use crate::launch::{self, LaunchError};
use crate::macapp::{self, MacAppError};
use crate::msix::{self, MsixError};
use crate::msstore;
use crate::npm::{self, NpmError};
use crate::runtime::{self, NodeRuntime, RuntimeError};
use crate::state::{InstallLock, State, ToolState, now_secs};
use crate::winapp::{self, WinAppError};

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
    /// 不影响安装结果、但需要告诉用户的情况。
    Warning {
        message: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Step {
    CheckDependencies,
    PrepareGit,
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
            Step::PrepareGit => "准备 Git",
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
    #[error("已取消。下次安装会接着上次的进度下载")]
    Cancelled,
    #[error("磁盘空间不够：安装 {name} 大约需要 {}，现在只剩 {}。请清理一些文件后重试",
        disk::human_size(*need), disk::human_size(*free))]
    NoSpace { name: String, need: u64, free: u64 },
    #[error("{0}")]
    Launch(#[from] LaunchError),
    #[error("{0} 不是通过 AIDock 安装的，无法自动卸载")]
    NotManaged(String),
    #[error("AIDock 不能代为退出 {0}，请自己退出它")]
    CannotQuit(String),
    #[error("{0}")]
    Runtime(#[from] RuntimeError),
    #[error("{0}")]
    Npm(#[from] NpmError),
    #[error("{0}")]
    Msix(#[from] MsixError),
    #[error("{0}")]
    MacApp(#[from] MacAppError),
    #[error("{0}")]
    WinApp(#[from] WinAppError),
    #[error("没有从官方接口得到有效的下载地址，可能是接口有变动，请联系客服（{0}）")]
    BadVersionApi(String),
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

/// 错误分类，界面据此给出对应的操作建议。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum ErrorKind {
    Cancelled,
    /// 应用正在运行，退出后重试即可；可以用 [`Engine::quit`] 代为退出。
    Running,
    /// 请它退出，它没有退出。用户确认后可以强行结束。
    WontQuit,
    Network,
    Space,
    /// 另一个安装正在进行。
    Busy,
    Other,
}

impl EngineError {
    pub fn kind(&self) -> ErrorKind {
        use EngineError as E;
        match self {
            E::Cancelled
            | E::WinApp(WinAppError::Cancelled)
            | E::MacApp(MacAppError::Cancelled) => ErrorKind::Cancelled,
            E::WinApp(WinAppError::Running(_)) | E::MacApp(MacAppError::Running(_)) => {
                ErrorKind::Running
            }
            E::WinApp(WinAppError::WontQuit(_)) | E::MacApp(MacAppError::WontQuit(_)) => {
                ErrorKind::WontQuit
            }
            E::Download(DownloadError::AllFailed(_) | DownloadError::VersionApi(_))
            | E::Runtime(RuntimeError::Download(_)) => ErrorKind::Network,
            E::NoSpace { .. } => ErrorKind::Space,
            E::Busy | E::WinApp(WinAppError::InstallerBusy) => ErrorKind::Busy,
            _ => ErrorKind::Other,
        }
    }

    /// 上报匿名统计时用的分类，比 [`ErrorKind`] 细一些。
    pub fn event_kind(&self) -> EventErrorKind {
        use EngineError as E;
        match self {
            E::Msix(MsixError::BadSignature(_) | MsixError::WrongSigner(_))
            | E::MacApp(MacAppError::BadSignature(_)) => EventErrorKind::Signature,
            E::Unsupported(_)
            | E::MethodNotYet(_)
            | E::OsTooOld { .. }
            | E::MacApp(MacAppError::OsTooOld { .. }) => EventErrorKind::Unsupported,
            _ => match self.kind() {
                ErrorKind::Running | ErrorKind::WontQuit => EventErrorKind::Running,
                ErrorKind::Network => EventErrorKind::Network,
                ErrorKind::Space => EventErrorKind::Space,
                ErrorKind::Busy => EventErrorKind::Busy,
                ErrorKind::Cancelled | ErrorKind::Other => EventErrorKind::Other,
            },
        }
    }
}

/// 从另一个任务里取消安装。只在检查和下载阶段有效：安装已经开始后中断，可能留下装了一半的应用。
#[derive(Debug, Default)]
pub struct Cancel {
    asked: tokio::sync::Notify,
    safe: AtomicBool,
}

impl Cancel {
    /// 请求取消。返回 `false` 表示现在不能取消，请求被忽略。
    pub fn request(&self) -> bool {
        let safe = self.safe.load(Ordering::SeqCst);
        if safe {
            self.asked.notify_one();
        }
        safe
    }

    fn observe(&self, ev: &Event) {
        let safe = match ev {
            Event::Step { step } => matches!(step, Step::CheckDependencies | Step::Download),
            // 下完最后一个字节后就开始解压或安装；不知道总大小时无法判断，按不能取消处理
            Event::Download {
                downloaded, total, ..
            } => total.is_some_and(|t| *downloaded < t),
            Event::Warning { .. } => return,
        };
        self.safe.store(safe, Ordering::SeqCst);
    }
}

/// 安装前展示给用户的信息。
#[derive(Debug, Clone, Default, Serialize)]
pub struct Plan {
    pub version: Option<String>,
    /// 需要下载的大小（字节）；命令行工具由 npm 下载，事先不知道。
    pub size: Option<u64>,
    /// 大约需要的磁盘空间。
    pub need: Option<u64>,
    pub free: Option<u64>,
}

/// AIDock 自己占用、可以清理的空间。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Storage {
    /// 下载缓存，包括没下完的安装包。
    pub cache: u64,
    /// 自带的 Node.js 和 Git。
    pub runtime: u64,
    /// 还有命令行工具在用，不能清理运行环境。
    pub runtime_in_use: bool,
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

    pub(crate) fn http(&self) -> &reqwest::Client {
        self.dl.client()
    }

    pub fn downloader(&self) -> &Downloader {
        &self.dl
    }

    /// 按指定的平台和架构查询，而不是本机。只用于巡检，不能用来安装。
    pub fn for_target(dl: Downloader, platform: Platform, arch: crate::env::Arch) -> Engine {
        Engine {
            dl,
            env: Environment {
                platform: Some(platform),
                arch: Some(arch),
                host_arch: Some(arch),
                os_version: String::new(),
                os_name: String::new(),
            },
            home: PathBuf::new(),
        }
    }

    /// 同时检测多个工具的状态，顺序与 `recipes` 一致。
    pub async fn statuses(&self, recipes: &[Recipe]) -> Vec<ToolStatus> {
        futures_util::future::join_all(recipes.iter().map(|r| self.status(r))).await
    }

    /// 是否由 AIDock 安装（只有这样的工具才能由 AIDock 更新和卸载）。
    pub fn managed(&self, r: &Recipe) -> bool {
        State::load(&self.home).is_ok_and(|s| s.tools.contains_key(&r.id))
    }

    /// 打开已安装的工具；命令行工具会在新的终端窗口里运行。
    pub async fn open(&self, r: &Recipe) -> Result<(), EngineError> {
        let (_, pr) = self
            .platform_recipe(r)
            .ok_or_else(|| EngineError::Unsupported(r.name.clone()))?;
        Ok(launch::open(&pr.detect, &self.home).await?)
    }

    /// 退出正在运行的桌面应用，之后才能更新或卸载。命令行工具不需要退出。
    /// `force`：不等它处理没保存的内容，直接结束，必须先得到用户同意。
    pub async fn quit(&self, r: &Recipe, force: bool) -> Result<(), EngineError> {
        match State::load(&self.home)?.tools.get(&r.id) {
            Some(ToolState::MacApp {
                path, bundle_id, ..
            }) => macapp::quit(path, bundle_id, force).await?,
            Some(ToolState::MacPkg { bundle_id, .. }) => {
                if let Some(app) = macapp::find_app(&macapp::app_dirs(), bundle_id) {
                    macapp::quit(&app.path, bundle_id, force).await?;
                }
            }
            Some(ToolState::WinApp { display_name, .. }) => {
                winapp::quit(display_name, force).await?
            }
            Some(ToolState::Msix { name, .. }) => {
                winapp::quit_dir(msix::install_dir(name).await?, &r.name, force).await?
            }
            // 用户自己装的应用和命令行工具
            _ => return Err(EngineError::CannotQuit(r.name.clone())),
        }
        Ok(())
    }

    /// 查询安装前需要告诉用户的信息；系统版本太低时直接返回错误。
    pub async fn plan(&self, r: &Recipe) -> Result<Plan, EngineError> {
        let (_, pr) = self
            .platform_recipe(r)
            .ok_or_else(|| EngineError::Unsupported(r.name.clone()))?;
        self.check_os(r, pr)?;
        let (url, mut version) = self.package_url(r).await?;
        let mut size = match &url {
            Some(u) => self.dl.size(u).await,
            None => None,
        };
        // 厂商的服务器连不上，安装时会改用微软商店
        if size.is_none()
            && let Source::MsStore { product_id, .. } = &pr.source
            && let (Some(id), Some(arch)) = (&pr.verify.msix_identity, self.env.host_arch)
            && let Ok(p) = msstore::latest(&self.dl, product_id, &id.name, arch).await
        {
            size = p.size;
            version = Some(p.version);
        }
        Ok(Plan {
            version,
            size,
            need: size.map(disk::space_needed),
            free: disk::free_space(&self.home).ok(),
        })
    }

    /// 安装包的下载地址和版本号。npm 工具没有安装包，返回空。
    pub async fn package_url(
        &self,
        r: &Recipe,
    ) -> Result<(Option<String>, Option<String>), EngineError> {
        let (_, pr) = self
            .platform_recipe(r)
            .ok_or_else(|| EngineError::Unsupported(r.name.clone()))?;
        Ok(match &pr.source {
            Source::Npm { .. } => (None, None),
            Source::MsStore {
                fallback_direct, ..
            } => {
                let url = fallback_direct.as_ref().zip(self.env.host_arch);
                (url.map(|(u, a)| crate::env::expand_url(u, a)), None)
            }
            _ => {
                let pkg = self.resolve(r, pr).await?;
                (Some(pkg.url), pkg.version)
            }
        })
    }

    fn runtime_in_use(&self) -> bool {
        // 记录读不出来时也当作在用，宁可少清理
        State::load(&self.home).map_or(true, |s| {
            s.tools.values().any(|t| matches!(t, ToolState::Npm { .. }))
        })
    }

    /// 统计 AIDock 自己占用的空间。会遍历目录，请在后台线程调用。
    pub fn storage(&self) -> Storage {
        Storage {
            cache: disk::dir_size(&self.home.join("cache")),
            runtime: disk::dir_size(&self.home.join("runtime")),
            runtime_in_use: self.runtime_in_use(),
        }
    }

    /// 清理下载缓存，以及没有工具在用的运行环境。返回清理后的占用情况。
    pub fn cleanup(&self) -> Result<Storage, EngineError> {
        let _lock = InstallLock::acquire(&self.home)?.ok_or(EngineError::Busy)?;
        let mut dirs = vec!["cache"];
        if !self.runtime_in_use() {
            dirs.push("runtime");
        }
        for dir in dirs {
            match std::fs::remove_dir_all(self.home.join(dir)) {
                Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e.into()),
                _ => {}
            }
        }
        Ok(self.storage())
    }

    fn check_os(&self, r: &Recipe, pr: &PlatformRecipe) -> Result<(), EngineError> {
        let x64 = self.env.host_arch == Some(crate::env::Arch::X64);
        let min_os = pr.x64_min_os.as_ref().filter(|_| x64);
        if let Some(need) = min_os.or(pr.min_os.as_ref())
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
        Ok(())
    }

    /// 和 [`Engine::install`] 相同，但可以通过 `cancel` 取消。
    ///
    /// 取消就是不再继续执行安装流程，没下完的文件会留着，下次接着下载。
    pub async fn install_cancellable(
        &self,
        r: &Recipe,
        on: EventFn<'_>,
        cancel: &Cancel,
    ) -> Result<Installed, EngineError> {
        let observed = |ev: Event| {
            cancel.observe(&ev);
            on(ev);
        };
        let mut job = std::pin::pin!(self.install(r, &observed));
        loop {
            tokio::select! {
                biased;
                _ = cancel.asked.notified() => {
                    // 请求之后可能已经进入安装阶段。两个分支在同一个任务里轮流执行，这里的判断不会过时
                    if cancel.safe.load(Ordering::SeqCst) {
                        return Err(EngineError::Cancelled);
                    }
                }
                r = &mut job => {
                    cancel.safe.store(false, Ordering::SeqCst);
                    return r;
                }
            }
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
        self.check_os(r, pr)?;
        if platform == Platform::Windows
            && pr.depends.contains(&Dependency::Git)
            && !has_git()
            && let Err(e) = self.ensure_git(on).await
        {
            // 没有 Git 时 Claude Code 会改用 PowerShell，仍然可用，所以不中断安装
            on(Event::Warning {
                message: format!(
                    "Git 没有装好，不影响使用，部分功能会改用 PowerShell。重新安装一次可以重试。原因：{e}"
                ),
            });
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
                    fallback_direct,
                },
                Method::Msix,
            ) => {
                let cdn = fallback_direct.as_deref();
                let version = self.install_msix(r, pr, product_id, cdn, on).await?;
                (Some(version), Vec::new())
            }
            (Source::Direct { .. } | Source::Api { .. } | Source::Versioned { .. }, m) => {
                let version = match m {
                    Method::Dmg { app, .. } | Method::Zip { app } => {
                        self.install_macapp(r, pr, app, on).await?
                    }
                    Method::Pkg => self.install_pkg(r, pr, on).await?,
                    Method::Exe { .. } | Method::Msi => self.install_winapp(r, pr, on).await?,
                    m => return Err(EngineError::MethodNotYet(method_name(m))),
                };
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

    /// 厂商 CDN 上的 MSIX。连不上时返回空。
    async fn cdn_package(&self, pr: &PlatformRecipe, url: String) -> Option<Remote> {
        let etag = self.dl.etag(&url).await;
        if etag.is_none() {
            self.dl.probe(&url).await.ok()?;
        }
        Some(Remote {
            etag,
            sha256: pr.verify.sha256.clone(),
            version: None,
            url,
        })
    }

    /// 下载 MSIX，校验签名与包身份后按当前用户安装，返回版本号。
    ///
    /// 先用厂商 CDN（`cdn`）；没有、连不上或下载失败时，改从微软商店下载。
    /// 上次是从商店装的，更新时就先问商店：两边的标识不能比较，换来源会白白重新下载一遍。
    async fn install_msix(
        &self,
        r: &Recipe,
        pr: &PlatformRecipe,
        product_id: &str,
        cdn: Option<&str>,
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

        let cache = self.home.join("cache");
        // 两个来源的文件分开放：版本可能不同，不能接着对方没下完的部分下载
        let cdn_file = cache.join(format!("{}-{arch}.msix", r.id));
        let store_file = cache.join(format!("{}-{arch}-store.msix", r.id));
        let store = async || -> Result<Remote, EngineError> {
            let p = msstore::latest(&self.dl, product_id, &identity.name, arch).await?;
            Ok(Remote {
                // 下载地址每次都变，用文件哈希判断有没有更新
                etag: Some(format!("{STORE_TAG}{}", p.sha256)),
                sha256: Some(p.sha256),
                version: Some(p.version),
                url: p.url,
            })
        };

        let have = msix::installed_version(&identity.name).await?;
        let from_store = have.is_some()
            && State::load(&self.home)?
                .tools
                .get(&r.id)
                .and_then(|t| t.etag())
                .is_some_and(|t| t.starts_with(STORE_TAG));
        // CDN 能用时不和微软商店比较版本：CDN 上的包常常落后于商店，会每次都判断为“有新版”
        let mut got = None;
        let mut first_error = None;
        for use_store in [from_store, !from_store] {
            let (pkg, file, other) = if use_store {
                match store().await {
                    Ok(p) => (p, &store_file, &cdn_file),
                    // 两个来源都不行时，提示最初的错误
                    Err(e) => {
                        first_error.get_or_insert(e);
                        continue;
                    }
                }
            } else {
                let Some(url) = cdn else { continue };
                let url = crate::env::expand_url(url, arch);
                match self.cdn_package(pr, url).await {
                    Some(p) => (p, &cdn_file, &store_file),
                    None => continue,
                }
            };
            if let Some(v) = &have
                && self.is_current(r, v, &pkg)?
            {
                return Ok(v.clone());
            }
            if have.is_some() {
                // 运行时系统不让更新，先告诉用户，免得下载几百 MB 之后才失败
                winapp::ensure_idle(msix::install_dir(&identity.name).await?, &r.name).await?;
            }
            let mut result = self.fetch(r, &pkg, file, on).await;
            if matches!(result, Err(EngineError::NoSpace { .. })) {
                // 另一个来源没下完的文件可能占着很多空间
                discard(other);
                result = self.fetch(r, &pkg, file, on).await;
            }
            match result {
                Ok(()) => {
                    got = Some((pkg, file));
                    break;
                }
                Err(e @ EngineError::Download(DownloadError::AllFailed(_))) => {
                    first_error.get_or_insert(e);
                }
                Err(e) => return Err(e),
            }
        }
        let Some((pkg, file)) = got else {
            return Err(first_error.unwrap_or_else(|| EngineError::Unsupported(r.name.clone())));
        };

        on(Event::Step { step: Step::Verify });
        let checked = async {
            msix::verify_signature(file, signer).await?;
            let m = msix::read_manifest(file)?;
            msix::check_manifest(&m, identity, arch, &self.env.os_version)?;
            Ok::<_, MsixError>(m)
        }
        .await;
        let manifest = match checked {
            Ok(m) => m,
            Err(e) => {
                // 没通过校验的文件不留在磁盘上
                discard(file);
                return Err(e.into());
            }
        };

        // 应用自行更新后可能比 CDN 上的还新，此时不降级
        let version = match have {
            Some(v) if msix::at_least(&v, &manifest.version) => v,
            _ => {
                on(Event::Step {
                    step: Step::InstallApp,
                });
                msix::install(file).await?;
                manifest.version
            }
        };
        let mut state = State::load(&self.home)?;
        state.tools.insert(
            r.id.clone(),
            ToolState::Msix {
                name: identity.name.clone(),
                version: version.clone(),
                etag: pkg.etag,
                installed_at: now_secs(),
            },
        );
        state.save(&self.home)?;
        // 换过来源时，另一个文件可能只下了一半
        for f in [&cdn_file, &store_file] {
            discard(f);
        }
        Ok(version)
    }

    /// 确定要下载的安装包：地址、用来判断是否有更新的标识、哈希。
    async fn resolve(&self, r: &Recipe, pr: &PlatformRecipe) -> Result<Remote, EngineError> {
        let arch = self
            .env
            .host_arch
            .ok_or_else(|| EngineError::Unsupported(r.name.clone()))?;
        let x64 = arch == crate::env::Arch::X64;
        match &pr.source {
            Source::Direct { url, x64_url } => {
                let url = x64_url.as_ref().filter(|_| x64).unwrap_or(url);
                let url = crate::env::expand_url(url, arch);
                Ok(Remote {
                    etag: self.dl.etag(&url).await,
                    sha256: pr.verify.sha256.clone(),
                    version: None,
                    url,
                })
            }
            Source::Api {
                url,
                url_pointer,
                x64_url_pointer,
                version_pointer,
                sha256_pointer,
            } => {
                let api = crate::env::expand_url(url, arch);
                let v = self.dl.json(&api).await?;
                let get = |p: &String| v.pointer(p).and_then(|v| v.as_str()).map(str::to_string);
                let pointer = x64_url_pointer.as_ref().filter(|_| x64);
                let url = get(pointer.unwrap_or(url_pointer))
                    .ok_or_else(|| EngineError::BadVersionApi("缺少下载地址".into()))?;
                if !url.starts_with("https://") && !cfg!(test) {
                    return Err(EngineError::BadVersionApi("下载地址不是 https".into()));
                }
                let sha256 = match sha256_pointer {
                    // 声明了哈希就必须拿到，不能悄悄跳过校验
                    Some(p) => Some(
                        get(p)
                            .map(|h| h.to_ascii_lowercase())
                            .filter(|h| h.len() == 64 && h.bytes().all(|b| b.is_ascii_hexdigit()))
                            .ok_or_else(|| EngineError::BadVersionApi("缺少 SHA-256".into()))?,
                    ),
                    None => pr.verify.sha256.clone(),
                };
                Ok(Remote {
                    // 地址里带版本号，地址不变就说明没有新版
                    etag: Some(url.clone()),
                    sha256,
                    version: version_pointer.as_ref().and_then(get),
                    url,
                })
            }
            Source::Versioned {
                version_url,
                version_pointer,
                url,
                x64_url,
            } => {
                let api = crate::env::expand_url(version_url, arch);
                let v = self.dl.json(&api).await?;
                let version = v
                    .pointer(version_pointer)
                    .and_then(|v| v.as_str())
                    .filter(|v| msix::parse_version(v).is_some())
                    .ok_or_else(|| EngineError::BadVersionApi("缺少版本号".into()))?;
                let url = x64_url.as_ref().filter(|_| x64).unwrap_or(url);
                let url = crate::env::expand_url(url, arch).replace("{version}", version);
                Ok(Remote {
                    etag: Some(url.clone()),
                    sha256: pr.verify.sha256.clone(),
                    version: Some(version.to_string()),
                    url,
                })
            }
            _ => Err(EngineError::Unsupported(r.name.clone())),
        }
    }

    /// 已安装的应用是否不需要更新。
    fn is_current(&self, r: &Recipe, have: &str, pkg: &Remote) -> Result<bool, EngineError> {
        let state = State::load(&self.home)?;
        let Some(tool) = state.tools.get(&r.id) else {
            // 用户自己装的：这类应用会自行更新，不重复安装，也不登记（免得被 AIDock 卸载）
            return Ok(true);
        };
        let same_file = pkg.etag.is_some() && tool.etag() == pkg.etag.as_deref();
        // 应用自行更新过：下载地址变了，但装着的已经是最新版
        let same_version = pkg
            .version
            .as_deref()
            .is_some_and(|latest| covers(have, latest));
        Ok(same_file || same_version)
    }

    /// 下载安装包到缓存。上次下载好但没装成、且服务器上的文件没变时直接复用（之后照样完整校验）。
    async fn fetch(
        &self,
        r: &Recipe,
        pkg: &Remote,
        file: &Path,
        on: EventFn<'_>,
    ) -> Result<(), EngineError> {
        let etag = pkg.etag.as_deref();
        let tag_file = etag_file(file);
        if file.is_file()
            && etag.is_some()
            && std::fs::read_to_string(&tag_file).ok().as_deref() == etag
        {
            return Ok(());
        }
        on(Event::Step {
            step: Step::Download,
        });
        self.check_space(r, &pkg.url, file).await?;
        let _ = std::fs::remove_file(&tag_file);
        let progress = |downloaded, total| {
            on(Event::Download {
                what: r.name.clone(),
                downloaded,
                total,
            })
        };
        let urls = std::slice::from_ref(&pkg.url);
        self.dl
            .download(urls, file, pkg.sha256.as_deref(), &progress)
            .await?;
        if let Some(t) = etag {
            std::fs::write(&tag_file, t)?;
        }
        Ok(())
    }

    /// 下载前检查磁盘空间。查不到大小或剩余空间时不拦截。
    async fn check_space(&self, r: &Recipe, url: &str, file: &Path) -> Result<(), EngineError> {
        let (Some(size), Ok(free)) = (self.dl.size(url).await, disk::free_space(&self.home)) else {
            return Ok(());
        };
        let mut part = file.as_os_str().to_owned();
        part.push(".part");
        let have = std::fs::metadata(part).map_or(0, |m| m.len());
        let need = disk::space_needed(size).saturating_sub(have);
        if free < need {
            return Err(EngineError::NoSpace {
                name: r.name.clone(),
                need,
                free,
            });
        }
        Ok(())
    }

    fn cache_file(&self, r: &Recipe, ext: &str) -> PathBuf {
        let arch = self.env.host_arch.map_or("", |a| a.as_str());
        self.home
            .join("cache")
            .join(format!("{}-{arch}.{ext}", r.id))
    }

    fn record(&self, r: &Recipe, tool: ToolState) -> Result<(), EngineError> {
        let mut state = State::load(&self.home)?;
        state.tools.insert(r.id.clone(), tool);
        Ok(state.save(&self.home)?)
    }

    /// 运行 Windows 安装程序（exe / msi），返回版本号。
    async fn install_winapp(
        &self,
        r: &Recipe,
        pr: &PlatformRecipe,
        on: EventFn<'_>,
    ) -> Result<String, EngineError> {
        // 清单校验已保证两者存在；这里再次要求，绝不在缺少校验信息时安装
        let (Some(signer), Some(name)) =
            (&pr.verify.authenticode, &pr.detect.registry_display_name)
        else {
            return Err(MsixError::WrongPackage("清单缺少签名或应用名称".into()).into());
        };
        let pkg = self.resolve(r, pr).await?;
        if let Some(have) = winapp::find(name) {
            let v = have.version.clone().unwrap_or_default();
            if self.is_current(r, &v, &pkg)? {
                return Ok(v);
            }
            // 下载前就检查，免得下完几百 MB 才发现装不了
            winapp::ensure_not_running(&have).await?;
        }

        let msi = matches!(pr.method, Method::Msi);
        let file = self.cache_file(r, if msi { "msi" } else { "exe" });
        self.fetch(r, &pkg, &file, on).await?;

        on(Event::Step { step: Step::Verify });
        if let Err(e) = msix::verify_signature(&file, signer).await {
            // 没通过校验的文件不留在磁盘上
            discard(&file);
            return Err(e.into());
        }

        on(Event::Step {
            step: Step::InstallApp,
        });
        let reboot = match &pr.method {
            Method::Exe { silent_args, .. } => winapp::install_exe(&file, silent_args).await?,
            _ => winapp::install_msi(&file).await?,
        };
        let entry = winapp::wait_installed(name).await?;
        if reboot {
            on(Event::Warning {
                message: format!("{} 需要重启电脑后才能使用", r.name),
            });
        }
        let version = entry.version.unwrap_or_default();
        self.record(
            r,
            ToolState::WinApp {
                display_name: name.clone(),
                version: version.clone(),
                etag: pkg.etag,
                installed_at: now_secs(),
            },
        )?;
        discard(&file);
        Ok(version)
    }

    /// 用系统安装器安装 macOS pkg，返回版本号。
    async fn install_pkg(
        &self,
        r: &Recipe,
        pr: &PlatformRecipe,
        on: EventFn<'_>,
    ) -> Result<String, EngineError> {
        let (Some(team), Some(bundle_id)) = (&pr.verify.apple_team_id, &pr.detect.bundle_id) else {
            return Err(MacAppError::WrongPackage("清单缺少签名或 bundle id".into()).into());
        };
        let pkg = self.resolve(r, pr).await?;
        if let Some(have) = macapp::find_app(&macapp::app_dirs(), bundle_id) {
            if self.is_current(r, &have.version, &pkg)? {
                return Ok(have.version);
            }
            macapp::ensure_not_running(&have.path).await?;
        }
        let file = self.cache_file(r, "pkg");
        self.fetch(r, &pkg, &file, on).await?;

        on(Event::Step { step: Step::Verify });
        if let Err(e) = macapp::verify_pkg(&file, team).await {
            discard(&file);
            return Err(e.into());
        }
        on(Event::Step {
            step: Step::InstallApp,
        });
        macapp::install_pkg(&file).await?;
        let app = macapp::find_app(&macapp::app_dirs(), bundle_id)
            .ok_or_else(|| MacAppError::NotDetected(r.name.clone()))?;
        self.record(
            r,
            ToolState::MacPkg {
                bundle_id: bundle_id.clone(),
                version: app.version.clone(),
                etag: pkg.etag,
                installed_at: now_secs(),
            },
        )?;
        discard(&file);
        Ok(app.version)
    }

    /// 下载 dmg 或 zip，校验签名、公证与 bundle id 后拷贝到“应用程序”，返回版本号。
    async fn install_macapp(
        &self,
        r: &Recipe,
        pr: &PlatformRecipe,
        app_name: &str,
        on: EventFn<'_>,
    ) -> Result<String, EngineError> {
        // 清单校验已保证两者存在；这里再次要求，绝不在缺少校验信息时安装
        let (Some(team), Some(bundle_id)) = (&pr.verify.apple_team_id, &pr.detect.bundle_id) else {
            return Err(MacAppError::WrongPackage("清单缺少签名或 bundle id".into()).into());
        };
        let pkg = self.resolve(r, pr).await?;

        let target = macapp::target_path(&macapp::app_dirs(), app_name)?;
        let have = macapp::read_app(&target).filter(|a| a.bundle_id == *bundle_id);
        if let Some(have) = &have
            && self.is_current(r, &have.version, &pkg)?
        {
            return Ok(have.version.clone());
        }
        // 下载前就检查，免得下完几百 MB 才发现装不了
        macapp::ensure_not_running(&target).await?;
        macapp::check_replaceable(&target, bundle_id, team).await?;

        let zip = matches!(pr.method, Method::Zip { .. });
        let file = self.cache_file(r, if zip { "zip" } else { "dmg" });
        self.fetch(r, &pkg, &file, on).await?;

        on(Event::Step { step: Step::Verify });
        let checked = async {
            let dir = self.home.join("cache").join(format!("mnt-{}", r.id));
            let opened = if zip {
                macapp::Package::Zip(macapp::Unzipped::extract(&file, &dir).await?)
            } else {
                macapp::Package::Dmg(macapp::Mounted::attach(&file, &dir).await?)
            };
            let folder = match &pr.method {
                Method::Dmg {
                    folder: Some(f), ..
                } => f.as_str(),
                _ => "",
            };
            let app = opened.path(folder).join(app_name);
            let info = macapp::read_app(&app)
                .ok_or_else(|| MacAppError::WrongPackage(format!("安装包中没有找到 {app_name}")))?;
            if info.bundle_id != *bundle_id {
                return Err(MacAppError::WrongPackage(format!(
                    "应用标识应为 {bundle_id}，实际是 {}",
                    info.bundle_id
                )));
            }
            macapp::verify_signature(&app, team).await?;
            // 清单里的最低版本可能已经过时，以应用自己声明的为准，避免装好却打不开
            if let Some(need) = &info.min_os
                && let (Some(n), Some(h)) = (
                    msix::parse_version(need),
                    msix::parse_version(&self.env.os_version),
                )
                && h < n
            {
                return Err(MacAppError::OsTooOld {
                    need: need.clone(),
                    have: self.env.os_version.clone(),
                });
            }
            Ok((opened, app, info.version))
        }
        .await;
        let (opened, app, version) = match checked {
            Ok(v) => v,
            Err(e) => {
                // 没通过校验的文件不留在磁盘上
                discard(&file);
                return Err(e.into());
            }
        };

        // 应用自行更新后可能比下载的还新，此时不降级
        let version = match have {
            Some(h) if msix::at_least(&h.version, &version) => h.version,
            _ => {
                on(Event::Step {
                    step: Step::InstallApp,
                });
                macapp::ensure_not_running(&target).await?;
                macapp::install(&app, &target).await?;
                version
            }
        };
        drop(opened);
        let mut state = State::load(&self.home)?;
        state.tools.insert(
            r.id.clone(),
            ToolState::MacApp {
                path: target,
                bundle_id: bundle_id.clone(),
                version: version.clone(),
                etag: pkg.etag,
                installed_at: now_secs(),
            },
        );
        state.save(&self.home)?;
        discard(&file);
        Ok(version)
    }

    async fn ensure_git(&self, on: EventFn<'_>) -> Result<(), GitError> {
        let Some(arch) = self.env.host_arch else {
            return Ok(());
        };
        on(Event::Step {
            step: Step::PrepareGit,
        });
        let progress = |downloaded, total| {
            on(Event::Download {
                what: format!("Git {}", git::VERSION),
                downloaded,
                total,
            })
        };
        git::ensure(&self.dl, &self.home, arch, &progress).await?;
        Ok(())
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
        let app = state.tools.get(&r.id);
        if let Some(tool) = app.filter(|t| !matches!(t, ToolState::Npm { .. })) {
            on(Event::Step {
                step: Step::RemovePackage,
            });
            match tool {
                ToolState::MacApp {
                    path, bundle_id, ..
                } => macapp::uninstall(path, bundle_id).await?,
                ToolState::MacPkg { bundle_id, .. } => macapp::uninstall_pkg_app(bundle_id).await?,
                ToolState::Msix { name, .. } => {
                    // 系统卸载时会直接关掉正在运行的应用，不问用户
                    winapp::ensure_idle(msix::install_dir(name).await?, &r.name).await?;
                    msix::uninstall(name).await?
                }
                ToolState::WinApp { display_name, .. } => {
                    let args = match self.platform_recipe(r).map(|(_, pr)| &pr.method) {
                        Some(Method::Exe { uninstall_args, .. }) => uninstall_args.as_slice(),
                        _ => &[],
                    };
                    winapp::uninstall(display_name, args).await?
                }
                ToolState::Npm { .. } => unreachable!(),
            }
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

/// 要下载的安装包。
struct Remote {
    url: String,
    /// 用来判断服务器上的文件有没有变：ETag，或版本接口给出的带版本号的地址。
    etag: Option<String>,
    sha256: Option<String>,
    /// 版本接口给出的最新版本。
    version: Option<String>,
}

/// 已安装的 `have` 是否不低于 `latest`。接口给出的版本号可能更长
/// （接口是 `5.13.2.46730741`，装好后显示 `5.13.2`），只比较共同的部分。
fn covers(have: &str, latest: &str) -> bool {
    let n = have.trim().split('.').count();
    let latest: Vec<&str> = latest.trim().split('.').take(n).collect();
    msix::at_least(have, &latest.join("."))
}

/// 从微软商店装的，标识以此开头，后面是文件哈希。
const STORE_TAG: &str = "sha256:";

/// 与安装包放在一起，记录它对应的 ETag。
fn etag_file(file: &Path) -> PathBuf {
    let mut p = file.as_os_str().to_owned();
    p.push(".etag");
    p.into()
}

/// 删除缓存的安装包。
fn discard(file: &Path) {
    let _ = std::fs::remove_file(file);
    let _ = std::fs::remove_file(etag_file(file));
    crate::download::remove_partial(file);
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
pub fn has_git() -> bool {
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
pub(crate) mod tests {
    use super::*;
    use crate::env::Arch;

    pub(crate) fn engine(home: &Path, platform: Option<Platform>) -> Engine {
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

    // macOS 的安装流程会先用 /bin/ps 检查应用是否在运行，Windows 上没有这个命令
    #[cfg(unix)]
    #[tokio::test]
    async fn downloads_can_be_cancelled_and_resumed() {
        use crate::download::test_server::{Route, start};
        let body: &'static [u8] = vec![7u8; 4 << 20].leak();
        let server = start([("/f", Route::ok(body))].into());
        let home = tempfile::tempdir().unwrap();
        let e = engine(home.path(), Some(Platform::Macos));
        let mut r = recipe("chatgpt");
        r.platforms.macos.as_mut().unwrap().source = Source::Direct {
            url: format!("{}/f", server.base),
            x64_url: None,
        };
        let cancel = Cancel::default();
        assert!(!cancel.request(), "还没开始时不能取消");
        let on = |ev: Event| {
            if let Event::Download {
                downloaded, total, ..
            } = ev
                && downloaded > 0
                && Some(downloaded) < total
            {
                assert!(cancel.request());
            }
        };
        let err = e.install_cancellable(&r, &on, &cancel).await.unwrap_err();
        assert_eq!(err.kind(), ErrorKind::Cancelled, "{err}");
        let part = home.path().join("cache/chatgpt-x64.dmg.part");
        assert!(part.metadata().unwrap().len() < body.len() as u64);
        // 锁已释放，可以重新安装
        assert!(InstallLock::acquire(home.path()).unwrap().is_some());
    }

    /// 桌面应用在多线程运行时里执行这些操作，要求 Future 能跨线程。能编译就算通过。
    #[test]
    fn futures_are_send() {
        fn check<T: Send>(_: T) {}
        let home = tempfile::tempdir().unwrap();
        let e = engine(home.path(), None);
        let (r, c) = (recipe("codex"), Cancel::default());
        check(e.install_cancellable(&r, &|_| {}, &c));
        check(e.uninstall(&r, &|_| {}));
        check(e.plan(&r));
        check(e.open(&r));
        check(e.statuses(std::slice::from_ref(&r)));
        check(crate::doctor::run(&e, std::slice::from_ref(&r)));
    }

    #[test]
    fn cancelling_is_ignored_once_installing() {
        let c = Cancel::default();
        let dl = |downloaded, total| Event::Download {
            what: String::new(),
            downloaded,
            total,
        };
        let step = |step| Event::Step { step };
        for (ev, safe) in [
            (step(Step::CheckDependencies), true),
            (step(Step::PrepareNode), false),
            (dl(1, Some(2)), true),
            (dl(2, Some(2)), false),
            (dl(1, None), false),
            (step(Step::Download), true),
            (step(Step::Verify), false),
            (step(Step::InstallApp), false),
        ] {
            c.observe(&ev);
            assert_eq!(c.request(), safe, "{ev:?}");
        }
    }

    #[tokio::test]
    async fn plan_reports_size() {
        use crate::download::test_server::{Route, start};
        let server = start([("/f", Route::ok(b"12345"))].into());
        let home = tempfile::tempdir().unwrap();
        let mut e = engine(home.path(), Some(Platform::Macos));
        let mut r = recipe("chatgpt");
        r.platforms.macos.as_mut().unwrap().source = Source::Direct {
            url: format!("{}/f", server.base),
            x64_url: None,
        };
        let plan = e.plan(&r).await.unwrap();
        assert_eq!(plan.size, Some(5));
        assert!(plan.free.unwrap() > plan.need.unwrap());
        e.env.os_version = "12.0".into();
        assert!(matches!(
            e.plan(&r).await,
            Err(EngineError::OsTooOld { .. })
        ));
        // 命令行工具由 npm 下载，不需要联网查询
        e.env.os_version = "14.0".into();
        assert_eq!(e.plan(&recipe("codex")).await.unwrap().size, None);
    }

    #[test]
    fn cleanup_keeps_runtimes_in_use() {
        let home = tempfile::tempdir().unwrap();
        let e = engine(home.path(), Some(Platform::Macos));
        for dir in ["cache", "runtime/node", "bin"] {
            std::fs::create_dir_all(home.path().join(dir)).unwrap();
            std::fs::write(home.path().join(dir).join("x"), [0; 10]).unwrap();
        }
        let tool = ToolState::Npm {
            package: "p".into(),
            version: "1".into(),
            commands: vec![],
            installed_at: 0,
        };
        e.record(&recipe("codex"), tool).unwrap();
        assert!(e.managed(&recipe("codex")) && !e.managed(&recipe("kimi")));
        let after = e.cleanup().unwrap();
        assert_eq!(
            (after.cache, after.runtime, after.runtime_in_use),
            (0, 10, true)
        );
        std::fs::remove_file(home.path().join("state.json")).unwrap();
        assert_eq!(e.cleanup().unwrap(), Storage::default());
        assert!(home.path().join("bin/x").exists(), "命令目录不能动");
    }

    #[tokio::test]
    async fn cached_installer_is_reused_only_while_unchanged() {
        use crate::download::test_server::{Route, start};
        use std::sync::atomic::{AtomicU32, Ordering};
        let server = start([("/f", Route::ok(b"new"))].into());
        let home = tempfile::tempdir().unwrap();
        let e = engine(home.path(), Some(Platform::Macos));
        let r = recipe("chatgpt");
        let file = home.path().join("cache").join("x.dmg");
        let url = format!("{}/f", server.base);
        let etag = e.dl.etag(&url).await;
        assert_eq!(etag.as_deref(), Some("\"v1\""));
        let downloads = AtomicU32::new(0);
        let on = |ev: Event| {
            if matches!(
                ev,
                Event::Step {
                    step: Step::Download
                }
            ) {
                downloads.fetch_add(1, Ordering::Relaxed);
            }
        };
        for (tag, expected) in [
            (etag.as_deref(), 1),
            (etag.as_deref(), 1),
            (Some("\"v2\""), 2),
            (None, 3),
        ] {
            let pkg = Remote {
                url: url.clone(),
                etag: tag.map(Into::into),
                sha256: None,
                version: None,
            };
            e.fetch(&r, &pkg, &file, &on).await.unwrap();
            assert_eq!(downloads.load(Ordering::Relaxed), expected, "{tag:?}");
        }
        discard(&file);
        assert!(!file.exists() && !etag_file(&file).exists());
    }

    #[tokio::test]
    async fn version_api_gives_url_hash_and_version() {
        use crate::download::test_server::{Route, start};
        let hash = "AB".repeat(32);
        let body = format!(
            r#"{{"d":[{{"arm":"https://a/arm.zip","x64":"https://a/x64.zip"}}],"v":"5.13.2.467","h":"{hash}"}}"#
        );
        let body: &'static str = body.leak();
        let server = start([("/v", Route::ok(body.as_bytes()))].into());
        let home = tempfile::tempdir().unwrap();
        let mut e = engine(home.path(), Some(Platform::Macos));
        let mut r = recipe("chatgpt");
        let source = |sha: &str| Source::Api {
            url: format!("{}/v", server.base),
            url_pointer: "/d/0/arm".into(),
            x64_url_pointer: Some("/d/0/x64".into()),
            version_pointer: Some("/v".into()),
            sha256_pointer: Some(sha.into()),
        };
        r.platforms.macos.as_mut().unwrap().source = source("/h");
        let pr = r.platforms.macos.clone().unwrap();
        let pkg = e.resolve(&r, &pr).await.unwrap();
        assert_eq!(pkg.url, "https://a/x64.zip");
        assert_eq!(pkg.etag.as_deref(), Some("https://a/x64.zip"));
        assert_eq!(pkg.sha256.as_deref(), Some("ab".repeat(32).as_str()));
        e.env.host_arch = Some(Arch::Arm64);
        assert_eq!(e.resolve(&r, &pr).await.unwrap().url, "https://a/arm.zip");

        // 用户自己装的不动；AIDock 装的看下载地址或版本号
        assert!(e.is_current(&r, "1.0", &pkg).unwrap());
        e.record(
            &r,
            ToolState::MacApp {
                path: "/x".into(),
                bundle_id: "b".into(),
                version: "5.13.1".into(),
                etag: Some("https://a/old.zip".into()),
                installed_at: 0,
            },
        )
        .unwrap();
        assert!(!e.is_current(&r, "5.13.1", &pkg).unwrap());
        assert!(e.is_current(&r, "5.13.2", &pkg).unwrap());

        // 声明了哈希但接口没给：不能跳过校验
        r.platforms.macos.as_mut().unwrap().source = source("/missing");
        let pr = r.platforms.macos.clone().unwrap();
        assert!(matches!(
            e.resolve(&r, &pr).await,
            Err(EngineError::BadVersionApi(_))
        ));
    }

    /// 真实安装一个官方 msi（PuTTY，约 4 MB，微软证书链签名），只在 CI 的 Windows 上运行。
    #[cfg(windows)]
    #[tokio::test]
    #[ignore]
    async fn real_msi() {
        let r = crate::recipe::parse_yaml(
            r#"
id: msi-test
name: PuTTY
description: 测试 msi
category: coding
homepage: https://www.chiark.greenend.org.uk/~sgtatham/putty/
platforms:
  windows:
    source: { type: direct, url: "https://the.earth.li/~sgtatham/putty/latest/w64/putty-64bit-installer.msi" }
    method: { type: msi }
    verify: { authenticode: { subject_contains: CN=Simon Tatham } }
    detect: { registry_display_name: PuTTY release }
"#,
        )
        .unwrap();
        let home = tempfile::tempdir().unwrap();
        let mut e = Engine::new().unwrap();
        e.home = home.path().to_path_buf();
        assert_eq!(e.status(&r).await, ToolStatus::NotInstalled);
        let v = e.install(&r, &|_| {}).await.unwrap().version;
        println!("已安装 {v:?}");
        assert!(matches!(e.status(&r).await, ToolStatus::Installed { .. }));
        e.uninstall(&r, &|_| {}).await.unwrap();
        assert_eq!(e.status(&r).await, ToolStatus::NotInstalled);

        // 签名者不符：不安装，也不留下文件
        let mut bad = r.clone();
        let pr = bad.platforms.windows.as_mut().unwrap();
        pr.verify.authenticode.as_mut().unwrap().subject_contains = "CN=Someone Else".into();
        assert!(matches!(
            e.install(&bad, &|_| {}).await,
            Err(EngineError::Msix(MsixError::WrongSigner(_)))
        ));
        assert_eq!(e.status(&r).await, ToolStatus::NotInstalled);
        assert!(!e.cache_file(&r, "msi").exists());
    }

    #[tokio::test]
    async fn versioned_source_builds_the_url() {
        use crate::download::test_server::{Route, start};
        let server = start(
            [
                ("/ok", Route::ok(br#"{"data":{"v":"2.41.16"}}"#)),
                ("/bad", Route::ok(br#"{"data":{"v":"../x"}}"#)),
            ]
            .into(),
        );
        let home = tempfile::tempdir().unwrap();
        let mut e = engine(home.path(), Some(Platform::Macos));
        let r = recipe("chatgpt");
        let mut pr = r.platforms.macos.clone().unwrap();
        let source = |path: &str| Source::Versioned {
            version_url: format!("{}{path}", server.base),
            version_pointer: "/data/v".into(),
            url: "https://a/{version}/arm_{version}.exe".into(),
            x64_url: Some("https://a/{version}/x64_{version}.exe".into()),
        };
        pr.source = source("/ok");
        let pkg = e.resolve(&r, &pr).await.unwrap();
        assert_eq!(pkg.url, "https://a/2.41.16/x64_2.41.16.exe");
        assert_eq!(pkg.version.as_deref(), Some("2.41.16"));
        e.env.host_arch = Some(Arch::Arm64);
        let pkg = e.resolve(&r, &pr).await.unwrap();
        assert_eq!(pkg.url, "https://a/2.41.16/arm_2.41.16.exe");
        pr.source = source("/bad");
        assert!(matches!(
            e.resolve(&r, &pr).await,
            Err(EngineError::BadVersionApi(_))
        ));
    }

    #[test]
    fn compares_versions_of_different_length() {
        assert!(covers("5.13.2", "5.13.2.46730741"));
        assert!(covers("5.14.0", "5.13.2.46730741"));
        assert!(!covers("5.13.1", "5.13.2.46730741"));
        assert!(covers("3.4.42", "3.4.42"));
        assert!(!covers("", "3.4.42"));
    }

    #[tokio::test]
    async fn unimplemented_methods_are_reported() {
        let home = tempfile::tempdir().unwrap();
        let mut e = engine(home.path(), Some(Platform::Windows));
        e.env.os_version = "10.0.26100".into();
        let mut r = recipe("chatgpt");
        r.platforms.windows.as_mut().unwrap().method = Method::Script;
        assert!(matches!(
            e.install(&r, &|_| {}).await,
            Err(EngineError::MethodNotYet("script"))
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
