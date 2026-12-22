//! AIDock 私有的 Git for Windows：`~/.aidock/runtime/git`，仅用于 Windows。
//!
//! * 系统里已有 Git 时直接用系统的，不安装。
//! * 用官方便携版（PortableGit），不需要管理员权限，不改系统设置。它是自解压程序，
//!   这里直接解压其中的 7z 数据而不运行它：没有弹窗，也不会因为运行陌生程序被安全软件拦截。
//! * 版本和 SHA-256 写死在这里，取自官方 GitHub Release；优先从 npmmirror 下载，
//!   哈希不一致的文件不会使用。升级方法见 `docs/runtime.md`。

use std::io;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use crate::archive;
use crate::download::{DownloadError, Downloader, ProgressFn};
use crate::env::Arch;
use crate::runtime::{RuntimeError, remove_dir_if_exists, replace_dir};

pub const VERSION: &str = "2.56.1.2";
const TAG: &str = "v2.56.1.windows.2";
const SHA256_X64: &str = "61c3b2828a05e801c8b0f70abfd6df3d8af8c25dfd117d96aadb28f6f326f391";
const SHA256_ARM64: &str = "6f417e0941afd7fb2db81ffea2984bb77b8df23e595cb183bc38fb3b6d43e30e";

/// 下载地址前缀，按顺序尝试。环境变量 `AIDOCK_GIT_MIRROR`（https）会排在最前面。
const MIRRORS: &[&str] = &[
    "https://cdn.npmmirror.com/binaries/git-for-windows",
    "https://github.com/git-for-windows/git/releases/download",
];

const VERSION_MARKER: &str = ".aidock-git-version";

#[derive(Debug, thiserror::Error)]
pub enum GitError {
    #[error("下载 Git 失败：{0}")]
    Download(#[from] DownloadError),
    #[error("安装 Git 失败：{0}")]
    Io(#[from] io::Error),
    #[error("初始化 Git 失败：{0}")]
    PostInstall(String),
    #[error("{0}")]
    Replace(RuntimeError),
}

fn package(arch: Arch) -> (String, &'static str) {
    let (suffix, sha) = match arch {
        Arch::X64 => ("64-bit", SHA256_X64),
        Arch::Arm64 => ("arm64", SHA256_ARM64),
    };
    (format!("PortableGit-{VERSION}-{suffix}.7z.exe"), sha)
}

fn urls(file: &str) -> Vec<String> {
    std::env::var("AIDOCK_GIT_MIRROR")
        .ok()
        .filter(|m| m.starts_with("https://"))
        .into_iter()
        .chain(MIRRORS.iter().map(|s| s.to_string()))
        .map(|b| format!("{}/{TAG}/{file}", b.trim_end_matches('/')))
        .collect()
}

#[derive(Debug, Clone)]
pub struct GitRuntime {
    pub dir: PathBuf,
}

impl GitRuntime {
    /// `~/.aidock/runtime/git`。`npm::windows_wrapper` 里写死了同样的路径。
    pub fn location(home: &Path) -> GitRuntime {
        GitRuntime {
            dir: home.join("runtime").join("git"),
        }
    }

    /// 已安装的版本；未安装或不完整时返回 `None`。
    pub fn installed_version(&self) -> Option<String> {
        if !self.dir.join("cmd").join("git.exe").is_file()
            || !self.dir.join("bin").join("bash.exe").is_file()
        {
            return None;
        }
        std::fs::read_to_string(self.dir.join(VERSION_MARKER))
            .ok()
            .map(|s| s.trim().to_string())
    }
}

/// 确保私有 Git 已安装且是当前版本。
pub async fn ensure(
    dl: &Downloader,
    home: &Path,
    arch: Arch,
    progress: ProgressFn<'_>,
) -> Result<GitRuntime, GitError> {
    let rt = GitRuntime::location(home);
    if rt.installed_version().as_deref() == Some(VERSION) {
        return Ok(rt);
    }
    let (file, sha) = package(arch);
    let sfx = home.join("cache").join(&file);
    dl.download(&urls(&file), &sfx, Some(sha), progress).await?;

    let runtime_dir = home.join("runtime");
    let staging = runtime_dir.join(".git-staging");
    if let Err(e) = prepare(&sfx, &staging).await {
        // 解压后约 450 MB，失败时不留在用户电脑上
        let _ = tokio::fs::remove_dir_all(&staging).await;
        return Err(e);
    }

    let (target, old) = (rt.dir.clone(), runtime_dir.join(".git-old"));
    tokio::task::spawn_blocking(move || replace_dir(&staging, &target, &old))
        .await
        .map_err(io::Error::other)?
        .map_err(GitError::Replace)?;
    let _ = tokio::fs::remove_file(&sfx).await;
    Ok(rt)
}

/// 解压、初始化并确认能运行，最后写入版本标记。
async fn prepare(sfx: &Path, staging: &Path) -> Result<(), GitError> {
    let (src, dst) = (sfx.to_path_buf(), staging.to_path_buf());
    tokio::task::spawn_blocking(move || {
        remove_dir_if_exists(&dst)?;
        archive::extract_7z_sfx(&src, &dst)
    })
    .await
    .map_err(io::Error::other)??;
    post_install(staging).await?;

    let mut cmd = tokio::process::Command::new(staging.join("bin").join("bash.exe"));
    cmd.args(["--noprofile", "--norc", "-c", "git --version"]);
    let (ok, text) = run_hidden(cmd, staging).await?;
    if !ok || !text.contains("git version") {
        return Err(GitError::PostInstall(format!("Git 无法运行：{text}")));
    }
    std::fs::write(staging.join(VERSION_MARKER), VERSION)?;
    Ok(())
}

/// 在 `dir` 中不弹窗地运行命令，返回是否成功和最后几行输出。
async fn run_hidden(
    mut cmd: tokio::process::Command,
    dir: &Path,
) -> Result<(bool, String), GitError> {
    cmd.current_dir(dir)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    let out = tokio::time::timeout(Duration::from_secs(5 * 60), cmd.output())
        .await
        .map_err(|_| GitError::PostInstall("运行超时".into()))??;
    let text = [out.stdout, out.stderr].concat();
    let text = String::from_utf8_lossy(&text);
    let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
    let tail = lines[lines.len().saturating_sub(5)..].join(" ");
    Ok((out.status.success(), tail))
}

/// 官方自解压程序在解压后运行的初始化脚本，运行完会删除自己。
async fn post_install(dir: &Path) -> Result<(), GitError> {
    let script = dir.join("post-install.bat");
    if !script.is_file() {
        return Err(GitError::PostInstall("缺少 post-install.bat".into()));
    }
    let root = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
    let mut cmd = tokio::process::Command::new(Path::new(&root).join(r"System32\cmd.exe"));
    // 用相对路径，避免中文用户名的路径经过 cmd 解析
    cmd.args(["/d", "/c", "post-install.bat"]);
    let (_, text) = run_hidden(cmd, dir).await?;
    // 脚本运行途中删除自己，cmd 的退出码因此不可靠，以脚本是否还在为准
    if script.exists() {
        return Err(GitError::PostInstall(text));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picks_package_and_mirrors() {
        let (f, sha) = package(Arch::Arm64);
        assert_eq!(f, "PortableGit-2.56.1.2-arm64.7z.exe");
        assert_eq!(sha, SHA256_ARM64);
        let (f, _) = package(Arch::X64);
        let u = urls(&f);
        assert!(u.iter().all(|u| u.starts_with("https://")));
        assert_eq!(
            u.last().unwrap(),
            "https://github.com/git-for-windows/git/releases/download/v2.56.1.windows.2/PortableGit-2.56.1.2-64-bit.7z.exe"
        );
        for h in [SHA256_X64, SHA256_ARM64] {
            assert!(h.len() == 64 && h.bytes().all(|b| b.is_ascii_hexdigit()));
        }
    }

    #[test]
    fn incomplete_git_is_not_installed() {
        let home = tempfile::tempdir().unwrap();
        let rt = GitRuntime::location(home.path());
        for f in ["cmd/git.exe", "bin/bash.exe"] {
            assert_eq!(rt.installed_version(), None);
            let p = rt.dir.join(f);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, "x").unwrap();
        }
        assert_eq!(rt.installed_version(), None);
        std::fs::write(rt.dir.join(VERSION_MARKER), VERSION).unwrap();
        assert_eq!(rt.installed_version().as_deref(), Some(VERSION));
    }
}
