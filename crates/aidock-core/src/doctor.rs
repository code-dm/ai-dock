//! 环境诊断：检查系统、磁盘、网络和运行环境，给出普通用户能照着做的建议。
//!
//! 诊断结果会被用户复制给客服，因此不包含用户名、主目录等个人信息。

use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

use aidock_types::{Recipe, Source};
use futures_util::future::join_all;
use serde::Serialize;

use crate::disk;
use crate::engine::{Engine, has_git};
use crate::git::GitRuntime;
use crate::runtime::NodeRuntime;
use crate::state::{State, ToolState};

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
}

fn check(name: &str, level: Level, detail: impl Into<String>, advice: Option<&str>) -> Check {
    Check {
        name: name.into(),
        level,
        detail: detail.into(),
        advice: advice.map(str::to_string),
    }
}

/// 运行全部检查。各项互不影响，网络检查同时进行，最多约 10 秒。
pub async fn run(engine: &Engine, recipes: &[Recipe]) -> Vec<Check> {
    let mut out = vec![system(engine), space(engine.home())];
    let (net, services) = tokio::join!(network(engine, recipes), appx_services());
    out.extend(net);
    out.extend(services);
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
    if let Some(p) = engine.environment().platform {
        for r in recipes {
            let Some(pr) = r.platforms.get(p) else {
                continue;
            };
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
    let (mirror, each) = tokio::join!(mirror, each);

    let total = each.len();
    let bad: Vec<_> = each.into_iter().filter(|(_, _, ok)| !ok).collect();
    if !mirror && bad.len() == total {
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
        out.push(check(
            "官方下载服务器",
            Level::Warn,
            format!("{} 连接不上（{host}）", names.join("、")),
            Some("这些工具暂时不能安装，其他工具不受影响。请稍后重试，或换一个网络"),
        ));
    }
    out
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
async fn appx_services() -> Vec<Check> {
    if !cfg!(windows) {
        return vec![];
    }
    let v = crate::powershell::run(
        "$r = @{ off = @() }; foreach ($n in 'AppXSvc','ClipSVC') { \
         $s = Get-Service $n -ErrorAction SilentlyContinue; \
         if (-not $s -or [string]$s.StartType -eq 'Disabled') { $r.off += $n } }; $r",
        &[],
        Duration::from_secs(30),
    )
    .await;
    vec![match v {
        Ok(v) => {
            let off: Vec<&str> = v["off"]
                .as_array()
                .map(|a| a.iter().filter_map(|s| s.as_str()).collect())
                .unwrap_or_default();
            if off.is_empty() {
                check("应用安装服务", Level::Ok, "正常", None)
            } else {
                check(
                    "应用安装服务",
                    Level::Warn,
                    format!("{} 被禁用", off.join("、")),
                    Some("ChatGPT 可能装不上。如果用过系统优化软件，请在里面恢复这项服务"),
                )
            }
        }
        Err(e) => check("应用安装服务", Level::Warn, format!("无法检查：{e}"), None),
    }]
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
