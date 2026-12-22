//! AIDock 私有的 Node.js 运行时：`~/.aidock/runtime/node`。
//!
//! * 不修改、也不依赖系统里已有的 Node，避免和用户自己的开发环境冲突。
//! * 版本和 SHA-256 写死在这里，哈希取自 nodejs.org 官方的 `SHASUMS256.txt`。
//!   安装包优先从国内镜像（npmmirror）下载，镜像的文件必须与官方哈希一致才会使用。
//! * 升级 Node：改 [`MODERN`]（或 [`LEGACY`]）的版本号和四个哈希，见 `docs/runtime.md`。

use std::io;
use std::path::{Path, PathBuf};

use aidock_types::Platform;

use crate::archive;
use crate::download::{DownloadError, Downloader, ProgressFn};
use crate::env::{Arch, parse_os_version};

/// 下载地址前缀，按顺序尝试。环境变量 `AIDOCK_NODE_MIRROR`（https）会排在最前面。
pub const NODE_MIRRORS: &[&str] = &[
    "https://cdn.npmmirror.com/binaries/node",
    "https://nodejs.org/dist",
];

/// 一个 Node 版本在各平台上的官方哈希。
pub struct NodeRelease {
    pub version: &'static str,
    pub darwin_arm64: &'static str,
    pub darwin_x64: &'static str,
    /// 为 `None` 表示该版本不用于 Windows。
    pub win_x64: Option<&'static str>,
    pub win_arm64: Option<&'static str>,
}

/// 当前 LTS，要求 macOS 13.5+ / Windows 10+。
pub const MODERN: NodeRelease = NodeRelease {
    version: "26.15.1",
    darwin_arm64: "61736b6519adcc3142aba5a7cffe0763cd750f96b58a27ea4c95f109d9fe6515",
    darwin_x64: "e03baed9ebdf74d98987bff133984d3546458ace517fe6669c6e995ff0c61a32",
    win_x64: Some("d2547f11d5f9b9d227c73ae32ce7c47ea9acfdf1fe77421268909c5e0c37de1e"),
    win_arm64: Some("41319cc1ed09ff2ec785fcc23343867d03e9479c5ebed3546a7fa50fb220729a"),
};

/// 给 macOS 11 ~ 13.4 用的旧 LTS（Node 22 最低支持 macOS 11，与 AIDock 一致）。
pub const LEGACY: NodeRelease = NodeRelease {
    version: "22.24.0",
    darwin_arm64: "3c50870c74752340f1413be9b5005f1b1d71dbbe8e1a890a9425568614a75b5b",
    darwin_x64: "c31d8e8e0312aa534472f9bbc08745cc00df11ec32038a29a52c34a486478741",
    win_x64: None,
    win_arm64: None,
};

/// 新版 Node 要求的最低 macOS 版本。
const MODERN_MIN_MACOS: (u32, u32) = (13, 5);

/// 选定的 Node 安装包。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NodeDist {
    pub version: &'static str,
    pub file: String,
    pub sha256: &'static str,
    pub platform: Platform,
}

impl NodeDist {
    pub fn urls(&self) -> Vec<String> {
        let mut bases: Vec<String> = std::env::var("AIDOCK_NODE_MIRROR")
            .ok()
            .filter(|m| m.starts_with("https://"))
            .into_iter()
            .collect();
        bases.extend(NODE_MIRRORS.iter().map(|s| s.to_string()));
        bases
            .iter()
            .map(|b| {
                format!(
                    "{}/v{}/{}",
                    b.trim_end_matches('/'),
                    self.version,
                    self.file
                )
            })
            .collect()
    }
}

/// 按平台、架构和系统版本选择 Node 安装包。
pub fn select(platform: Platform, arch: Arch, os_version: &str) -> NodeDist {
    match platform {
        Platform::Macos => {
            // 无法识别版本号时保守地选旧版：旧版在新系统上也能运行
            let modern = parse_os_version(os_version).is_some_and(|v| v >= MODERN_MIN_MACOS);
            let rel = if modern { &MODERN } else { &LEGACY };
            let (a, sha) = match arch {
                Arch::Arm64 => ("arm64", rel.darwin_arm64),
                Arch::X64 => ("x64", rel.darwin_x64),
            };
            NodeDist {
                version: rel.version,
                file: format!("node-v{}-darwin-{a}.tar.gz", rel.version),
                sha256: sha,
                platform,
            }
        }
        Platform::Windows => {
            let rel = &MODERN;
            let (a, sha) = match arch {
                Arch::Arm64 => ("arm64", rel.win_arm64),
                Arch::X64 => ("x64", rel.win_x64),
            };
            NodeDist {
                version: rel.version,
                file: format!("node-v{}-win-{a}.zip", rel.version),
                sha256: sha.expect("MODERN 必须提供 Windows 哈希"),
                platform,
            }
        }
    }
}

/// 已安装的 Node 运行时。
#[derive(Debug, Clone)]
pub struct NodeRuntime {
    pub dir: PathBuf,
}

/// 安装完成后写入的版本标记，用于判断是否需要重装或升级。
const VERSION_MARKER: &str = ".aidock-node-version";

impl NodeRuntime {
    /// `~/.aidock/runtime/node`
    pub fn location(home: &Path) -> NodeRuntime {
        NodeRuntime {
            dir: home.join("runtime").join("node"),
        }
    }

    /// `node` 可执行文件所在目录（加到 PATH 里）。
    pub fn bin_dir(&self) -> PathBuf {
        if cfg!(windows) {
            self.dir.clone()
        } else {
            self.dir.join("bin")
        }
    }

    pub fn node_exe(&self) -> PathBuf {
        self.bin_dir()
            .join(if cfg!(windows) { "node.exe" } else { "node" })
    }

    /// npm 的入口脚本，用 `node <npm-cli.js>` 调用，不经过 shell 或 `.cmd`。
    pub fn npm_cli(&self) -> PathBuf {
        let modules = if cfg!(windows) {
            self.dir.join("node_modules")
        } else {
            self.dir.join("lib").join("node_modules")
        };
        modules.join("npm").join("bin").join("npm-cli.js")
    }

    /// 已安装的版本；未安装或不完整时返回 `None`。
    pub fn installed_version(&self) -> Option<String> {
        if !self.node_exe().is_file() || !self.npm_cli().is_file() {
            return None;
        }
        std::fs::read_to_string(self.dir.join(VERSION_MARKER))
            .ok()
            .map(|s| s.trim().to_string())
    }
}

#[derive(Debug, thiserror::Error)]
pub enum RuntimeError {
    #[error("下载 Node.js 失败：{0}")]
    Download(#[from] DownloadError),
    #[error("安装 Node.js 失败：{0}")]
    Io(#[from] io::Error),
    #[error("替换旧版本失败，请先关闭正在运行的命令行工具（例如 Claude Code）后重试：{0}")]
    InUse(io::Error),
}

/// 确保私有 Node 已安装且是 `dist` 指定的版本，返回运行时位置。
pub async fn ensure(
    dl: &Downloader,
    home: &Path,
    dist: &NodeDist,
    progress: ProgressFn<'_>,
) -> Result<NodeRuntime, RuntimeError> {
    let rt = NodeRuntime::location(home);
    if rt.installed_version().as_deref() == Some(dist.version) {
        return Ok(rt);
    }

    let archive = home.join("cache").join(&dist.file);
    dl.download(&dist.urls(), &archive, Some(dist.sha256), progress)
        .await?;

    let runtime_dir = home.join("runtime");
    let staging = runtime_dir.join(".node-staging");
    let old = runtime_dir.join(".node-old");
    let is_zip = dist.file.ends_with(".zip");
    let version = dist.version;
    let target = rt.dir.clone();
    let archive2 = archive.clone();
    tokio::task::spawn_blocking(move || -> Result<(), RuntimeError> {
        remove_dir_if_exists(&staging)?;
        if is_zip {
            archive::extract_zip(&archive2, &staging)?;
        } else {
            archive::extract_tar_gz(&archive2, &staging)?;
        }
        let inner = archive::single_top_dir(&staging)?;
        std::fs::write(inner.join(VERSION_MARKER), version)?;
        replace_dir(&inner, &target, &old)?;
        let _ = std::fs::remove_dir_all(&staging);
        Ok(())
    })
    .await
    .map_err(io::Error::other)??;
    let _ = tokio::fs::remove_file(&archive).await;
    Ok(rt)
}

/// 用 `new` 整体替换 `target`；失败时还原旧版。`old` 是同一目录下的临时位置。
pub(crate) fn replace_dir(new: &Path, target: &Path, old: &Path) -> Result<(), RuntimeError> {
    remove_dir_if_exists(old)?;
    if target.exists() {
        rename_retry(target, old).map_err(RuntimeError::InUse)?;
    }
    if let Err(e) = rename_retry(new, target) {
        if old.exists() {
            let _ = rename_retry(old, target);
        }
        return Err(e.into());
    }
    let _ = std::fs::remove_dir_all(old);
    Ok(())
}

/// Windows 上刚写入的文件可能正被安全软件扫描，改名会暂时被拒绝，稍等重试。
fn rename_retry(from: &Path, to: &Path) -> io::Result<()> {
    let mut tries = if cfg!(windows) { 10 } else { 0 };
    loop {
        match std::fs::rename(from, to) {
            Err(e) if e.kind() == io::ErrorKind::PermissionDenied && tries > 0 => {
                tries -= 1;
                std::thread::sleep(std::time::Duration::from_millis(500));
            }
            r => return r,
        }
    }
}

pub(crate) fn remove_dir_if_exists(dir: &Path) -> io::Result<()> {
    match std::fs::remove_dir_all(dir) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picks_modern_node_on_recent_macos() {
        let d = select(Platform::Macos, Arch::Arm64, "14.5");
        assert_eq!(d.version, MODERN.version);
        assert_eq!(d.file, "node-v26.15.1-darwin-arm64.tar.gz");
        assert_eq!(d.sha256, MODERN.darwin_arm64);
        assert_eq!(
            select(Platform::Macos, Arch::X64, "13.5.0").version,
            MODERN.version
        );
    }

    #[test]
    fn picks_legacy_node_on_old_or_unknown_macos() {
        for v in ["11.7.10", "13.4", "garbage"] {
            let d = select(Platform::Macos, Arch::X64, v);
            assert_eq!(d.version, LEGACY.version, "{v}");
            assert_eq!(d.sha256, LEGACY.darwin_x64);
        }
    }

    #[test]
    fn picks_windows_zip_by_arch() {
        let d = select(Platform::Windows, Arch::Arm64, "10.0.22631");
        assert_eq!(d.file, "node-v26.15.1-win-arm64.zip");
        assert_eq!(Some(d.sha256), MODERN.win_arm64);
    }

    #[test]
    fn mirrors_come_first_then_official() {
        let d = select(Platform::Windows, Arch::X64, "10.0");
        let urls = d.urls();
        assert!(urls.iter().all(|u| u.starts_with("https://")));
        assert_eq!(
            urls.last().unwrap(),
            "https://nodejs.org/dist/v26.15.1/node-v26.15.1-win-x64.zip"
        );
    }

    #[test]
    fn hashes_look_like_sha256() {
        for rel in [&MODERN, &LEGACY] {
            for h in [
                Some(rel.darwin_arm64),
                Some(rel.darwin_x64),
                rel.win_x64,
                rel.win_arm64,
            ]
            .into_iter()
            .flatten()
            {
                assert_eq!(h.len(), 64);
                assert!(
                    h.bytes()
                        .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
                );
            }
        }
    }

    #[test]
    fn replace_dir_swaps_or_restores() {
        let d = tempfile::tempdir().unwrap();
        let (new, target, old) = (d.path().join("n"), d.path().join("t"), d.path().join("o"));
        for (dir, text) in [(&new, "2"), (&target, "1")] {
            std::fs::create_dir(dir).unwrap();
            std::fs::write(dir.join("v"), text).unwrap();
        }
        replace_dir(&new, &target, &old).unwrap();
        assert_eq!(std::fs::read_to_string(target.join("v")).unwrap(), "2");
        assert!(!old.exists() && !new.exists());
        // 新目录不存在：失败并保留现有版本
        assert!(replace_dir(&new, &target, &old).is_err());
        assert_eq!(std::fs::read_to_string(target.join("v")).unwrap(), "2");
    }

    #[test]
    fn incomplete_runtime_is_not_installed() {
        let home = tempfile::tempdir().unwrap();
        let rt = NodeRuntime::location(home.path());
        std::fs::create_dir_all(&rt.dir).unwrap();
        std::fs::write(rt.dir.join(VERSION_MARKER), "26.15.1").unwrap();
        assert_eq!(rt.installed_version(), None);
    }
}
