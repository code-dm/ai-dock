//! 调用系统自带的 Windows PowerShell 5.1，用于签名校验和 Appx 包管理。
//!
//! * 参数一律通过环境变量传入，不拼接进脚本，避免注入。
//! * 脚本里不使用双引号，命令行转义最简单；也不用 `-EncodedCommand` 和
//!   `-ExecutionPolicy Bypass`，它们容易被安全软件当成可疑行为。
//! * 结果用 UTF-8 的 JSON 返回，中文系统上不会乱码。

use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;

use serde::Deserialize;
use serde_json::Value;

#[derive(Debug, thiserror::Error)]
pub enum PsError {
    #[error("无法运行 Windows PowerShell：{0}")]
    Launch(String),
    #[error("Windows PowerShell 运行超时")]
    Timeout,
    #[error("{message}（{hresult}）")]
    Script { message: String, hresult: String },
}

#[derive(Deserialize)]
struct Reply {
    ok: bool,
    #[serde(default)]
    data: Value,
    #[serde(default)]
    message: String,
    #[serde(default)]
    hresult: String,
}

fn wrap(script: &str) -> String {
    debug_assert!(!script.contains('"'), "脚本中不能使用双引号");
    format!(
        "$ErrorActionPreference='Stop'; $ProgressPreference='SilentlyContinue'; \
         [Console]::OutputEncoding = New-Object System.Text.UTF8Encoding $false; \
         try {{ $r = & {{ {script} }}; @{{ ok=$true; data=$r }} | ConvertTo-Json -Compress -Depth 5 }} \
         catch {{ @{{ ok=$false; message=[string]$_.Exception.Message; \
         hresult=('0x{{0:X8}}' -f $_.Exception.HResult) }} | ConvertTo-Json -Compress }}"
    )
}

fn parse_reply(stdout: &[u8]) -> Result<Value, PsError> {
    let text = String::from_utf8_lossy(stdout);
    let text = text.trim_start_matches('\u{feff}').trim();
    let r: Reply = serde_json::from_str(text)
        .map_err(|e| PsError::Launch(format!("无法解析输出（{e}）：{text}")))?;
    if r.ok {
        Ok(r.data)
    } else {
        Err(PsError::Script {
            message: r.message.trim().to_string(),
            hresult: r.hresult,
        })
    }
}

/// 运行脚本，返回脚本输出对象的 JSON。
pub async fn run(script: &str, vars: &[(&str, &str)], timeout: Duration) -> Result<Value, PsError> {
    let root = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
    let exe = PathBuf::from(root).join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
    let mut cmd = tokio::process::Command::new(exe);
    cmd.args(["-NoLogo", "-NoProfile", "-NonInteractive", "-Command"])
        .arg(wrap(script))
        .envs(vars.iter().copied())
        // 从 PowerShell 7 里启动时会继承它的模块目录，导致 5.1 加载到不兼容的模块
        .env_remove("PSModulePath")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    let out = tokio::time::timeout(timeout, cmd.output())
        .await
        .map_err(|_| PsError::Timeout)?
        .map_err(|e| PsError::Launch(e.to_string()))?;
    if out.stdout.is_empty() {
        return Err(PsError::Launch(
            String::from_utf8_lossy(&out.stderr).trim().to_string(),
        ));
    }
    parse_reply(&out.stdout)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_replies() {
        let v = parse_reply("\u{feff}{\"ok\":true,\"data\":{\"version\":\"1.0\"}}\r\n".as_bytes());
        assert_eq!(v.unwrap()["version"], "1.0");
        let e =
            parse_reply(r#"{"ok":false,"message":"拒绝访问","hresult":"0x80070005"}"#.as_bytes())
                .unwrap_err();
        assert_eq!(e.to_string(), "拒绝访问（0x80070005）");
        assert!(matches!(parse_reply(b"garbage"), Err(PsError::Launch(_))));
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn runs_real_powershell() {
        let t = Duration::from_secs(60);
        let v = run(
            "@{ echo=$env:AIDOCK_T }",
            &[("AIDOCK_T", "中文 '; exit 1 #")],
            t,
        )
        .await
        .unwrap();
        assert_eq!(v["echo"], "中文 '; exit 1 #");
        assert!(matches!(
            run("throw '出错了'", &[], t).await,
            Err(PsError::Script { message, .. }) if message == "出错了"
        ));
    }
}
