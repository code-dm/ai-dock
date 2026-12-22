//! `aidock` 命令行：与桌面应用共用 aidock-core，方便客服远程指导。

use std::io::{IsTerminal, Write};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Mutex;
use std::time::Duration;

use aidock_core::engine::{Engine, ErrorKind, Event, ToolStatus};
use aidock_core::online::{Store, ToolList};
use aidock_core::types::Recipe;
use aidock_core::{doctor as diagnose, recipe};
use clap::{Parser, Subcommand};

#[derive(Parser)]
#[command(name = "aidock", version, about = "AIDock：AI 工具安装助手")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// 检查本机环境
    Doctor {
        /// 修复能自动修复的问题（可能需要管理员授权）
        #[arg(long)]
        fix: bool,
    },
    /// 列出可以安装的工具
    List,
    /// 安装一个工具，例如：aidock install claude-code
    Install { id: String },
    /// 打开已安装的工具
    Open { id: String },
    /// 退出正在运行的桌面应用（没保存的内容请先保存）
    Quit {
        id: String,
        /// 不等它保存，直接结束
        #[arg(long)]
        force: bool,
    },
    /// 卸载一个通过 AIDock 安装的工具
    Uninstall { id: String },
    /// 校验清单文件
    Check {
        /// 一个或多个 YAML 清单文件
        #[arg(required = true)]
        files: Vec<PathBuf>,
    },
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    match Cli::parse().command {
        Command::Doctor { fix } => doctor(fix).await,
        Command::List => list().await,
        Command::Install { id } => install(&id).await,
        Command::Open { id } => open(&id).await,
        Command::Quit { id, force } => quit(&id, force).await,
        Command::Uninstall { id } => uninstall(&id).await,
        Command::Check { files } => check(&files),
    }
}

async fn doctor(fix: bool) -> ExitCode {
    let (engine, list) = match prepare(false).await {
        Ok(v) => v,
        Err(c) => return c,
    };
    eprintln!("正在检查，大约需要 10 秒…");
    let checks = diagnose::run(&engine, &list.recipes).await;
    print!("{}", diagnose::report(env!("CARGO_PKG_VERSION"), &checks));
    for c in &checks {
        if let Some(advice) = &c.advice {
            println!("  建议（{}）：{advice}", c.name);
        }
    }
    for c in checks.iter().filter(|_| fix) {
        let Some(what) = c.fix else { continue };
        match diagnose::fix(what).await {
            Ok(m) => println!("✓ {}：{m}", c.name),
            Err(e) => {
                eprintln!("✗ {}：{e}", c.name);
                return ExitCode::FAILURE;
            }
        }
    }
    if checks.iter().any(|c| c.level == diagnose::Level::Fail) {
        ExitCode::from(1)
    } else {
        ExitCode::SUCCESS
    }
}

/// 初始化引擎并读取工具清单。`refresh` 为真且太久没更新时，先花几秒检查更新；
/// 更新失败不影响使用，具体原因可以用 `aidock doctor` 查看。
async fn prepare(refresh: bool) -> Result<(Engine, ToolList), ExitCode> {
    let engine = Engine::new().map_err(|e| {
        eprintln!("初始化失败：{e}");
        ExitCode::FAILURE
    })?;
    let store = Store::new(engine.home());
    if refresh && store.is_stale() {
        let _ = store.update(&engine, Duration::from_secs(5)).await;
    }
    let list = store.load().map_err(|e| {
        eprintln!("内置清单有误（这是 AIDock 的问题，请联系客服）：{e}");
        ExitCode::FAILURE
    })?;
    Ok((engine, list))
}

/// 准备好引擎并找到工具。`install` 为真时只找能安装的，否则也包括已经下架但还装着的。
async fn find(id: &str, install: bool) -> Result<(Engine, Recipe), ExitCode> {
    let (engine, list) = prepare(install).await?;
    let installed = list.find_installed(id, &engine);
    let found = if install {
        list.find(id).cloned()
    } else {
        installed.clone()
    };
    if let Some(r) = found {
        return Ok((engine, r));
    }
    if let Some(notes) = installed.and_then(|r| r.notes) {
        eprintln!("不能安装或更新 `{id}`：{notes}");
    } else {
        let ids: Vec<&str> = list.recipes.iter().map(|r| r.id.as_str()).collect();
        eprintln!("没有找到工具 `{id}`。可以安装的有：{}", ids.join("、"));
    }
    Err(ExitCode::from(2))
}

async fn list() -> ExitCode {
    let (engine, list) = match prepare(true).await {
        Ok(v) => v,
        Err(c) => return c,
    };
    let delisted = list.delisted(&engine);
    let all = || list.recipes.iter().chain(&delisted);
    let width = all().map(|r| r.id.len()).max().unwrap_or(0);
    for r in all() {
        let status = match engine.status(r).await {
            // 已经下架，电脑上也没有了
            ToolStatus::NotInstalled if list.find(&r.id).is_none() => continue,
            ToolStatus::Installed { version: Some(v) } => format!("已安装 {v}"),
            ToolStatus::Installed { version: None } => "已安装".into(),
            ToolStatus::NotInstalled => "未安装".into(),
            ToolStatus::Unsupported => "当前系统不支持".into(),
            ToolStatus::Unknown => "暂时无法检测".into(),
        };
        let note = if list.find(&r.id).is_none() {
            "，已不在清单里，只能打开和卸载"
        } else {
            ""
        };
        println!("{:<width$}  {}（{status}{note}）", r.id, r.name);
    }
    ExitCode::SUCCESS
}

/// 在终端里显示进度：步骤一行一行打印，下载进度在同一行刷新。
struct Reporter {
    tty: bool,
    last_percent: Mutex<Option<u64>>,
}

impl Reporter {
    fn new() -> Reporter {
        Reporter {
            tty: std::io::stderr().is_terminal(),
            last_percent: Mutex::new(None),
        }
    }

    fn on(&self, ev: Event) {
        let mut last = self.last_percent.lock().unwrap();
        match ev {
            Event::Step { step } => {
                if last.take().is_some() && self.tty {
                    eprintln!();
                }
                eprintln!("→ {}", step.label());
            }
            Event::Warning { message } => {
                if last.take().is_some() && self.tty {
                    eprintln!();
                }
                eprintln!("  注意：{message}");
            }
            Event::Download {
                what,
                downloaded,
                total,
            } => {
                let Some(total) = total.filter(|t| *t > 0) else {
                    return;
                };
                let pct = downloaded * 100 / total;
                // 终端里每 1% 刷新一次；日志（非终端）里每 25% 打印一行
                let step = if self.tty { 1 } else { 25 };
                if last.is_some_and(|l| l / step == pct / step) {
                    return;
                }
                *last = Some(pct);
                let mb = |b: u64| b as f64 / 1024.0 / 1024.0;
                let line = format!(
                    "  下载 {what}：{pct:>3}%（{:.1} / {:.1} MB）",
                    mb(downloaded),
                    mb(total)
                );
                if self.tty {
                    eprint!("\r{line}");
                    let _ = std::io::stderr().flush();
                } else {
                    eprintln!("{line}");
                }
            }
        }
    }

    fn finish(&self) {
        if self.last_percent.lock().unwrap().take().is_some() && self.tty {
            eprintln!();
        }
    }
}

async fn install(id: &str) -> ExitCode {
    let (engine, r) = match find(id, true).await {
        Ok(v) => v,
        Err(c) => return c,
    };
    if let Some(notes) = &r.notes {
        eprintln!("提示：{notes}");
    }
    let rep = Reporter::new();
    let result = engine.install(&r, &|ev| rep.on(ev)).await;
    rep.finish();
    match result {
        Ok(done) => {
            let version = done.version.map(|v| format!(" {v}")).unwrap_or_default();
            println!("✓ 已安装 {}{version}", r.name);
            if !done.commands.is_empty() {
                let cmds = done.commands.join("、");
                if done.path_changed {
                    println!("  请打开一个新的终端窗口，然后输入 {cmds} 开始使用。");
                } else {
                    println!("  在终端里输入 {cmds} 开始使用。");
                }
            } else if cfg!(windows) {
                println!("  可以在开始菜单里找到它。");
            } else {
                println!("  可以在“启动台”或“应用程序”里找到它。");
            }
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("✗ 安装 {} 失败：{e}", r.name);
            ExitCode::FAILURE
        }
    }
}

async fn open(id: &str) -> ExitCode {
    let (engine, r) = match find(id, false).await {
        Ok(v) => v,
        Err(c) => return c,
    };
    match engine.open(&r).await {
        Ok(()) => {
            println!("✓ 已打开 {}", r.name);
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("✗ {}：{e}", r.name);
            ExitCode::FAILURE
        }
    }
}

async fn quit(id: &str, force: bool) -> ExitCode {
    let (engine, r) = match find(id, false).await {
        Ok(v) => v,
        Err(c) => return c,
    };
    match engine.quit(&r, force).await {
        Ok(()) => {
            println!("✓ {} 没有在运行了", r.name);
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("✗ {e}");
            if e.kind() == ErrorKind::WontQuit {
                eprintln!("  确定没有要保存的内容时，可以运行 aidock quit --force {id} 强制退出");
            }
            ExitCode::FAILURE
        }
    }
}

async fn uninstall(id: &str) -> ExitCode {
    let (engine, r) = match find(id, false).await {
        Ok(v) => v,
        Err(c) => return c,
    };
    let rep = Reporter::new();
    let result = engine.uninstall(&r, &|ev| rep.on(ev)).await;
    rep.finish();
    match result {
        Ok(()) => {
            println!("✓ 已卸载 {}", r.name);
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("✗ 卸载 {} 失败：{e}", r.name);
            if e.kind() == ErrorKind::Running {
                eprintln!("  也可以运行 aidock quit {id}，由 AIDock 退出它");
            }
            ExitCode::FAILURE
        }
    }
}

fn check(files: &[PathBuf]) -> ExitCode {
    let mut failed = false;
    for path in files {
        match std::fs::read_to_string(path)
            .map_err(|e| e.to_string())
            .and_then(|t| recipe::parse_yaml(&t).map_err(|e| e.to_string()))
        {
            Ok(r) => println!("✓ {}（{}）", path.display(), r.id),
            Err(e) => {
                failed = true;
                eprintln!("✗ {}\n{e}", path.display());
            }
        }
    }
    if failed {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}
