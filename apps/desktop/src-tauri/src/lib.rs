use aidock_core::env::Environment;
use serde::Serialize;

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
        arch: env.arch.map(|a| a.as_str()),
    }
}

pub fn run() {
    tauri::Builder::default()
        .invoke_handler(tauri::generate_handler![environment])
        .run(tauri::generate_context!())
        .expect("启动 AIDock 失败");
}
