//! `aidock` 命令行：与桌面应用共用 aidock-core，方便客服远程指导。

use std::path::PathBuf;
use std::process::ExitCode;

use aidock_core::env::Environment;
use aidock_core::recipe;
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
    Doctor,
    /// 安装一个工具（M2 实现）
    Install { id: String },
    /// 卸载一个工具（M2 实现）
    Uninstall { id: String },
    /// 校验清单文件
    Check {
        /// 一个或多个 YAML 清单文件
        #[arg(required = true)]
        files: Vec<PathBuf>,
    },
}

fn main() -> ExitCode {
    match Cli::parse().command {
        Command::Doctor => doctor(),
        Command::Install { id } | Command::Uninstall { id } => {
            eprintln!("暂不支持安装或卸载 `{id}`：安装引擎将在下一阶段（M2）提供。");
            ExitCode::from(2)
        }
        Command::Check { files } => check(&files),
    }
}

fn doctor() -> ExitCode {
    let env = Environment::detect();
    println!("AIDock {}", env!("CARGO_PKG_VERSION"));
    println!("系统：{} {}", env.os_name, env.os_version);
    println!(
        "平台：{}",
        env.platform
            .map_or("不支持（仅支持 macOS 和 Windows）", |p| p.as_str())
    );
    println!(
        "架构：{}",
        env.arch.map_or("不支持".to_string(), |a| a.to_string())
    );
    if env.is_supported() {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(1)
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
