//! 查找命令行工具：先找 AIDock 装的，再找用户自己装的（Homebrew、npm、官方脚本等）。

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use crate::detect::find_version;

/// 一个能正常运行的命令。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    pub path: PathBuf,
    pub version: Option<String>,
}

/// 单个命令、以及整个查找过程最多用多久。有的命令会卡住，不能让整个工具列表一直等它。
const ONE: Duration = Duration::from_secs(15);
const TOTAL: Duration = Duration::from_secs(25);

/// 一次查找的进度。
struct Search<'a> {
    name: &'a str,
    args: Vec<&'a str>,
    /// AIDock 自己的目录，单独查找。
    own: PathBuf,
    until: Instant,
    /// 卡住的命令，不再重试。只是运行失败的可以换个 PATH 再试，例如这次才找到 node。
    stuck: Vec<PathBuf>,
}

/// `cmd` 是清单里的检测命令，例如 `claude --version`；能成功运行才算找到。
pub async fn find(cmd: &str, home: &Path) -> Option<Found> {
    let mut parts = cmd.split_whitespace();
    let name = parts.next()?;
    let mut s = Search {
        name,
        args: parts.collect(),
        own: home.join("bin"),
        until: Instant::now() + TOTAL,
        stuck: Vec::new(),
    };
    let own = s.own.join(crate::npm::wrapper_file(name));
    if own.is_file()
        && let Some(version) = s.run(&own, None).await
    {
        return Some(Found { path: own, version });
    }
    let mut dirs: Vec<PathBuf> = std::env::split_paths(&std::env::var_os("PATH")?).collect();
    let from_desktop = !dirs.iter().any(|d| is_user_dir(d));
    dirs.extend(usual_dirs());
    let found = s.search(&dirs).await;
    if found.is_some() || !from_desktop {
        return found;
    }
    // nvm、fnm 等把命令放在自定义的位置，只有用户的终端知道
    let mut all = shell_dirs().await;
    if all.is_empty() {
        return None;
    }
    all.extend(dirs);
    s.search(&all).await
}

/// 从访达或程序坞启动的应用，PATH 里只有系统目录。
fn is_user_dir(d: &Path) -> bool {
    const SYSTEM: [&str; 4] = ["/usr/bin", "/bin", "/usr/sbin", "/sbin"];
    cfg!(windows) || !SYSTEM.iter().any(|s| d == Path::new(s))
}

/// 各种安装方式常用的目录。
#[cfg(not(windows))]
pub(crate) fn usual_dirs() -> Vec<PathBuf> {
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
pub(crate) fn usual_dirs() -> Vec<PathBuf> {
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

impl Search<'_> {
    /// 依次尝试各目录里的命令。
    async fn search(&mut self, dirs: &[PathBuf]) -> Option<Found> {
        let usable = |d: &&PathBuf| {
            d.is_absolute()
                && **d != self.own
                // 商店应用的别名：运行它可能会打开应用窗口
                && !d.ends_with("Microsoft/WindowsApps")
        };
        let dirs: Vec<&PathBuf> = dirs.iter().filter(usable).collect();
        let mut tried = Vec::new();
        for dir in &dirs {
            for file in file_names(self.name) {
                let path = dir.join(file);
                if !path.is_file() || tried.contains(&path) {
                    continue;
                }
                // npm 装的命令要靠 PATH 找到 node，优先用同一个目录里的
                let all = std::iter::once(dir).chain(&dirs);
                let env = std::env::join_paths(all).ok();
                if let Some(version) = self.run(&path, env).await {
                    return Some(Found { path, version });
                }
                tried.push(path);
            }
        }
        None
    }

    /// 运行命令；成功时返回输出中的版本号。
    async fn run(&mut self, file: &Path, path: Option<OsString>) -> Option<Option<String>> {
        let left = self.until.saturating_duration_since(Instant::now());
        if left.is_zero() || self.stuck.iter().any(|p| p == file) {
            return None;
        }
        let mut c = tokio::process::Command::new(file);
        c.args(&self.args);
        if let Some(p) = path {
            c.env("PATH", p);
        }
        let start = Instant::now();
        let limit = ONE.min(left);
        let text = output(&mut c, limit).await;
        if text.is_none() && start.elapsed() >= limit {
            self.stuck.push(file.to_path_buf());
        }
        Some(find_version(&text?))
    }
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

/// 用户终端里的 PATH。要运行用户的 shell 配置，可能很慢，所以结果会用一段时间；
/// 之后重新读取，用户新装的 nvm 等不用重启 AIDock 也能找到。没读到时很快就会再试。
/// 只在从桌面启动时使用：在终端里运行交互式 shell 会抢走终端，而且那时 PATH 已经是完整的。
async fn shell_dirs() -> Vec<PathBuf> {
    static LAST: tokio::sync::Mutex<Option<(Instant, Vec<PathBuf>)>> =
        tokio::sync::Mutex::const_new(None);
    let mut last = LAST.lock().await;
    if let Some((at, dirs)) = &*last {
        let keep = if dirs.is_empty() { 20 } else { 300 };
        if at.elapsed() < Duration::from_secs(keep) {
            return dirs.clone();
        }
    }
    let shell = std::env::var_os("SHELL").unwrap_or_else(|| "/bin/zsh".into());
    let mut c = tokio::process::Command::new(shell);
    c.args(["-ilc", &format!("printf '\\n{MARK}%s\\n' \"$PATH\"")]);
    let text = output(&mut c, Duration::from_secs(10)).await;
    let dirs = text.map(|t| parse_shell_path(&t)).unwrap_or_default();
    *last = Some((Instant::now(), dirs.clone()));
    dirs
}

/// 用户的 shell 配置可能会输出别的内容，只取带标记的那一行。
fn parse_shell_path(text: &str) -> Vec<PathBuf> {
    text.lines()
        .find_map(|l| l.strip_prefix(MARK))
        .map(|p| std::env::split_paths(p).collect())
        .unwrap_or_default()
}

#[cfg(all(test, unix))]
pub(crate) mod tests {
    use super::*;

    /// 写一个可以马上运行的脚本。由 `cp` 写出：如果在本进程里写，别的测试恰好同时启动程序时，
    /// 子进程会短暂地继承正在写的文件，Linux 就会以“文件正忙”拒绝运行。
    pub(crate) fn script(dir: &Path, name: &str, body: &str) {
        use std::os::unix::fs::PermissionsExt;
        std::fs::create_dir_all(dir).unwrap();
        let file = dir.join(name);
        let src = dir.join(format!("{name}.src"));
        std::fs::write(&src, format!("#!/bin/sh\n{body}\n")).unwrap();
        let cp = std::process::Command::new("cp")
            .args([&src, &file])
            .status();
        assert!(cp.unwrap().success());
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
        let mut s = Search {
            name: "tool",
            args: vec!["--version"],
            own: dir("own"),
            until: Instant::now() + TOTAL,
            stuck: Vec::new(),
        };
        let found = s.search(&dirs).await;
        assert_eq!(
            found,
            Some(Found {
                path: dir("good").join("tool"),
                version: Some("1.2.3".into())
            })
        );
        assert_eq!(s.search(&dirs[..3]).await, None);
        assert!(s.stuck.is_empty());
    }

    #[tokio::test]
    async fn stuck_command_runs_only_once() {
        let d = tempfile::tempdir().unwrap();
        let log = d.path().join("log");
        let body = format!("echo x >> '{}'\nexec sleep 30", log.display());
        script(&d.path().join("bin"), "tool", &body);
        let dirs = [d.path().join("bin"), "/bin".into(), "/usr/bin".into()];
        let mut s = Search {
            name: "tool",
            args: vec![],
            own: d.path().join("own"),
            until: Instant::now() + Duration::from_secs(1),
            stuck: Vec::new(),
        };
        assert_eq!(s.search(&dirs).await, None);
        assert_eq!(s.stuck, [dirs[0].join("tool")]);
        s.until += TOTAL;
        assert_eq!(s.search(&dirs).await, None);
        assert_eq!(std::fs::read_to_string(&log).unwrap(), "x\n");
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
