//! 判断工具是否已安装。
//!
//! 已实现：`command`（运行 `~/.aidock/bin` 中的命令取版本号）、`path`（文件或目录存在）、
//! `bundle_id`（macOS 应用）、`appx_name`（Windows 应用包）、
//! `registry_display_name`（Windows exe / msi 安装的应用）。

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use aidock_types::Detect;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Status {
    Installed {
        version: Option<String>,
    },
    NotInstalled,
    /// 清单里的检测方式在这个版本还不支持。
    Unknown,
}

pub async fn detect(d: &Detect, home: &Path) -> Status {
    if let Some(cmd) = &d.command
        && let Some(version) = detect_command(cmd, &home.join("bin")).await
    {
        return Status::Installed { version };
    }
    if let Some(p) = &d.path
        && expand_path(p).is_some_and(|p| p.exists())
    {
        return Status::Installed { version: None };
    }
    let mut checked = false;
    if let Some(id) = &d.bundle_id {
        if let Some(a) = crate::macapp::find_app(&crate::macapp::app_dirs(), id) {
            return Status::Installed {
                version: Some(a.version),
            };
        }
        checked = true;
    }
    if let Some(name) = &d.appx_name {
        match crate::msix::installed_version(name).await {
            Ok(Some(v)) => return Status::Installed { version: Some(v) },
            Ok(None) => checked = true,
            Err(_) => {}
        }
    }
    if let Some(name) = &d.registry_display_name {
        if let Some(e) = crate::winapp::find(name) {
            return Status::Installed { version: e.version };
        }
        checked = true;
    }
    if d.command.is_none() && d.path.is_none() && !checked {
        // 只有本版本尚不支持的检测方式，或者检测本身失败
        return Status::Unknown;
    }
    Status::NotInstalled
}

/// 运行 `~/.aidock/bin/<命令> <参数>`；成功时返回输出中的版本号。
async fn detect_command(cmd: &str, bin_dir: &Path) -> Option<Option<String>> {
    let mut parts = cmd.split_whitespace();
    let name = parts.next()?;
    let file = bin_dir.join(crate::npm::wrapper_file(name));
    if !file.is_file() {
        return None;
    }
    let mut c = tokio::process::Command::new(&file);
    c.args(parts)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    #[cfg(windows)]
    c.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    let out = tokio::time::timeout(Duration::from_secs(20), c.output())
        .await
        .ok()?
        .ok()?;
    if !out.status.success() {
        return None;
    }
    Some(find_version(&String::from_utf8_lossy(&out.stdout)))
}

/// 从 `--version` 的输出里找出第一个形如 `1.2` 或 `1.2.3` 的版本号。
pub fn find_version(text: &str) -> Option<String> {
    text.split(|c: char| c.is_whitespace() || matches!(c, '(' | ')' | ','))
        .map(|t| t.trim_start_matches(['v', 'V']).trim_end_matches('.'))
        .find(|t| {
            // 允许 `-beta.1`、`+build` 之类的后缀，只检查前面的数字部分
            let core = t.split(['-', '+']).next().unwrap_or("");
            let segs: Vec<&str> = core.split('.').collect();
            segs.len() >= 2
                && segs
                    .iter()
                    .all(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
        })
        .map(str::to_string)
}

/// 展开 `~/` 和 `%VAR%`；变量不存在时返回 `None`。
pub fn expand_path(p: &str) -> Option<PathBuf> {
    let mut s = String::new();
    let rest = if let Some(r) = p.strip_prefix("~/").or_else(|| p.strip_prefix("~\\")) {
        s.push_str(&std::env::home_dir()?.to_string_lossy());
        s.push(std::path::MAIN_SEPARATOR);
        r
    } else {
        p
    };
    let mut it = rest.split('%');
    s.push_str(it.next().unwrap_or(""));
    let mut in_var = true;
    for seg in it {
        if in_var {
            s.push_str(&std::env::var(seg).ok()?);
        } else {
            s.push_str(seg);
        }
        in_var = !in_var;
    }
    // % 成对出现时，循环结束后 in_var 回到 true；否则说明变量没有闭合
    in_var.then(|| PathBuf::from(s))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_versions() {
        assert_eq!(
            find_version("2.1.4 (Claude Code)\n").as_deref(),
            Some("2.1.4")
        );
        assert_eq!(find_version("codex-cli 0.98.0").as_deref(), Some("0.98.0"));
        assert_eq!(find_version("v26.15.1").as_deref(), Some("26.15.1"));
        assert_eq!(
            find_version("tool 1.0.0-beta.2").as_deref(),
            Some("1.0.0-beta.2")
        );
        assert_eq!(find_version("no version here"), None);
        assert_eq!(find_version("build 42"), None);
    }

    #[test]
    fn expands_variables() {
        // SAFETY: 测试中设置一个不会与其他测试冲突的变量名
        unsafe { std::env::set_var("AIDOCK_TEST_DIR", "/opt/x") };
        assert_eq!(
            expand_path("%AIDOCK_TEST_DIR%/app"),
            Some(PathBuf::from("/opt/x/app"))
        );
        assert_eq!(expand_path("%AIDOCK_NOPE_NOT_SET%/app"), None);
        assert_eq!(expand_path("%UNCLOSED"), None);
        assert!(expand_path("~/x").unwrap().ends_with("x"));
        assert_eq!(expand_path("/plain"), Some(PathBuf::from("/plain")));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn detects_command_in_bin_dir() {
        use std::os::unix::fs::PermissionsExt;
        let home = tempfile::tempdir().unwrap();
        let bin = home.path().join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let script = bin.join("fake");
        std::fs::write(&script, "#!/bin/sh\necho 'fake 1.2.3'\n").unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        let d = Detect {
            command: Some("fake --version".into()),
            ..Default::default()
        };
        assert_eq!(
            detect(&d, home.path()).await,
            Status::Installed {
                version: Some("1.2.3".into())
            }
        );
        let missing = Detect {
            command: Some("other --version".into()),
            ..Default::default()
        };
        assert_eq!(detect(&missing, home.path()).await, Status::NotInstalled);
    }
}
