//! 查找命令行工具：先找 AIDock 装的，再找用户自己装的（Homebrew、npm、官方脚本等）。

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use crate::detect::find_version;

/// 一个能正常运行的命令。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    pub path: PathBuf,
    pub version: Option<String>,
}

/// `cmd` 是清单里的检测命令，例如 `claude --version`；能成功运行才算找到。
pub async fn find(cmd: &str, home: &Path) -> Option<Found> {
    let mut parts = cmd.split_whitespace();
    let name = parts.next()?;
    let args: Vec<&str> = parts.collect();
    let bin = home.join("bin");
    let own = bin.join(crate::npm::wrapper_file(name));
    if own.is_file()
        && let Some(version) = run(&own, &args, None).await
    {
        return Some(Found { path: own, version });
    }
    let mut dirs: Vec<PathBuf> = std::env::split_paths(&std::env::var_os("PATH")?).collect();
    let from_desktop = !dirs.iter().any(|d| is_user_dir(d));
    dirs.extend(usual_dirs());
    let found = search(name, &args, &dirs, &bin).await;
    if found.is_some() || !from_desktop {
        return found;
    }
    // nvm、fnm 等把命令放在自定义的位置，只有用户的终端知道
    let mut all = shell_dirs().await.to_vec();
    if all.is_empty() {
        return None;
    }
    all.extend(dirs);
    search(name, &args, &all, &bin).await
}

/// 从访达或程序坞启动的应用，PATH 里只有系统目录。
fn is_user_dir(d: &Path) -> bool {
    const SYSTEM: [&str; 4] = ["/usr/bin", "/bin", "/usr/sbin", "/sbin"];
    cfg!(windows) || !SYSTEM.iter().any(|s| d == Path::new(s))
}

/// 各种安装方式常用的目录。
#[cfg(not(windows))]
fn usual_dirs() -> Vec<PathBuf> {
    let mut dirs = vec!["/opt/homebrew/bin".into(), "/usr/local/bin".into()];
    if let Some(home) = std::env::home_dir() {
        let subs = [
            ".local/bin",
            ".claude/local",
            ".npm-global/bin",
            ".bun/bin",
            ".volta/bin",
            "Library/pnpm",
        ];
        dirs.extend(subs.map(|s| home.join(s)));
    }
    dirs
}

/// 各种安装方式常用的目录。刚装好的工具可能还不在 AIDock 启动时得到的 PATH 里。
#[cfg(windows)]
fn usual_dirs() -> Vec<PathBuf> {
    [
        r"%APPDATA%\npm",
        r"%USERPROFILE%\.local\bin",
        r"%LOCALAPPDATA%\Microsoft\WinGet\Links",
        r"%LOCALAPPDATA%\pnpm",
        r"%LOCALAPPDATA%\Volta\bin",
        r"%USERPROFILE%\.bun\bin",
        r"%USERPROFILE%\scoop\shims",
        r"%ProgramFiles%\nodejs",
    ]
    .iter()
    .filter_map(|d| crate::detect::expand_path(d))
    .collect()
}

fn file_names(name: &str) -> Vec<String> {
    if cfg!(windows) {
        vec![format!("{name}.exe"), format!("{name}.cmd")]
    } else {
        vec![name.to_string()]
    }
}

/// 依次尝试各目录里的命令。`own` 是 AIDock 自己的目录，已经找过了。
async fn search(name: &str, args: &[&str], dirs: &[PathBuf], own: &Path) -> Option<Found> {
    let usable = |d: &&PathBuf| {
        d.is_absolute()
            && d.as_path() != own
            // 商店应用的别名：运行它可能会打开应用窗口
            && !d.ends_with("Microsoft/WindowsApps")
    };
    let dirs: Vec<&PathBuf> = dirs.iter().filter(usable).collect();
    let mut tried = Vec::new();
    for dir in &dirs {
        for file in file_names(name) {
            let path = dir.join(file);
            if !path.is_file() || tried.contains(&path) {
                continue;
            }
            // npm 装的命令要靠 PATH 找到 node，优先用同一个目录里的
            let all = std::iter::once(dir).chain(&dirs);
            let env = std::env::join_paths(all).ok();
            if let Some(version) = run(&path, args, env).await {
                return Some(Found { path, version });
            }
            tried.push(path);
        }
    }
    None
}

/// 运行命令；成功时返回输出中的版本号。
async fn run(file: &Path, args: &[&str], path: Option<OsString>) -> Option<Option<String>> {
    let mut c = tokio::process::Command::new(file);
    c.args(args);
    if let Some(p) = path {
        c.env("PATH", p);
    }
    let text = output(&mut c, Duration::from_secs(20)).await?;
    Some(find_version(&text))
}

async fn output(c: &mut tokio::process::Command, timeout: Duration) -> Option<String> {
    c.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    #[cfg(windows)]
    c.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    let out = tokio::time::timeout(timeout, c.output()).await.ok()?.ok()?;
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    out.status.success().then_some(text)
}

const MARK: &str = "__AIDOCK_PATH__";

/// 用户终端里的 PATH。要运行用户的 shell 配置，可能很慢，只取一次。
/// 只在从桌面启动时使用：在终端里运行交互式 shell 会抢走终端，而且那时 PATH 已经是完整的。
async fn shell_dirs() -> &'static [PathBuf] {
    static DIRS: tokio::sync::OnceCell<Vec<PathBuf>> = tokio::sync::OnceCell::const_new();
    DIRS.get_or_init(async || {
        let shell = std::env::var_os("SHELL").unwrap_or_else(|| "/bin/zsh".into());
        let mut c = tokio::process::Command::new(shell);
        c.args(["-ilc", &format!("printf '\\n{MARK}%s\\n' \"$PATH\"")]);
        let text = output(&mut c, Duration::from_secs(10)).await;
        text.map(|t| parse_shell_path(&t)).unwrap_or_default()
    })
    .await
}

/// 用户的 shell 配置可能会输出别的内容，只取带标记的那一行。
fn parse_shell_path(text: &str) -> Vec<PathBuf> {
    text.lines()
        .find_map(|l| l.strip_prefix(MARK))
        .map(|p| std::env::split_paths(p).collect())
        .unwrap_or_default()
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn script(dir: &Path, name: &str, body: &str) {
        use std::os::unix::fs::PermissionsExt;
        std::fs::create_dir_all(dir).unwrap();
        let file = dir.join(name);
        std::fs::write(&file, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    #[tokio::test]
    async fn searches_other_install_locations() {
        let d = tempfile::tempdir().unwrap();
        let dir = |n: &str| d.path().join(n);
        script(&dir("own"), "tool", "echo 9.9.9");
        script(&dir("broken"), "tool", "exit 1");
        // 和 npm 装的命令一样，要靠 PATH 找到同一个目录里的程序
        script(&dir("good"), "tool", "helper-of-tool");
        script(&dir("good"), "helper-of-tool", "echo 'tool 1.2.3'");
        let dirs = ["own", "missing", "broken", "good"].map(dir);
        let mut dirs = dirs.to_vec();
        dirs.push("/bin".into());
        let found = search("tool", &["--version"], &dirs, &dir("own")).await;
        assert_eq!(
            found,
            Some(Found {
                path: dir("good").join("tool"),
                version: Some("1.2.3".into())
            })
        );
        assert_eq!(search("tool", &[], &dirs[..3], &dir("own")).await, None);
    }

    #[test]
    fn reads_path_from_noisy_shell_output() {
        let text = format!("Welcome!\n\n{MARK}/a/bin:/b c/bin\nbye\n");
        assert_eq!(
            parse_shell_path(&text),
            [PathBuf::from("/a/bin"), PathBuf::from("/b c/bin")]
        );
        assert!(parse_shell_path("oops").is_empty());
    }

    #[test]
    fn knows_desktop_path() {
        assert!(!is_user_dir(Path::new("/usr/bin")));
        assert!(is_user_dir(Path::new("/opt/homebrew/bin")));
    }
}
