use std::io::{IsTerminal, Read};

use aidock_server::settings::{self, Settings};
use aidock_server::{App, auth, connect, serve};
use anyhow::{Context, Result, ensure};
use clap::{Parser, Subcommand};
use sqlx::PgPool;
use tracing_subscriber::filter::{LevelFilter, Targets};
use tracing_subscriber::prelude::*;

/// AIDock 后台服务。不带子命令时启动服务。
#[derive(Parser)]
#[command(version)]
struct Cli {
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// 启动服务（默认）
    Serve,
    /// 创建管理员（只能有一个）
    CreateAdmin {
        #[arg(long)]
        username: String,
        /// 从标准输入读取密码，而不是在终端里提示输入
        #[arg(long)]
        password_stdin: bool,
    },
    /// 忘记密码或被锁定时，重置管理员密码
    ResetPassword {
        #[arg(long)]
        password_stdin: bool,
    },
}

#[tokio::main]
async fn main() -> Result<()> {
    init_log();
    match Cli::parse().command.unwrap_or(Command::Serve) {
        Command::Serve => {
            let settings = Settings::from_env()?;
            let pool = connect(&settings.database_url).await?;
            bootstrap_admin(&pool).await?;
            let listen = settings.listen;
            serve(App::new(pool, settings).await?, listen).await
        }
        Command::CreateAdmin {
            username,
            password_stdin,
        } => {
            let pool = connect(&settings::database_url()?).await?;
            auth::create_admin(&pool, &username, read_password(password_stdin)?).await?;
            println!("已创建管理员 {username}");
            Ok(())
        }
        Command::ResetPassword { password_stdin } => {
            let pool = connect(&settings::database_url()?).await?;
            let username = auth::reset_password(&pool, read_password(password_stdin)?).await?;
            println!("已重置 {username} 的密码");
            Ok(())
        }
    }
}

fn init_log() {
    let layer = tracing_subscriber::fmt::layer()
        .with_target(false)
        .with_ansi(std::io::stdout().is_terminal());
    // sqlx 会把数据库的普通提示也记成 INFO
    let filter = Targets::new()
        .with_default(LevelFilter::INFO)
        .with_target("sqlx", LevelFilter::WARN);
    tracing_subscriber::registry()
        .with(layer)
        .with(filter)
        .init();
}

/// 还没有管理员时，用环境变量创建。已经有了就忽略这两个变量，不会改动现有的密码。
async fn bootstrap_admin(pool: &PgPool) -> Result<()> {
    let password = settings::var("AIDOCK_ADMIN_PASSWORD");
    if auth::has_admin(pool).await? {
        if password.is_some() {
            tracing::warn!("管理员已存在，可以把 AIDOCK_ADMIN_PASSWORD 从配置里删掉了");
        }
        return Ok(());
    }
    match (settings::var("AIDOCK_ADMIN_USERNAME"), password) {
        (Some(username), Some(password)) => {
            auth::create_admin(pool, &username, password).await?;
            tracing::info!("已创建管理员 {username}");
        }
        (None, None) => {
            tracing::warn!("还没有管理员，请运行 aidock-server create-admin --username <用户名>");
        }
        _ => anyhow::bail!("AIDOCK_ADMIN_USERNAME 和 AIDOCK_ADMIN_PASSWORD 要么都填，要么都不填"),
    }
    Ok(())
}

fn read_password(stdin: bool) -> Result<String> {
    if stdin {
        let mut s = String::new();
        std::io::stdin().read_to_string(&mut s)?;
        return Ok(s.trim_end_matches(['\r', '\n']).to_string());
    }
    let first = rpassword::prompt_password("请输入密码（至少 12 个字符，输入时不显示）：")
        .context("无法读取密码。不在终端里运行时，请加上 --password-stdin")?;
    let second = rpassword::prompt_password("再输入一次：")?;
    ensure!(first == second, "两次输入的密码不一样");
    Ok(first)
}
