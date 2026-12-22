//! macOS 应用：挂载 dmg，校验 Apple 签名、公证与 bundle id，拷贝到“应用程序”，检测与卸载。

use std::ffi::OsStr;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use crate::msix::parse_version;

#[derive(Debug, thiserror::Error)]
pub enum MacAppError {
    #[error("无法打开安装包，文件可能不完整，请重试（{0}）")]
    Mount(String),
    #[error("安装包的签名或公证未通过校验，已停止安装（{0}）。文件可能被篡改，请重试或联系客服")]
    BadSignature(String),
    #[error("安装包内容与预期不符，已停止安装：{0}")]
    WrongPackage(String),
    #[error("{0} 正在运行，请先退出它再重试")]
    Running(String),
    #[error("{0} 是另一个开发者的应用，为避免覆盖，已停止安装")]
    Conflict(String),
    #[error(
        "没有权限修改 {0}。请打开“系统设置 → 隐私与安全性 → App 管理”，允许当前程序（终端或 AIDock）后重试"
    )]
    Permission(String),
    #[error("运行系统命令 {cmd} 失败：{detail}")]
    Command { cmd: String, detail: String },
    #[error("{0}")]
    Io(#[from] io::Error),
}

/// 一个已安装（或安装包里）的应用。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppInfo {
    pub path: PathBuf,
    pub bundle_id: String,
    pub version: String,
    pub min_os: Option<String>,
}

/// 读取 `<应用>/Contents/Info.plist`（XML 与二进制格式都支持）。
pub fn read_app(path: &Path) -> Option<AppInfo> {
    let v = plist::Value::from_file(path.join("Contents/Info.plist")).ok()?;
    let d = v.as_dictionary()?;
    let s = |k: &str| d.get(k).and_then(|v| v.as_string()).map(str::to_string);
    Some(AppInfo {
        path: path.to_path_buf(),
        bundle_id: s("CFBundleIdentifier")?,
        version: s("CFBundleShortVersionString").or_else(|| s("CFBundleVersion"))?,
        min_os: s("LSMinimumSystemVersion"),
    })
}

/// 应用可能所在的目录：`/Applications` 和 `~/Applications`。
pub fn app_dirs() -> Vec<PathBuf> {
    let mut dirs = vec![PathBuf::from("/Applications")];
    dirs.extend(std::env::home_dir().map(|h| h.join("Applications")));
    dirs
}

/// 按 bundle id 查找应用；有多个时返回版本最高的。
pub fn find_app(dirs: &[PathBuf], bundle_id: &str) -> Option<AppInfo> {
    dirs.iter()
        .filter_map(|d| std::fs::read_dir(d).ok())
        .flatten()
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension() == Some(OsStr::new("app")) && !is_hidden(p))
        .filter_map(|p| read_app(&p))
        .filter(|a| a.bundle_id == bundle_id)
        .max_by_key(|a| parse_version(&a.version))
}

/// 以 `.` 开头的是安装过程中的临时目录。
fn is_hidden(p: &Path) -> bool {
    p.file_name()
        .is_some_and(|n| n.to_string_lossy().starts_with('.'))
}

async fn run(cmd: &str, args: &[&OsStr], timeout: Duration) -> Result<String, MacAppError> {
    let fail = |detail: String| MacAppError::Command {
        cmd: cmd.rsplit('/').next().unwrap_or(cmd).into(),
        detail,
    };
    let out = tokio::process::Command::new(cmd)
        .args(args)
        .stdin(Stdio::null())
        .kill_on_drop(true)
        .output();
    let out = tokio::time::timeout(timeout, out)
        .await
        .map_err(|_| fail("运行超时".into()))?
        .map_err(|e| fail(e.to_string()))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    } else {
        Err(fail(
            String::from_utf8_lossy(&out.stderr).trim().to_string(),
        ))
    }
}

/// 已挂载的 dmg，离开作用域时自动卸载。
pub struct Mounted {
    point: PathBuf,
}

impl Mounted {
    pub async fn attach(dmg: &Path, point: &Path) -> Result<Mounted, MacAppError> {
        detach(point); // 清理上次异常退出留下的挂载
        std::fs::create_dir_all(point)?;
        let mounted = Mounted {
            point: point.to_path_buf(),
        };
        let args: Vec<&OsStr> = ["attach", "-nobrowse", "-readonly", "-noautoopen", "-quiet"]
            .iter()
            .map(OsStr::new)
            .chain([
                OsStr::new("-mountpoint"),
                point.as_os_str(),
                dmg.as_os_str(),
            ])
            .collect();
        run("/usr/bin/hdiutil", &args, Duration::from_secs(10 * 60))
            .await
            .map_err(|e| MacAppError::Mount(e.to_string()))?;
        Ok(mounted)
    }

    pub fn app(&self, name: &str) -> PathBuf {
        self.point.join(name)
    }
}

impl Drop for Mounted {
    fn drop(&mut self) {
        detach(&self.point);
    }
}

fn detach(point: &Path) {
    if !point.exists() {
        return;
    }
    for force in [false, true] {
        let mut c = std::process::Command::new("/usr/bin/hdiutil");
        c.args(["detach", "-quiet"]);
        if force {
            c.arg("-force");
        }
        c.arg(point)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        if c.status().is_ok_and(|s| s.success()) {
            break;
        }
    }
    // 只删空目录：万一没卸载成功，也绝不会动到里面的内容
    let _ = std::fs::remove_dir(point);
}

/// 要求：Apple 颁发的 Developer ID 证书，且属于指定团队。
/// 由 codesign 对照证书链判断，比解析 `TeamIdentifier` 文本可靠。
fn requirement(team_id: &str) -> String {
    format!(
        "anchor apple generic and certificate 1[field.1.2.840.113635.100.6.2.6] exists \
         and certificate leaf[field.1.2.840.113635.100.6.1.13] exists \
         and certificate leaf[subject.OU] = \"{team_id}\""
    )
}

async fn signed_by(app: &Path, team_id: &str) -> Result<(), MacAppError> {
    let req = format!("-R={}", requirement(team_id));
    let args = ["--verify", "--deep", "--strict", &req].map(OsStr::new);
    let args: Vec<&OsStr> = args.into_iter().chain([app.as_os_str()]).collect();
    run("/usr/bin/codesign", &args, Duration::from_secs(10 * 60))
        .await
        .map(drop)
}

/// 校验签名完整性、开发者团队，以及 Apple 公证。
pub async fn verify_signature(app: &Path, team_id: &str) -> Result<(), MacAppError> {
    let bad = |e: MacAppError| MacAppError::BadSignature(e.to_string());
    signed_by(app, team_id).await.map_err(bad)?;
    let args: Vec<&OsStr> = ["--assess", "--type", "execute"]
        .iter()
        .map(OsStr::new)
        .chain([app.as_os_str()])
        .collect();
    run("/usr/sbin/spctl", &args, Duration::from_secs(5 * 60))
        .await
        .map(drop)
        .map_err(bad)
}

/// 应用是否正在运行。
pub async fn ensure_not_running(app: &Path) -> Result<(), MacAppError> {
    let args = ["-axo", "comm="].map(OsStr::new);
    let list = run("/bin/ps", &args, Duration::from_secs(20)).await?;
    if is_running(&list, app) {
        return Err(MacAppError::Running(app_label(app)));
    }
    Ok(())
}

fn is_running(ps: &str, app: &Path) -> bool {
    let prefix = format!("{}/Contents/", app.display());
    ps.lines().any(|l| l.trim_start().starts_with(&prefix))
}

fn app_label(app: &Path) -> String {
    app.file_stem()
        .unwrap_or(app.as_os_str())
        .to_string_lossy()
        .into_owned()
}

/// 选择安装位置：已装过就装回原处；否则优先 `/Applications`，没有写权限时用 `~/Applications`。
pub fn target_path(dirs: &[PathBuf], app_name: &str) -> io::Result<PathBuf> {
    if let Some(p) = dirs.iter().map(|d| d.join(app_name)).find(|p| p.exists()) {
        return Ok(p);
    }
    let mut last = io::Error::new(io::ErrorKind::NotFound, "找不到“应用程序”目录");
    for (i, d) in dirs.iter().enumerate() {
        if i > 0 {
            std::fs::create_dir_all(d)?;
        }
        let probe = d.join(format!(".aidock-probe-{}", std::process::id()));
        match std::fs::create_dir(&probe) {
            Ok(()) => {
                let _ = std::fs::remove_dir(&probe);
                return Ok(d.join(app_name));
            }
            Err(e) => last = e,
        }
    }
    Err(last)
}

/// 目标位置已有别的应用时，只允许替换同一应用，或同一开发者的应用（例如旧版 ChatGPT）。
pub async fn check_replaceable(
    target: &Path,
    bundle_id: &str,
    team_id: &str,
) -> Result<(), MacAppError> {
    if !target.exists() || read_app(target).is_some_and(|a| a.bundle_id == bundle_id) {
        return Ok(());
    }
    signed_by(target, team_id)
        .await
        .map_err(|_| MacAppError::Conflict(target.display().to_string()))
}

fn sibling(target: &Path, suffix: &str) -> PathBuf {
    let name = target.file_name().unwrap_or_default().to_string_lossy();
    target.with_file_name(format!(".{name}.aidock-{suffix}"))
}

fn permission(target: &Path) -> impl Fn(io::Error) -> MacAppError {
    let shown = target.display().to_string();
    move |e| match e.kind() {
        io::ErrorKind::PermissionDenied => MacAppError::Permission(shown.clone()),
        _ => e.into(),
    }
}

/// 把已校验的应用拷贝到 `target`：先拷到旁边的临时目录，再整体替换，中途失败会还原旧版。
pub async fn install(source: &Path, target: &Path) -> Result<(), MacAppError> {
    let staging = sibling(target, "installing");
    remove_dir(&staging).map_err(permission(target))?;
    let args = [source.as_os_str(), staging.as_os_str()];
    if let Err(e) = run("/usr/bin/ditto", &args, Duration::from_secs(30 * 60)).await {
        let _ = remove_dir(&staging);
        return Err(e);
    }
    swap(&staging, target).map_err(permission(target))
}

fn swap(staging: &Path, target: &Path) -> io::Result<()> {
    let old = sibling(target, "old");
    if target.exists() {
        remove_dir(&old)?;
        if let Err(e) = std::fs::rename(target, &old) {
            let _ = remove_dir(staging);
            return Err(e);
        }
    }
    if let Err(e) = std::fs::rename(staging, target) {
        if old.exists() {
            let _ = std::fs::rename(&old, target);
        }
        let _ = remove_dir(staging);
        return Err(e);
    }
    let _ = remove_dir(&old);
    Ok(())
}

/// 删除应用本身，保留用户数据。应用已经不在时视为成功；
/// 位置上换成了别的应用时拒绝删除。
pub async fn uninstall(app: &Path, bundle_id: &str) -> Result<(), MacAppError> {
    if !app.exists() {
        return Ok(());
    }
    if read_app(app).is_none_or(|a| a.bundle_id != bundle_id) {
        return Err(MacAppError::Conflict(app.display().to_string()));
    }
    ensure_not_running(app).await?;
    remove_dir(app).map_err(permission(app))
}

fn remove_dir(p: &Path) -> io::Result<()> {
    match std::fs::remove_dir_all(p) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_app(dir: &Path, name: &str, id: &str, version: &str) -> PathBuf {
        let app = dir.join(name);
        std::fs::create_dir_all(app.join("Contents")).unwrap();
        std::fs::write(
            app.join("Contents/Info.plist"),
            format!(
                r#"<?xml version="1.0" encoding="UTF-8"?><plist version="1.0"><dict>
<key>CFBundleIdentifier</key><string>{id}</string>
<key>CFBundleShortVersionString</key><string>{version}</string>
<key>LSMinimumSystemVersion</key><string>13.0</string></dict></plist>"#
            ),
        )
        .unwrap();
        app
    }

    #[test]
    fn finds_newest_app_by_bundle_id() {
        let d = tempfile::tempdir().unwrap();
        let dirs = [d.path().join("none"), d.path().to_path_buf()];
        make_app(d.path(), "Codex.app", "com.openai.codex", "26.623.1");
        make_app(d.path(), "ChatGPT.app", "com.openai.codex", "26.1215.2");
        make_app(
            d.path(),
            ".ChatGPT.app.aidock-old",
            "com.openai.codex",
            "99.0",
        );
        make_app(d.path(), "Other.app", "com.other", "1.0");
        std::fs::create_dir(d.path().join("Broken.app")).unwrap();
        let a = find_app(&dirs, "com.openai.codex").unwrap();
        assert_eq!(a.version, "26.1215.2");
        assert_eq!(a.min_os.as_deref(), Some("13.0"));
        assert_eq!(find_app(&dirs, "com.nope"), None);
    }

    #[test]
    fn swap_replaces_and_cleans_up() {
        let d = tempfile::tempdir().unwrap();
        let target = make_app(d.path(), "A.app", "a", "1.0");
        let staging = make_app(d.path(), ".A.app.aidock-installing", "a", "2.0");
        swap(&staging, &target).unwrap();
        assert_eq!(read_app(&target).unwrap().version, "2.0");
        assert_eq!(std::fs::read_dir(d.path()).unwrap().count(), 1);
    }

    #[test]
    fn swap_restores_old_version_on_failure() {
        let d = tempfile::tempdir().unwrap();
        let target = make_app(d.path(), "A.app", "a", "1.0");
        assert!(swap(&d.path().join("missing"), &target).is_err());
        assert_eq!(read_app(&target).unwrap().version, "1.0");
    }

    #[test]
    fn target_prefers_existing_location() {
        let d = tempfile::tempdir().unwrap();
        let (a, b) = (d.path().join("a"), d.path().join("b"));
        std::fs::create_dir_all(&a).unwrap();
        let dirs = [a.clone(), b.clone()];
        assert_eq!(target_path(&dirs, "X.app").unwrap(), a.join("X.app"));
        make_app(&b, "X.app", "x", "1");
        assert_eq!(target_path(&dirs, "X.app").unwrap(), b.join("X.app"));
        // 第一个目录不可用时退到第二个
        let dirs = [d.path().join("missing"), b.clone()];
        assert_eq!(target_path(&dirs, "Y.app").unwrap(), b.join("Y.app"));
    }

    #[test]
    fn matches_running_processes_by_bundle_path() {
        let ps = "/sbin/launchd\n/Applications/ChatGPT.app/Contents/MacOS/ChatGPT\n";
        assert!(is_running(ps, Path::new("/Applications/ChatGPT.app")));
        assert!(!is_running(ps, Path::new("/Applications/Chat.app")));
    }

    #[tokio::test]
    async fn uninstall_refuses_a_different_app() {
        let d = tempfile::tempdir().unwrap();
        let app = make_app(d.path(), "A.app", "com.other", "1.0");
        assert!(matches!(
            uninstall(&app, "com.mine").await,
            Err(MacAppError::Conflict(_))
        ));
        assert!(app.exists());
        uninstall(&d.path().join("Gone.app"), "com.mine")
            .await
            .unwrap();
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn real_codesign_checks_team() {
        // 系统应用由 Apple 签名，但不是 Developer ID，也不属于这个团队
        let app = Path::new("/System/Applications/Calculator.app");
        assert!(matches!(
            verify_signature(app, "2DC432GLL2").await,
            Err(MacAppError::BadSignature(_))
        ));
        ensure_not_running(Path::new("/Applications/NoSuch.app"))
            .await
            .unwrap();
    }
}
