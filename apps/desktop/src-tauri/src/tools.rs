//! 工具列表、安装、卸载、诊断：把 aidock-core 的引擎接到界面上。
//!
//! 界面只传工具 id，清单一律从后端的清单（内置的，或验过签名的在线清单）里取，
//! 网页内容无法指定下载地址或要运行的程序。

use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use aidock_core::doctor::{self, Check, Fix};
use aidock_core::engine::{
    Cancel, Engine, EngineError, ErrorKind, Event, Installed, Plan, Storage, ToolStatus,
};
use aidock_core::launch;
use aidock_core::online::{self, Store, ToolList};
use aidock_core::remote::{Remote, Settings};
use aidock_core::types::{
    Category, EventAction, EventResult, InstallEvent, PublicConfig, Recipe, ToolDisplay,
};
use serde::Serialize;
use tauri::State;
use tauri::ipc::Channel;

/// 下载进度最多每隔这么久通知界面一次；大文件每秒会产生上千个进度事件。
const PROGRESS_INTERVAL: Duration = Duration::from_millis(200);

pub struct Tools {
    engine: Result<Arc<Engine>, String>,
    /// 正在使用的清单，只在界面刷新工具列表时更换。
    list: Mutex<Arc<ToolList>>,
    /// AIDock 自己的后台；没有配置时相关功能全部关闭。
    remote: Option<Remote>,
    /// 正在进行的安装或卸载。
    job: Mutex<Option<Arc<Cancel>>>,
}

#[derive(Debug, Serialize)]
pub struct ErrorInfo {
    kind: ErrorKind,
    /// 一句话说明。
    message: String,
    /// 技术细节，默认折叠，供客服排查。
    detail: Option<String>,
}

impl ErrorInfo {
    fn new(kind: ErrorKind, text: &str) -> ErrorInfo {
        let (message, detail) = match text.split_once('\n') {
            Some((m, d)) => (m.trim_end_matches(['：', ':']), Some(d.trim().to_string())),
            None => (text, None),
        };
        ErrorInfo {
            kind,
            message: message.to_string(),
            detail,
        }
    }
}

impl From<EngineError> for ErrorInfo {
    fn from(e: EngineError) -> ErrorInfo {
        ErrorInfo::new(e.kind(), &e.to_string())
    }
}

/// 界面上的一张工具卡片。
#[derive(Serialize)]
pub struct Tool {
    id: String,
    name: String,
    description: String,
    category: Category,
    homepage: String,
    notes: Option<String>,
    /// 命令行工具的命令名；桌面应用为空。
    command: Option<String>,
    status: ToolStatus,
    /// 由 AIDock 安装，可以更新和卸载。
    managed: bool,
    /// 放在推荐位。
    featured: bool,
}

/// 任务结束（包括出错、被取消）时自动清除“正在进行”的标记。
struct Job<'a>(&'a Tools, Arc<Cancel>);

impl Drop for Job<'_> {
    fn drop(&mut self) {
        *self.0.job() = None;
    }
}

impl Tools {
    pub fn new() -> Tools {
        // 只读本机的清单，不联网；更新在后台进行，见 `keep_updated`
        let (engine, list) = match Engine::new() {
            Err(e) => (Err(e.to_string()), ToolList::default()),
            Ok(e) => match Store::new(e.home()).load() {
                Ok(list) => (Ok(Arc::new(e)), list),
                Err(e) => (Err(format!("内置清单有误：{e}")), ToolList::default()),
            },
        };
        Tools {
            remote: engine.as_ref().ok().map(|e| Remote::new(e.home())),
            engine,
            list: Mutex::new(Arc::new(list)),
            job: Mutex::new(None),
        }
    }

    pub fn busy(&self) -> bool {
        self.job().is_some()
    }

    fn job(&self) -> MutexGuard<'_, Option<Arc<Cancel>>> {
        self.job.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn start(&self) -> Result<Job<'_>, ErrorInfo> {
        let mut job = self.job();
        if job.is_some() {
            return Err(EngineError::Busy.into());
        }
        let cancel = Arc::new(Cancel::default());
        *job = Some(cancel.clone());
        Ok(Job(self, cancel))
    }

    fn engine(&self) -> Result<&Arc<Engine>, ErrorInfo> {
        self.engine
            .as_ref()
            .map_err(|e| ErrorInfo::new(ErrorKind::Other, &format!("AIDock 初始化失败：{e}")))
    }

    fn list(&self) -> Arc<ToolList> {
        self.list.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// 换上后台下载好的清单。正在安装或卸载时不换。
    fn reload(&self, engine: &Engine) -> Arc<ToolList> {
        if !self.busy()
            && let Ok(list) = Store::new(engine.home()).load()
        {
            *self.list.lock().unwrap_or_else(|e| e.into_inner()) = Arc::new(list);
        }
        self.list()
    }

    /// 可以安装的工具。
    fn find(&self, id: &str) -> Result<Recipe, ErrorInfo> {
        self.list().find(id).cloned().ok_or_else(|| {
            ErrorInfo::new(
                ErrorKind::Other,
                "这个工具不在当前的工具清单里，可能已经下架，不能安装或更新",
            )
        })
    }

    /// 可以打开和卸载的工具，包括已经下架但还装着的。
    fn find_installed(&self, id: &str) -> Result<Recipe, ErrorInfo> {
        self.list()
            .find_installed(id, self.engine()?)
            .ok_or_else(|| ErrorInfo::new(ErrorKind::Other, "没有找到这个工具"))
    }

    /// 在后台定期下载最新的清单。
    pub async fn keep_updated(&self) {
        if let Ok(engine) = &self.engine {
            online::keep_updated(engine).await;
        }
    }

    /// 在后台定期获取客服、交流群、工具展示等配置，有变化时调用 `changed`。
    pub async fn keep_config_updated(&self, changed: impl Fn()) {
        if let (Ok(engine), Some(remote)) = (&self.engine, &self.remote) {
            remote.keep_updated(engine.downloader(), changed).await;
        }
    }

    pub fn remote(&self) -> Option<&Remote> {
        self.remote.as_ref().filter(|r| r.enabled())
    }

    fn config(&self) -> Option<PublicConfig> {
        self.remote()?.config()
    }

    /// 上报匿名统计（用户同意过才会真的发送）。在后台进行，不耽误界面。
    fn report<T>(&self, id: &str, action: EventAction, result: &Result<T, EngineError>) {
        let (Ok(engine), Some(remote)) = (&self.engine, self.remote()) else {
            return;
        };
        let Some(platform) = engine.environment().platform else {
            return;
        };
        let (result, error_kind) = match result {
            Ok(_) => (EventResult::Success, None),
            Err(e) if e.kind() == ErrorKind::Cancelled => (EventResult::Cancelled, None),
            Err(e) => (EventResult::Failure, Some(e.event_kind())),
        };
        let event = InstallEvent {
            tool_id: id.to_string(),
            action,
            result,
            error_kind,
            platform,
            app_version: env!("CARGO_PKG_VERSION").into(),
        };
        let (engine, remote) = (engine.clone(), remote.clone());
        tauri::async_runtime::spawn(async move {
            remote.report(engine.downloader(), &event).await;
        });
    }
}

/// 把引擎事件转发给界面，下载进度限制频率。
fn forward(channel: Channel<Event>) -> impl Fn(Event) + Send + Sync {
    let last = Mutex::new(None::<Instant>);
    move |ev| {
        let mut last = last.lock().unwrap_or_else(|e| e.into_inner());
        if let Event::Download {
            downloaded, total, ..
        } = &ev
        {
            let done = *total == Some(*downloaded);
            if !done && last.is_some_and(|t| t.elapsed() < PROGRESS_INTERVAL) {
                return;
            }
            *last = Some(Instant::now());
        } else {
            *last = None;
        }
        let _ = channel.send(ev);
    }
}

async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> T + Send + 'static,
) -> Result<T, ErrorInfo> {
    tauri::async_runtime::spawn_blocking(f)
        .await
        .map_err(|e| ErrorInfo::new(ErrorKind::Other, &format!("内部错误：{e}")))
}

#[tauri::command]
pub async fn list_tools(tools: State<'_, Tools>) -> Result<Vec<Tool>, ErrorInfo> {
    let engine = tools.engine()?;
    let platform = engine.environment().platform;
    let list = tools.reload(engine);
    let mut recipes = list.recipes.clone();
    recipes.extend(list.delisted(engine));
    let statuses = engine.statuses(&recipes).await;
    let shown = recipes
        .iter()
        .zip(statuses)
        // 已经下架，电脑上也没有了：不再显示
        .filter(|(r, s)| *s != ToolStatus::NotInstalled || list.find(&r.id).is_some())
        .map(|(r, status)| Tool {
            id: r.id.clone(),
            name: r.name.clone(),
            description: r.description.clone(),
            category: r.category,
            homepage: r.homepage.clone(),
            notes: r.notes.clone(),
            command: platform
                .and_then(|p| r.platforms.get(p))
                .and_then(|pr| pr.detect.command.as_deref())
                .and_then(|c| c.split_whitespace().next())
                .map(str::to_string),
            status,
            managed: engine.managed(r),
            featured: false,
        })
        .collect();
    let display = tools.config().map(|c| c.tools).unwrap_or_default();
    Ok(arrange(shown, &display))
}

/// 按后台的设置排序、推荐、改分类、隐藏停用的工具。只影响显示。
fn arrange(tools: Vec<Tool>, display: &[ToolDisplay]) -> Vec<Tool> {
    let mut out: Vec<(usize, Tool)> = tools
        .into_iter()
        .filter_map(|mut t| {
            let Some(at) = display.iter().position(|d| d.id == t.id) else {
                // 后台还没有设置过的新工具排在最后
                return Some((usize::MAX, t));
            };
            let d = &display[at];
            // 已经装好的不隐藏，否则用户没法在这里打开和卸载它
            if !d.enabled && !matches!(t.status, ToolStatus::Installed { .. }) {
                return None;
            }
            t.featured = d.enabled && d.featured;
            t.category = d.category.unwrap_or(t.category);
            Some((at, t))
        })
        .collect();
    out.sort_by_key(|(at, _)| *at);
    out.into_iter().map(|(_, t)| t).collect()
}

/// 客服和交流群。没有配置后台、还没有拿到过配置时返回空，界面改用内置的默认信息。
#[tauri::command]
pub fn contact(tools: State<'_, Tools>) -> Option<PublicConfig> {
    let mut config = tools.config()?;
    let platform = tools.engine.as_ref().ok()?.environment().platform?;
    config.groups.retain(|g| g.platforms.contains(&platform));
    Some(config)
}

/// 打开企业微信客服。网址从后端的配置里取，网页内容不能指定要打开什么。
#[tauri::command]
pub fn open_support(tools: State<'_, Tools>) -> Result<(), ErrorInfo> {
    let url = tools.config().and_then(|c| c.support.wecom_url);
    launch::open_url(&url.unwrap_or_default()).map_err(|e| EngineError::from(e).into())
}

#[derive(Serialize)]
pub struct Privacy {
    /// 有没有配置统计功能；没有时不需要询问用户。
    available: bool,
    /// 用户的选择；空表示还没有问过。
    stats: Option<bool>,
}

#[tauri::command]
pub fn privacy(tools: State<'_, Tools>) -> Result<Privacy, ErrorInfo> {
    Ok(Privacy {
        available: tools.remote().is_some(),
        stats: Settings::load(tools.engine()?.home()).stats,
    })
}

#[tauri::command]
pub fn set_stats(tools: State<'_, Tools>, allow: bool) -> Result<(), ErrorInfo> {
    let home = tools.engine()?.home();
    let mut s = Settings::load(home);
    s.stats = Some(allow);
    s.save(home).map_err(|e| EngineError::from(e).into())
}

/// 安装前的信息：版本、大小、磁盘空间。
#[tauri::command]
pub async fn plan(tools: State<'_, Tools>, id: String) -> Result<Plan, ErrorInfo> {
    Ok(tools.engine()?.plan(&tools.find(&id)?).await?)
}

#[tauri::command]
pub async fn install(
    tools: State<'_, Tools>,
    id: String,
    on_event: Channel<Event>,
) -> Result<Installed, ErrorInfo> {
    let (engine, recipe) = (tools.engine()?, tools.find(&id)?);
    let job = tools.start()?;
    let on = forward(on_event);
    let action = if engine.managed(&recipe) {
        EventAction::Update
    } else {
        EventAction::Install
    };
    let result = engine.install_cancellable(&recipe, &on, &job.1).await;
    tools.report(&id, action, &result);
    Ok(result?)
}

#[tauri::command]
pub async fn uninstall(
    tools: State<'_, Tools>,
    id: String,
    on_event: Channel<Event>,
) -> Result<(), ErrorInfo> {
    let (engine, recipe) = (tools.engine()?, tools.find_installed(&id)?);
    let _job = tools.start()?;
    let on = forward(on_event);
    let result = engine.uninstall(&recipe, &on).await;
    tools.report(&id, EventAction::Uninstall, &result);
    Ok(result?)
}

/// 取消正在进行的下载。返回 `false` 表示已经开始安装，不能取消。
#[tauri::command]
pub fn cancel(tools: State<'_, Tools>) -> bool {
    tools.job().as_ref().is_some_and(|c| c.request())
}

#[tauri::command]
pub async fn open_tool(tools: State<'_, Tools>, id: String) -> Result<(), ErrorInfo> {
    Ok(tools.engine()?.open(&tools.find_installed(&id)?).await?)
}

/// 退出正在运行的应用，之后才能更新或卸载。
#[tauri::command]
pub async fn quit_tool(tools: State<'_, Tools>, id: String, force: bool) -> Result<(), ErrorInfo> {
    let (engine, recipe) = (tools.engine()?, tools.find_installed(&id)?);
    let _job = tools.start()?;
    Ok(engine.quit(&recipe, force).await?)
}

#[tauri::command]
pub fn open_homepage(tools: State<'_, Tools>, id: String) -> Result<(), ErrorInfo> {
    let recipe = tools.find_installed(&id)?;
    launch::open_url(&recipe.homepage).map_err(|e| EngineError::from(e).into())
}

#[derive(Serialize)]
pub struct Diagnosis {
    checks: Vec<Check>,
    /// 可以直接复制给客服的文本。
    report: String,
}

#[tauri::command]
pub async fn diagnose(tools: State<'_, Tools>) -> Result<Diagnosis, ErrorInfo> {
    let checks = doctor::run(tools.engine()?, &tools.list().recipes).await;
    let report = doctor::report(env!("CARGO_PKG_VERSION"), &checks);
    Ok(Diagnosis { checks, report })
}

/// 修复诊断发现的问题，返回给用户看的结果。
#[tauri::command]
pub async fn fix(tools: State<'_, Tools>, what: Fix) -> Result<String, ErrorInfo> {
    let _job = tools.start()?;
    doctor::fix(what)
        .await
        .map_err(|e| ErrorInfo::new(ErrorKind::Other, &e))
}

#[tauri::command]
pub async fn storage(tools: State<'_, Tools>) -> Result<Storage, ErrorInfo> {
    let engine = tools.engine()?.clone();
    blocking(move || engine.storage()).await
}

#[tauri::command]
pub async fn cleanup(tools: State<'_, Tools>) -> Result<Storage, ErrorInfo> {
    let engine = tools.engine()?.clone();
    let _job = tools.start()?;
    Ok(blocking(move || engine.cleanup()).await??)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_technical_details() {
        let e = ErrorInfo::new(ErrorKind::Network, "下载失败：\nhttps://a：连接超时\n");
        assert_eq!(e.message, "下载失败");
        assert_eq!(e.detail.as_deref(), Some("https://a：连接超时"));
        assert_eq!(ErrorInfo::new(ErrorKind::Other, "出错了").detail, None);
    }

    #[test]
    fn follows_the_display_settings() {
        let tool = |id: &str, installed: bool| Tool {
            id: id.into(),
            name: id.into(),
            description: String::new(),
            category: Category::Chat,
            homepage: String::new(),
            notes: None,
            command: None,
            status: if installed {
                ToolStatus::Installed { version: None }
            } else {
                ToolStatus::NotInstalled
            },
            managed: false,
            featured: false,
        };
        let show = |id: &str, enabled, featured, category| ToolDisplay {
            id: id.into(),
            enabled,
            sort: 0,
            featured,
            category,
        };
        let all = || {
            vec![
                tool("a", false),
                tool("b", false),
                tool("c", true),
                tool("d", false),
            ]
        };
        let display = [
            show("d", true, true, Some(Category::Coding)),
            show("gone", true, true, None),
            show("c", false, true, None),
            show("b", false, false, None),
        ];
        let out = arrange(all(), &display);
        // b 停用了；c 也停用，但已经装着，所以还在，只是不再推荐；a 没有设置过，排在最后
        let ids: Vec<_> = out.iter().map(|t| (t.id.as_str(), t.featured)).collect();
        assert_eq!(ids, [("d", true), ("c", false), ("a", false)]);
        assert_eq!(out[0].category, Category::Coding);
        assert_eq!(arrange(all(), &[]).len(), 4);
    }

    #[test]
    fn one_job_at_a_time() {
        let t = Tools::new();
        let job = t.start().unwrap();
        assert!(t.busy());
        assert!(matches!(t.start(), Err(e) if e.kind == ErrorKind::Busy));
        drop(job);
        assert!(!t.busy());
    }
}
