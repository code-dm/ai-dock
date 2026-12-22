//! 安装记录 `~/.aidock/state.json` 与进程锁 `~/.aidock/.lock`。
//!
//! 记录里只放卸载时需要的信息（装了哪个包、生成了哪些命令），是否已安装以实际检测为准。

use std::collections::BTreeMap;
use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

const SCHEMA: u32 = 1;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct State {
    pub schema: u32,
    #[serde(default)]
    pub tools: BTreeMap<String, ToolState>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "method", rename_all = "kebab-case")]
pub enum ToolState {
    Npm {
        package: String,
        version: String,
        /// `~/.aidock/bin` 中为它生成的命令。
        commands: Vec<String>,
        /// 安装时间（Unix 秒）。
        installed_at: u64,
    },
    MacApp {
        path: PathBuf,
        bundle_id: String,
        version: String,
        /// 安装时下载链接的 ETag；没变说明已是最新，不必重新下载。
        #[serde(default)]
        etag: Option<String>,
        installed_at: u64,
    },
    Msix {
        /// Appx 包名，例如 `OpenAI.Codex`。
        name: String,
        version: String,
        /// 同 `MacApp::etag`。
        #[serde(default)]
        etag: Option<String>,
        installed_at: u64,
    },
    /// macOS pkg 安装的应用，按 bundle id 查找。
    MacPkg {
        bundle_id: String,
        version: String,
        etag: Option<String>,
        installed_at: u64,
    },
    /// Windows exe / msi 安装的应用。
    WinApp {
        /// 清单里的 `registry_display_name`。
        display_name: String,
        version: String,
        etag: Option<String>,
        installed_at: u64,
    },
}

impl ToolState {
    /// 安装时记录的下载标识（ETag，或版本接口给出的下载地址）。
    pub fn etag(&self) -> Option<&str> {
        match self {
            ToolState::Npm { .. } => None,
            ToolState::MacApp { etag, .. }
            | ToolState::Msix { etag, .. }
            | ToolState::MacPkg { etag, .. }
            | ToolState::WinApp { etag, .. } => etag.as_deref(),
        }
    }
}

fn path(home: &Path) -> PathBuf {
    home.join("state.json")
}

impl State {
    /// 读取记录；文件不存在时返回空记录。
    pub fn load(home: &Path) -> io::Result<State> {
        match std::fs::read(path(home)) {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(|e| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("安装记录 {} 已损坏：{e}", path(home).display()),
                )
            }),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(State {
                schema: SCHEMA,
                tools: BTreeMap::new(),
            }),
            Err(e) => Err(e),
        }
    }

    /// 先写临时文件再替换，避免写到一半断电留下损坏的记录。
    pub fn save(&self, home: &Path) -> io::Result<()> {
        std::fs::create_dir_all(home)?;
        let tmp = home.join("state.json.tmp");
        let mut s = self.clone();
        s.schema = SCHEMA;
        std::fs::write(
            &tmp,
            serde_json::to_vec_pretty(&s).map_err(io::Error::other)?,
        )?;
        std::fs::rename(tmp, path(home))
    }
}

pub fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// 进程锁：同一时间只允许一个安装或卸载在进行（桌面应用和命令行共用）。
/// 进程退出时操作系统会自动释放。
pub struct InstallLock {
    _file: File,
}

impl InstallLock {
    pub fn acquire(home: &Path) -> io::Result<Option<InstallLock>> {
        std::fs::create_dir_all(home)?;
        let file = File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(home.join(".lock"))?;
        // 刚释放的锁可能还没真正空出来：别的线程恰好在启动子进程时，子进程在切换到
        // 新程序之前会短暂持有这个文件的副本。稍等再试，避免误报“另一个安装正在进行”
        for attempt in 0..10 {
            if attempt > 0 {
                std::thread::sleep(std::time::Duration::from_millis(30));
            }
            match file.try_lock() {
                Ok(()) => return Ok(Some(InstallLock { _file: file })),
                Err(std::fs::TryLockError::WouldBlock) => {}
                Err(std::fs::TryLockError::Error(e)) => return Err(e),
            }
        }
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips() {
        let home = tempfile::tempdir().unwrap();
        assert!(State::load(home.path()).unwrap().tools.is_empty());
        let mut s = State::default();
        s.tools.insert(
            "codex".into(),
            ToolState::Npm {
                package: "@openai/codex".into(),
                version: "1.0.0".into(),
                commands: vec!["codex".into()],
                installed_at: 1,
            },
        );
        s.save(home.path()).unwrap();
        let loaded = State::load(home.path()).unwrap();
        assert_eq!(loaded.schema, SCHEMA);
        assert_eq!(loaded.tools, s.tools);
        assert!(!home.path().join("state.json.tmp").exists());
    }

    #[test]
    fn reports_corruption() {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(home.path().join("state.json"), "{").unwrap();
        assert!(State::load(home.path()).is_err());
    }

    #[test]
    fn lock_is_exclusive() {
        let home = tempfile::tempdir().unwrap();
        let first = InstallLock::acquire(home.path()).unwrap();
        assert!(first.is_some());
        assert!(InstallLock::acquire(home.path()).unwrap().is_none());
        drop(first);
        assert!(InstallLock::acquire(home.path()).unwrap().is_some());
    }

    #[test]
    fn waits_briefly_for_a_lock_being_released() {
        let home = tempfile::tempdir().unwrap();
        let held = InstallLock::acquire(home.path()).unwrap();
        let t = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(60));
            drop(held);
        });
        assert!(InstallLock::acquire(home.path()).unwrap().is_some());
        t.join().unwrap();
    }
}
