mod tools;

use std::time::Duration;

use aidock_core::env::Environment;
use aidock_core::paths;
use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, WindowEvent};

use tools::Tools;

/// 前端 `src/api.ts` 中 `EnvironmentInfo` 的来源。
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct EnvironmentInfo {
    app_version: &'static str,
    os_name: String,
    os_version: String,
    platform: Option<&'static str>,
    arch: Option<&'static str>,
}

#[tauri::command]
fn environment() -> EnvironmentInfo {
    let env = Environment::detect();
    EnvironmentInfo {
        app_version: env!("CARGO_PKG_VERSION"),
        os_name: env.os_name,
        os_version: env.os_version,
        platform: env.platform.map(|p| p.as_str()),
        // 显示硬件的真实架构（x64 版程序在 Windows ARM 上转译运行时也显示 arm64）
        arch: env.host_arch.map(|a| a.as_str()),
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct CliStatus {
    /// `~/.aidock/bin` 中已有 aidock 入口。
    installed: bool,
    /// 应用内置了 aidock 命令（开发模式下通常没有）。
    bundled: bool,
}

#[tauri::command]
fn cli_status() -> CliStatus {
    CliStatus {
        installed: paths::cli_installed(),
        bundled: paths::bundled_cli().is_ok_and(|p| p.exists()),
    }
}

/// 安装命令行工具，返回入口文件路径。
#[tauri::command]
fn install_cli() -> Result<String, String> {
    let bundled = paths::bundled_cli().map_err(|e| e.to_string())?;
    paths::install_cli(&bundled)
        .map(|p| p.display().to_string())
        .map_err(|e| e.to_string())
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct UpdateInfo {
    version: String,
    notes: Option<String>,
    /// 旧版本有严重问题，需要尽快更新。
    mandatory: bool,
}

const NOT_ENABLED: &str = "这个版本没有启用自动更新，请到官网下载新版本";

/// 只有发布版的配置（tauri.release.conf.json）里才启用自动更新。
fn updater_enabled(app: &AppHandle) -> bool {
    app.config().plugins.0.contains_key("updater")
}

/// 查询新版本。配置了后台时由后台决定（灰度、下线），否则读 CDN 上的 latest.json。
/// 后台连不上时不改用 latest.json，否则已经下线的版本又会推送出去。
async fn find_update(
    app: &AppHandle,
) -> Result<Option<tauri_plugin_updater::Update>, Box<dyn std::error::Error + Send + Sync>> {
    use tauri_plugin_updater::UpdaterExt;
    // 只限制查询，不限制下载：插件下载更新包时不使用这个时间
    let mut builder = app.updater_builder().timeout(Duration::from_secs(20));
    if let Some(url) = app.state::<Tools>().remote().and_then(|r| r.update_url()) {
        builder = builder.endpoints(vec![url.parse()?])?;
    }
    Ok(builder.build()?.check().await?)
}

#[tauri::command]
async fn check_update(app: AppHandle) -> Result<Option<UpdateInfo>, String> {
    if !updater_enabled(&app) {
        return Err(NOT_ENABLED.into());
    }
    let update = find_update(&app)
        .await
        .map_err(|e| format!("没能检查更新，请检查网络后重试（{e}）"))?;
    Ok(update.map(|u| UpdateInfo {
        mandatory: u.raw_json["mandatory"] == true,
        version: u.version,
        notes: u.body,
    }))
}

/// 下载并安装更新，成功后重启应用。
#[tauri::command]
async fn install_update(app: AppHandle) -> Result<(), String> {
    if !updater_enabled(&app) {
        return Err(NOT_ENABLED.into());
    }
    // 更新完会重启 AIDock，不能打断正在进行的安装
    if app.state::<Tools>().busy() {
        return Err("正在安装或卸载工具，请等它完成后再更新".into());
    }
    let update = find_update(&app)
        .await
        .map_err(|e| e.to_string())?
        .ok_or("已经是最新版本")?;
    // 更新包的签名由插件用 tauri.conf 中的公钥校验
    update
        .download_and_install(|_, _| {}, || {})
        .await
        .map_err(|e| e.to_string())?;
    app.restart()
}

/// 用户确认后退出（安装过程中点关闭按钮时，窗口不会直接关闭）。
#[tauri::command]
fn quit(app: AppHandle) {
    app.exit(0);
}

pub fn run() {
    tauri::Builder::default()
        .manage(Tools::new())
        .on_window_event(|window, event| {
            if let WindowEvent::CloseRequested { api, .. } = event
                && window.state::<Tools>().busy()
            {
                api.prevent_close();
                let _ = window.emit("close-requested", ());
            }
        })
        .setup(|app| {
            if updater_enabled(app.handle()) {
                app.handle()
                    .plugin(tauri_plugin_updater::Builder::new().build())?;
            }
            let handle = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                handle.state::<Tools>().keep_updated().await;
            });
            let handle = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                let tools = handle.state::<Tools>();
                let changed = || drop(handle.emit("config-changed", ()));
                tools.keep_config_updated(changed).await;
            });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            environment,
            cli_status,
            install_cli,
            check_update,
            install_update,
            quit,
            tools::list_tools,
            tools::plan,
            tools::install,
            tools::uninstall,
            tools::cancel,
            tools::open_tool,
            tools::quit_tool,
            tools::open_homepage,
            tools::diagnose,
            tools::fix,
            tools::contact,
            tools::open_support,
            tools::privacy,
            tools::set_stats,
            tools::storage,
            tools::cleanup
        ])
        .run(tauri::generate_context!())
        .expect("启动 AIDock 失败");
}
