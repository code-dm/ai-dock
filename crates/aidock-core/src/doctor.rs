//! 环境诊断：检查系统、磁盘、网络和运行环境，给出普通用户能照着做的建议。
//!
//! 诊断结果会被用户复制给客服，因此不包含用户名、主目录等个人信息。

use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

use aidock_types::{Recipe, Source};
use futures_util::future::join_all;
use serde::{Deserialize, Serialize};

use crate::catalog::CatalogError;
use crate::disk;
use crate::engine::{Engine, has_git};
use crate::git::GitRuntime;
use crate::online::{Origin, Store, ToolList, UpdateError};
use crate::runtime::NodeRuntime;
use crate::state::{State, ToolState, now_secs};

const GB: u64 = 1024 * 1024 * 1024;
const NET_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Level {
    Ok,
    /// 只是说明情况，不需要处理。
    Info,
    Warn,
    Fail,
}

#[derive(Debug, Clone, Serialize)]
pub struct Check {
    pub name: String,
    pub level: Level,
    pub detail: String,
    /// 用户可以怎么做。
    pub advice: Option<String>,
    /// AIDock 可以代为修复。
    pub fix: Option<Fix>,
}

/// 可以一键修复的问题。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Fix {
    AppxServices,
}

fn check(name: &str, level: Level, detail: impl Into<String>, advice: Option<&str>) -> Check {
    Check {
        name: name.into(),
        level,
        detail: detail.into(),
        advice: advice.map(str::to_string),
        fix: None,
    }
}

/// 运行全部检查。各项互不影响，网络检查同时进行，最多约 10 秒。
pub async fn run(engine: &Engine, recipes: &[Recipe]) -> Vec<Check> {
    let mut out = vec![system(engine), space(engine.home())];
    let (net, list) = tokio::join!(network(engine, recipes), catalog(engine));
    out.push(list);
    out.extend(net);
    out.extend(appx_services());
    out.extend(runtimes(engine.home()));
    out.push(records(engine.home()));
    out
}

/// 适合粘贴给客服的纯文本。
pub fn report(app_version: &str, checks: &[Check]) -> String {
    let mut s = format!("AIDock {app_version} 诊断报告\n");
    for c in checks {
        let mark = match c.level {
            Level::Ok => "正常",
            Level::Info => "说明",
            Level::Warn => "注意",
            Level::Fail => "异常",
        };
        s.push_str(&format!("[{mark}] {}：{}\n", c.name, c.detail));
    }
    s
}

fn system(engine: &Engine) -> Check {
    let env = engine.environment();
    let arch =
        |a: Option<crate::env::Arch>| a.map_or("未知架构".to_string(), |a| a.to_string());
    let mut detail = format!(
        "{} {}，{}",
        env.os_name,
        env.os_version,
        arch(env.host_arch)
    );
    if env.host_arch != env.arch {
        detail.push_str(&format!("（AIDock 以 {} 转译运行）", arch(env.arch)));
    }
    if env.is_supported() {
        check("系统", Level::Ok, detail, None)
    } else {
        check(
            "系统",
            Level::Fail,
            detail,
            Some("AIDock 只支持 macOS 和 Windows"),
        )
    }
}

fn space(home: &Path) -> Check {
    match disk::free_space(home) {
        Ok(free) => {
            let detail = format!("剩余 {}", disk::human_size(free));
            let advice = "清理一些不用的文件再安装，较大的应用需要 3 GB 左右";
            match free {
                f if f < GB => check("磁盘空间", Level::Fail, detail, Some(advice)),
                f if f < 5 * GB => check("磁盘空间", Level::Warn, detail, Some(advice)),
                _ => check("磁盘空间", Level::Ok, detail, None),
            }
        }
        Err(e) => check("磁盘空间", Level::Warn, format!("无法读取：{e}"), None),
    }
}

/// 收到任何 HTTP 响应都算能连上；这里只关心网络通不通。
async fn network(engine: &Engine, recipes: &[Recipe]) -> Vec<Check> {
    let mut hosts: BTreeMap<String, Vec<String>> = BTreeMap::new();
    // 首选服务器连不上时，可以改从微软商店下载的工具
    let mut in_store = Vec::new();
    if let Some(p) = engine.environment().platform {
        for r in recipes {
            let Some(pr) = r.platforms.get(p) else {
                continue;
            };
            if matches!(pr.source, Source::MsStore { .. }) {
                in_store.push(r.name.clone());
            }
            for host in source_hosts(&pr.source) {
                let names = hosts.entry(host).or_default();
                if !names.contains(&r.name) {
                    names.push(r.name.clone());
                }
            }
        }
    }
    let client = engine.http();
    let reach = |url: String| async move {
        let send = client.get(&url).header("range", "bytes=0-0").send();
        matches!(tokio::time::timeout(NET_TIMEOUT, send).await, Ok(Ok(_)))
    };
    let mirror = reach("https://registry.npmmirror.com/-/ping".into());
    let each = join_all(hosts.into_iter().map(|(host, names)| async {
        let ok = reach(format!("https://{host}/")).await;
        (host, names, ok)
    }));
    let store =
        async { !in_store.is_empty() && reach(format!("https://{}/", crate::msstore::HOST)).await };
    let (mirror, each, store) = tokio::join!(mirror, each, store);

    let total = each.len();
    let bad: Vec<_> = each.into_iter().filter(|(_, _, ok)| !ok).collect();
    if !mirror && !store && bad.len() == total {
        return vec![check(
            "网络",
            Level::Fail,
            "所有下载服务器都连不上",
            Some("请检查电脑是否联网。如果设置过代理，请确认代理正常工作"),
        )];
    }
    let mut out = vec![if mirror {
        check("国内镜像", Level::Ok, "可以连接", None)
    } else {
        check(
            "国内镜像",
            Level::Warn,
            "连接不上 npmmirror",
            Some("命令行工具可能装不上，请稍后重试，或换一个网络"),
        )
    }];
    if bad.is_empty() {
        out.push(check("官方下载服务器", Level::Ok, "全部可以连接", None));
    }
    for (host, names, _) in bad {
        if store && names.iter().all(|n| in_store.contains(n)) {
            out.push(check(
                "官方下载服务器",
                Level::Info,
                format!(
                    "{} 的首选服务器连接不上（{host}），安装时会自动改从微软商店下载",
                    names.join("、")
                ),
                None,
            ));
            continue;
        }
        out.push(check(
            "官方下载服务器",
            Level::Warn,
            format!("{} 连接不上（{host}）", names.join("、")),
            Some("这些工具暂时不能安装，其他工具不受影响。请稍后重试，或换一个网络"),
        ));
    }
    out
}

/// 工具清单的来源和版本。顺便更新一次，能看出清单服务器连不连得上。
async fn catalog(engine: &Engine) -> Check {
    let store = Store::new(engine.home());
    let updated = store.update(engine, NET_TIMEOUT).await;
    match store.load() {
        Ok(list) => describe_catalog(&list, updated.err()),
        Err(e) => check("工具清单", Level::Fail, e.to_string(), Some("请联系客服")),
    }
}

fn describe_catalog(list: &ToolList, failed: Option<UpdateError>) -> Check {
    let mut detail = list.origin.describe(now_secs() as i64);
    if list.version > 0 {
        detail.push_str(&format!("，版本 {}", list.version));
    }
    if !list.skipped.is_empty() {
        detail.push_str(&format!(
            "；有 {} 个工具的新信息需要升级 AIDock 后才能使用",
            list.skipped.len()
        ));
    }
    let failed = failed.filter(|e| !matches!(e, UpdateError::Disabled));
    let Some(e) = failed else {
        let level = match &list.origin {
            Origin::Online { .. } => Level::Ok,
            Origin::Builtin(_) => Level::Info,
        };
        return check("工具清单", level, detail, None);
    };
    detail.push_str(&format!("；检查更新失败：{e}"));
    // 时间不对会让所有在线清单都“过期”或“还没生效”
    let clock = matches!(
        e,
        UpdateError::Catalog(CatalogError::Expired | CatalogError::NotYetValid)
    );
    let advice = if clock {
        "不影响使用。请检查电脑的日期和时间是否正确"
    } else {
        "不影响使用，AIDock 会自动重试。如果某个工具装不上，请换一个网络再试"
    };
    check("工具清单", Level::Warn, detail, Some(advice))
}

fn source_hosts(s: &Source) -> Vec<String> {
    let urls: Vec<&String> = match s {
        Source::Direct { url, .. } | Source::Api { url, .. } => vec![url],
        Source::Versioned {
            version_url, url, ..
        } => vec![version_url, url],
        Source::MsStore {
            fallback_direct: Some(url),
            ..
        } => vec![url],
        // npm 包走国内镜像，单独检查
        _ => vec![],
    };
    urls.iter()
        .filter_map(|u| u.split('/').nth(2))
        .map(str::to_string)
        .collect()
}

/// 有的“优化软件”会禁用这两个服务，导致 ChatGPT 这类应用包装不上。
#[cfg(windows)]
const APPX_SERVICES: [&str; 2] = ["AppXSvc", "ClipSVC"];

/// 被禁用的应用安装服务。看注册表里的设置而不是服务当前的状态：修复后要重启电脑才生效，
/// 只看状态会以为没有修好。
#[cfg(windows)]
fn disabled_services() -> Vec<&'static str> {
    use winreg::RegKey;
    use winreg::enums::HKEY_LOCAL_MACHINE;
    const DISABLED: u32 = 4;
    let root = RegKey::predef(HKEY_LOCAL_MACHINE);
    APPX_SERVICES
        .into_iter()
        .filter(|n| {
            root.open_subkey(format!(r"SYSTEM\CurrentControlSet\Services\{n}"))
                .and_then(|k| k.get_value::<u32, _>("Start"))
                .is_ok_and(|v| v == DISABLED)
        })
        .collect()
}

#[cfg(not(windows))]
fn disabled_services() -> Vec<&'static str> {
    vec![]
}

fn appx_services() -> Option<Check> {
    if !cfg!(windows) {
        return None;
    }
    let off = disabled_services();
    Some(if off.is_empty() {
        check("应用安装服务", Level::Ok, "正常", None)
    } else {
        Check {
            fix: Some(Fix::AppxServices),
            ..check(
                "应用安装服务",
                Level::Warn,
                format!("{} 被禁用", off.join("、")),
                Some("ChatGPT 可能装不上。通常是系统优化软件关掉的，可以一键恢复"),
            )
        }
    })
}

/// 执行修复，返回给用户看的结果。需要管理员权限，系统会弹出授权窗口；调用前先征得用户同意。
pub async fn fix(what: Fix) -> Result<String, String> {
    match what {
        Fix::AppxServices => fix_appx_services().await,
    }
}

/// 把被禁用的服务恢复为系统默认的“手动启动”。这两个服务受系统保护，管理员也不能用
/// `sc config` 修改，只能改注册表，重启电脑后生效。
async fn fix_appx_services() -> Result<String, String> {
    let off = disabled_services();
    if off.is_empty() {
        return Ok("服务已经是正常状态，不需要修复".into());
    }
    let sets: Vec<String> = off
        .iter()
        .map(|n| {
            format!(
                r"reg add HKLM\SYSTEM\CurrentControlSet\Services\{n} /v Start /t REG_DWORD /d 3 /f"
            )
        })
        .collect();
    crate::powershell::run(
        "$cmd = Join-Path $env:SystemRoot 'System32\\cmd.exe'; \
         $p = Start-Process -FilePath $cmd -ArgumentList $env:AIDOCK_ARGS -Verb RunAs \
         -WindowStyle Hidden -Wait -PassThru; @{ code = $p.ExitCode }",
        &[("AIDOCK_ARGS", &format!("/d /c {}", sets.join(" & ")))],
        Duration::from_secs(120),
    )
    .await
    .map_err(|e| format!("没有获得管理员授权，或修复失败：{e}"))?;
    let left = disabled_services();
    if left.is_empty() {
        Ok("已恢复。请重启电脑，然后再安装 ChatGPT".into())
    } else {
        Err(format!(
            "没有修复成功（{}），可能被公司策略或安全软件限制，请联系客服",
            left.join("、")
        ))
    }
}

fn runtimes(home: &Path) -> Vec<Check> {
    const AUTO: &str = "未安装，需要时会自动安装";
    let node = NodeRuntime::location(home).installed_version();
    let mut out = vec![check(
        "Node.js",
        Level::Info,
        node.map_or(AUTO.into(), |v| format!("{v}（AIDock 自带）")),
        None,
    )];
    if cfg!(windows) {
        let git = GitRuntime::location(home).installed_version();
        let detail = match (has_git(), git) {
            (true, _) => "使用电脑上已安装的".to_string(),
            (false, Some(v)) => format!("{v}（AIDock 自带）"),
            (false, None) => AUTO.into(),
        };
        out.push(check("Git", Level::Info, detail, None));
    }
    out
}

/// 安装记录是否完好，以及装过命令行工具时终端能不能找到它们。
fn records(home: &Path) -> Check {
    let state = match State::load(home) {
        Ok(s) => s,
        Err(_) => {
            return check(
                "安装记录",
                Level::Fail,
                "文件已损坏",
                Some("请联系客服处理，不会影响已经装好的工具"),
            );
        }
    };
    let has_commands = state
        .tools
        .values()
        .any(|t| matches!(t, ToolState::Npm { .. }));
    if has_commands && !crate::paths::is_on_path() {
        return check(
            "终端命令",
            Level::Warn,
            "终端里找不到 AIDock 安装的命令",
            Some("在工具列表里对命令行工具点一次“检查更新”即可修复"),
        );
    }
    check(
        "安装记录",
        Level::Ok,
        format!("通过 AIDock 安装了 {} 个工具", state.tools.len()),
        None,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn knows_every_download_host() {
        let all = crate::builtin::recipes().unwrap();
        for r in &all {
            for (p, pr) in r.platforms.iter() {
                let hosts = source_hosts(&pr.source);
                let npm = matches!(pr.source, Source::Npm { .. });
                assert_eq!(hosts.is_empty(), npm, "{} {p:?}", r.id);
                assert!(hosts.iter().all(|h| h.contains('.') && !h.contains('{')));
            }
        }
    }

    #[test]
    fn describes_the_catalog() {
        let day = 86_400;
        let mut list = ToolList {
            version: 7,
            origin: Origin::Online {
                expires_at: now_secs() as i64 + 3 * day + 60,
            },
            ..Default::default()
        };
        let c = describe_catalog(&list, None);
        assert_eq!(c.level, Level::Ok);
        assert_eq!(c.detail, "在线清单，还有 3 天到期，版本 7");
        // 更新失败要提醒，但说明不影响使用；没有启用时不算失败
        let c = describe_catalog(&list, Some(UpdateError::Network("连接超时".into())));
        assert_eq!(c.level, Level::Warn);
        assert!(c.detail.contains("连接超时") && c.advice.unwrap().contains("不影响使用"));
        let c = describe_catalog(&list, Some(CatalogError::Expired.into()));
        assert!(c.advice.unwrap().contains("日期"));
        list = ToolList::default();
        let c = describe_catalog(&list, Some(UpdateError::Disabled));
        assert_eq!(c.level, Level::Info);
        assert_eq!(c.detail, "内置清单（没有启用在线更新）");
    }

    #[test]
    fn report_is_plain_text() {
        let checks = [check("网络", Level::Fail, "连不上", Some("重试"))];
        assert_eq!(
            report("1.0", &checks),
            "AIDock 1.0 诊断报告\n[异常] 网络：连不上\n"
        );
    }

    #[test]
    fn corrupt_records_are_reported() {
        let home = tempfile::tempdir().unwrap();
        assert_eq!(records(home.path()).level, Level::Ok);
        std::fs::write(home.path().join("state.json"), "{").unwrap();
        assert_eq!(records(home.path()).level, Level::Fail);
    }
}
