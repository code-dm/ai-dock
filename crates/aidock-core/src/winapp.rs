//! Windows 传统安装程序（exe、msi）：静默安装、在“已安装的应用”中查找、卸载。
//!
//! * 是否装好以注册表 Uninstall 键为准，不只看退出码：很多安装程序会提前返回，或失败也返回 0。
//! * 按普通用户权限运行；只有安装程序自己要求管理员权限时，才弹出系统的授权窗口（UAC）。
//! * 运行前由调用方校验 Authenticode 签名（[`crate::msix::verify_signature`]）。

use std::io;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use serde_json::Value;

use crate::powershell::{self, PsError};

const INSTALL_TIMEOUT: Duration = Duration::from_secs(30 * 60);
/// 安装或卸载程序退出后，等待注册表更新的时间（NSIS 的卸载程序会复制自己后提前退出）。
const SETTLE_TIMEOUT: Duration = Duration::from_secs(120);
/// 安装记录消失后，等待后台删完文件的时间（豆包先删记录，再删文件）。
const CLEANUP_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Debug, thiserror::Error)]
pub enum WinAppError {
    #[error("安装已取消")]
    Cancelled,
    #[error("没有获得管理员授权，无法继续。请重试，并在系统弹出的窗口中点“是”（{0}）")]
    Elevation(String),
    #[error("系统正在安装或更新其他软件，请等它完成后重试")]
    InstallerBusy,
    #[error("安装程序返回错误码 {0}。如果这个应用正在运行，请先退出它再重试")]
    ExitCode(i32),
    #[error("{0} 正在运行，请先退出它（包括任务栏右下角的图标）再重试")]
    Running(String),
    #[error("{0} 没有退出，可能正在等你确认，例如要不要保存文件。请切换到它处理好再重试")]
    WontQuit(String),
    #[error("安装程序超过 30 分钟没有完成，请检查屏幕上是否有等待确认的窗口")]
    Timeout,
    #[error("安装程序已运行，但系统里没有找到 {0}。请重试或联系客服")]
    NotDetected(String),
    #[error("卸载程序已运行，但 {0} 仍在系统里。请先退出它，或在“设置 → 应用”中卸载")]
    StillInstalled(String),
    #[error("{0} 没有提供卸载程序，请在“设置 → 应用”中卸载")]
    NoUninstaller(String),
    #[error("{0}")]
    PowerShell(#[from] PsError),
    #[error("无法运行安装程序：{0}")]
    Io(#[from] io::Error),
}

/// “已安装的应用”中的一项。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Entry {
    /// 注册表子键名；msi 安装的应用是产品代码 `{GUID}`。
    pub key: String,
    pub display_name: String,
    pub version: Option<String>,
    pub uninstall: Option<String>,
    pub quiet_uninstall: Option<String>,
    /// 安装目录；很多安装程序不填，用 [`Entry::dir`] 获取。
    pub location: Option<String>,
    pub msi: bool,
}

impl Entry {
    /// 应用所在目录：优先用登记的安装目录，否则取卸载程序所在的目录。
    pub fn dir(&self) -> Option<PathBuf> {
        if let Some(l) = &self.location {
            return Some(PathBuf::from(l.trim_matches('"')));
        }
        if self.msi {
            return None;
        }
        let (exe, _) = split_command(self.uninstall.as_deref()?)?;
        exe.parent().map(Path::to_path_buf)
    }
}

/// 名称相同，或只多出版本号、括号说明：`Kimi` 匹配 `Kimi 3.2.35` 和 `Kimi (User)`，
/// 但不匹配 `Kimi Code`。不区分大小写。
pub fn matches_name(display: &str, want: &str) -> bool {
    let display = display.trim();
    let Some((head, tail)) = display.split_at_checked(want.len()) else {
        return false;
    };
    if !head.eq_ignore_ascii_case(want) {
        return false;
    }
    let rest = tail.trim_start_matches(' ');
    let spaced = rest.len() < tail.len();
    rest.is_empty()
        || (spaced
            && (rest.starts_with('(')
                || rest
                    .trim_start_matches(['v', 'V'])
                    .starts_with(|c: char| c.is_ascii_digit())))
}

/// 在当前用户和所有用户的安装记录中查找。
#[cfg(windows)]
pub fn find(want: &str) -> Option<Entry> {
    use winreg::RegKey;
    use winreg::enums::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE};
    const UNINSTALL: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall";
    const UNINSTALL_32: &str = r"Software\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall";
    [
        (HKEY_CURRENT_USER, UNINSTALL),
        (HKEY_LOCAL_MACHINE, UNINSTALL),
        (HKEY_LOCAL_MACHINE, UNINSTALL_32),
    ]
    .into_iter()
    .filter_map(|(hive, path)| RegKey::predef(hive).open_subkey(path).ok())
    .find_map(|root| {
        root.enum_keys().flatten().find_map(|key| {
            let k = root.open_subkey(&key).ok()?;
            let s = |name: &str| {
                k.get_value::<String, _>(name)
                    .ok()
                    .map(|v| v.trim().to_string())
                    .filter(|v| !v.is_empty())
            };
            let n = |name: &str| k.get_value::<u32, _>(name).unwrap_or(0);
            let display_name = s("DisplayName")?;
            let same = matches_name(&display_name, want) || key.eq_ignore_ascii_case(want);
            (same && n("SystemComponent") != 1).then(|| Entry {
                key,
                display_name,
                version: s("DisplayVersion"),
                uninstall: s("UninstallString"),
                quiet_uninstall: s("QuietUninstallString"),
                location: s("InstallLocation"),
                msi: n("WindowsInstaller") == 1,
            })
        })
    })
}

#[cfg(not(windows))]
pub fn find(_want: &str) -> Option<Entry> {
    None
}

/// 运行 exe 安装程序。返回是否需要重启电脑。
pub async fn install_exe(file: &Path, silent_args: &[String]) -> Result<bool, WinAppError> {
    let args: Vec<String> = silent_args.iter().map(|a| quote_arg(a)).collect();
    check_exit(run(file, &args.join(" ")).await?)
}

/// 安装 msi。返回是否需要重启电脑。
pub async fn install_msi(file: &Path) -> Result<bool, WinAppError> {
    let file = quote_arg(&file.to_string_lossy());
    check_exit(msiexec(&format!("/i {file}")).await?)
}

/// 用 `/passive`（只显示进度条）而不是 `/qn`：后者在需要管理员权限时不会弹出授权窗口，直接失败。
async fn msiexec(action: &str) -> Result<i32, WinAppError> {
    let root = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
    let exe = PathBuf::from(root).join(r"System32\msiexec.exe");
    run(&exe, &format!("{action} /passive /norestart")).await
}

/// 等待应用出现在安装记录中。
pub async fn wait_installed(name: &str) -> Result<Entry, WinAppError> {
    let mut found = None;
    settle(SETTLE_TIMEOUT, || {
        found = find(name);
        found.is_some()
    })
    .await;
    found.ok_or_else(|| WinAppError::NotDetected(name.into()))
}

/// 找出安装目录里正在运行的程序。只看当前登录会话里的：应用自带的系统服务（例如 ChatGPT 的
/// `CodexSandboxService`）开机就在运行，不代表用户开着这个应用，卸载时由系统停止它。
const FIND: &str = "$d = $env:AIDOCK_DIR + '\\'; $s = (Get-Process -Id $PID).SessionId; \
    function Find-App { Get-Process | Where-Object { $_.SessionId -eq $s -and $_.Path -and \
    $_.Path.StartsWith($d, [StringComparison]::OrdinalIgnoreCase) } }; ";

/// 先像点右上角的叉那样关闭窗口。一个程序可能有几个窗口，关掉一个后下一个才会成为主窗口，
/// 所以要反复查找，每个窗口只请求一次。窗口还开着，多半是在询问用户（例如要不要保存），不强行结束；
/// 窗口没了但程序还在，是收进了任务栏右下角，或者是后台程序，直接结束。
/// 用户确认过强行退出时（`AIDOCK_FORCE`），不管窗口。
const QUIT: &str = "$open = -not $env:AIDOCK_FORCE; $asked = @{}; \
    function Close-Windows { $n = 0; \
        foreach ($p in @(Find-App | Where-Object { $_.MainWindowHandle -ne 0 })) { $n++; \
            $h = [string]$p.MainWindowHandle; \
            if (-not $asked[$h]) { $asked[$h] = $true; [void]$p.CloseMainWindow() } }; \
        $n }; \
    [void](Close-Windows); \
    for ($i = 0; $open -and $i -lt 10; $i++) { Start-Sleep 1; $open = (Close-Windows) -gt 0 }; \
    if (-not $open) { Start-Sleep 2; \
        for ($i = 0; @(Find-App).Count -and $i -lt 10; $i++) { \
            Find-App | Stop-Process -Force -ErrorAction SilentlyContinue; Start-Sleep 1 } }; \
    @{ open = $open; count = @(Find-App).Count }";

async fn on_processes(
    dir: Option<PathBuf>,
    script: &str,
    force: bool,
) -> Result<Value, WinAppError> {
    let Some(dir) = dir.filter(|d| d.parent().is_some()) else {
        return Ok(Value::Null);
    };
    let dir = dir.to_string_lossy();
    let vars = [
        ("AIDOCK_DIR", dir.trim_end_matches('\\')),
        ("AIDOCK_FORCE", if force { "1" } else { "" }),
    ];
    let script = format!("{FIND}{script}");
    Ok(powershell::run(&script, &vars, Duration::from_secs(90)).await?)
}

/// 应用正在运行时返回错误：覆盖或卸载运行中的应用会卡住，或只完成一半。
pub async fn ensure_not_running(entry: &Entry) -> Result<(), WinAppError> {
    ensure_idle(entry.dir(), &entry.display_name).await
}

/// 同 [`ensure_not_running`]，直接给出安装目录和名称。
pub async fn ensure_idle(dir: Option<PathBuf>, name: &str) -> Result<(), WinAppError> {
    let v = on_processes(dir, "@{ count = @(Find-App).Count }", false).await?;
    if v["count"].as_u64().unwrap_or(0) > 0 {
        return Err(WinAppError::Running(name.into()));
    }
    Ok(())
}

/// 退出正在运行的应用。它的窗口关不掉时返回 [`WinAppError::WontQuit`]，用户确认后再用 `force`。
pub async fn quit(name: &str, force: bool) -> Result<(), WinAppError> {
    let Some(entry) = find(name) else {
        return Ok(());
    };
    quit_dir(entry.dir(), &entry.display_name, force).await
}

/// 同 [`quit`]，直接给出安装目录和名称。
pub async fn quit_dir(dir: Option<PathBuf>, name: &str, force: bool) -> Result<(), WinAppError> {
    if ensure_idle(dir.clone(), name).await.is_ok() {
        return Ok(());
    }
    let v = on_processes(dir, QUIT, force).await?;
    if v["open"].as_bool() == Some(true) {
        return Err(WinAppError::WontQuit(name.into()));
    }
    match v["count"].as_u64() {
        Some(1..) => Err(WinAppError::Running(name.into())),
        _ => Ok(()),
    }
}

/// 运行应用自带的卸载程序。应用已经不在时视为成功。
///
/// `silent_args` 只在应用没有登记静默卸载命令时使用。
pub async fn uninstall(name: &str, silent_args: &[String]) -> Result<(), WinAppError> {
    let Some(entry) = find(name) else {
        return Ok(());
    };
    ensure_not_running(&entry).await?;
    let code = if entry.msi && is_product_code(&entry.key) {
        msiexec(&format!("/x {}", entry.key)).await?
    } else {
        let (exe, args) = uninstall_command(&entry, silent_args)
            .ok_or_else(|| WinAppError::NoUninstaller(entry.display_name.clone()))?;
        run(&exe, &args).await?
    };
    check_exit(code)?;
    if !settle(SETTLE_TIMEOUT, || find(name).is_none()).await {
        return Err(WinAppError::StillInstalled(entry.display_name));
    }
    // 文件没删完就重装会冲突。等不到也不算失败：有的卸载程序会留下自己
    if let Some((exe, _)) = uninstall_command(&entry, &[]).filter(|_| !entry.msi) {
        settle(CLEANUP_TIMEOUT, || !exe.exists()).await;
    }
    Ok(())
}

fn uninstall_command(entry: &Entry, silent_args: &[String]) -> Option<(PathBuf, String)> {
    if let Some(quiet) = &entry.quiet_uninstall {
        return split_command(quiet);
    }
    let (exe, mut args) = split_command(entry.uninstall.as_deref()?)?;
    for a in silent_args {
        if !args.is_empty() {
            args.push(' ');
        }
        args.push_str(&quote_arg(a));
    }
    Some((exe, args))
}

async fn settle(timeout: Duration, mut done: impl FnMut() -> bool) -> bool {
    let start = std::time::Instant::now();
    loop {
        if done() {
            return true;
        }
        if start.elapsed() > timeout {
            return false;
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
}

fn check_exit(code: i32) -> Result<bool, WinAppError> {
    match code {
        0 => Ok(false),
        // ERROR_SUCCESS_REBOOT_REQUIRED / ERROR_SUCCESS_REBOOT_INITIATED
        3010 | 1641 => Ok(true),
        // ERROR_INSTALL_USEREXIT / ERROR_CANCELLED
        1602 | 1223 => Err(WinAppError::Cancelled),
        1618 => Err(WinAppError::InstallerBusy),
        c => Err(WinAppError::ExitCode(c)),
    }
}

/// 运行程序并返回退出码；程序要求管理员权限时改为弹出 UAC 授权。
///
/// 输出不接管道：安装程序启动的应用会继承管道，导致一直等到应用退出。
async fn run(exe: &Path, args: &str) -> Result<i32, WinAppError> {
    const ERROR_ELEVATION_REQUIRED: i32 = 740;
    let mut cmd = tokio::process::Command::new(exe);
    #[cfg(windows)]
    cmd.raw_arg(args);
    #[cfg(not(windows))]
    cmd.args(args.split_whitespace());
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let mut child = match cmd.spawn() {
        Err(e) if e.raw_os_error() == Some(ERROR_ELEVATION_REQUIRED) => {
            return run_elevated(exe, args).await;
        }
        r => r?,
    };
    let status = tokio::time::timeout(INSTALL_TIMEOUT, child.wait())
        .await
        .map_err(|_| WinAppError::Timeout)??;
    Ok(status.code().unwrap_or(-1))
}

async fn run_elevated(exe: &Path, args: &str) -> Result<i32, WinAppError> {
    // 不用 -Wait：它还会等安装程序启动的应用退出。先取 Handle，否则拿不到 ExitCode
    let r = powershell::run(
        "$a = @{ FilePath=$env:AIDOCK_FILE; Verb='RunAs'; PassThru=$true }; \
         if ($env:AIDOCK_ARGS) { $a.ArgumentList = $env:AIDOCK_ARGS }; \
         $p = Start-Process @a; $null = $p.Handle; $p.WaitForExit(); \
         @{ code = [int]$p.ExitCode }",
        &[
            ("AIDOCK_FILE", &exe.to_string_lossy()),
            ("AIDOCK_ARGS", args),
        ],
        INSTALL_TIMEOUT,
    )
    .await;
    match r {
        Ok(v) => Ok(v["code"].as_i64().unwrap_or(-1) as i32),
        Err(PsError::Script { message, .. }) => Err(WinAppError::Elevation(message)),
        Err(PsError::Timeout) => Err(WinAppError::Timeout),
        Err(e) => Err(e.into()),
    }
}

/// 参数里有空格时加引号。清单校验已禁止参数中出现引号。
fn quote_arg(a: &str) -> String {
    if a.contains(' ') {
        format!("\"{a}\"")
    } else {
        a.to_string()
    }
}

/// 把注册表里的卸载命令拆成程序路径和参数。路径可能没有加引号却含有空格。
fn split_command(s: &str) -> Option<(PathBuf, String)> {
    let s = s.trim();
    let (exe, args) = if let Some(rest) = s.strip_prefix('"') {
        rest.split_once('"')?
    } else {
        let lower = s.to_ascii_lowercase();
        let end = lower
            .match_indices(".exe")
            .map(|(i, m)| i + m.len())
            .find(|&i| i == s.len() || s[i..].starts_with(' '))?;
        s.split_at(end)
    };
    (!exe.is_empty()).then(|| (PathBuf::from(exe), args.trim().to_string()))
}

fn is_product_code(key: &str) -> bool {
    key.len() == 38
        && key.starts_with('{')
        && key.ends_with('}')
        && key[1..37]
            .bytes()
            .all(|b| b.is_ascii_hexdigit() || b == b'-')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_match_only_the_same_app() {
        for d in [
            "Kimi",
            "Kimi 3.2.35",
            "Kimi v3",
            "Kimi (User)",
            " Kimi 3.2 (x64) ",
        ] {
            assert!(matches_name(d, "Kimi"), "{d}");
        }
        for d in ["Kimi Code", "Kimi Code 1.0", "Kimi2", "KimiCode", "kim", ""] {
            assert!(!matches_name(d, "Kimi"), "{d}");
        }
        assert!(!matches_name("Trae CN (User)", "Trae"));
        assert!(matches_name("TRAE CN (User)", "Trae CN"));
        assert!(!matches_name("豆包助手", "豆包"));
        assert!(!matches_name("张", "Kimi"));
    }

    #[test]
    fn splits_uninstall_commands() {
        let t = |s: &str| split_command(s).map(|(p, a)| (p.to_string_lossy().into_owned(), a));
        let ok = |p: &str, a: &str| Some((p.to_string(), a.to_string()));
        assert_eq!(
            t(r#""C:\Users\张三\App\Uninstall Kimi.exe" /currentuser /S"#),
            ok(r"C:\Users\张三\App\Uninstall Kimi.exe", "/currentuser /S")
        );
        assert_eq!(
            t(r"C:\Program Files\My.exe.d\unins000.EXE /SILENT"),
            ok(r"C:\Program Files\My.exe.d\unins000.EXE", "/SILENT")
        );
        assert_eq!(t(r"C:\a\u.exe"), ok(r"C:\a\u.exe", ""));
        assert_eq!(t("rundll32 foo"), None);
        assert_eq!(t("\"\" /S"), None);
        assert_eq!(t(""), None);
    }

    #[test]
    fn prefers_the_registered_quiet_command() {
        let mut e = Entry {
            uninstall: Some(r#""C:\D\uninstall.exe" /x"#.into()),
            ..Entry::default()
        };
        let extra = ["--command=quiet_uninstall".to_string()];
        let args = |e: &Entry| uninstall_command(e, &extra).unwrap().1;
        assert_eq!(args(&e), "/x --command=quiet_uninstall");
        e.quiet_uninstall = Some(r#""C:\D\uninstall.exe" /S"#.into());
        assert_eq!(args(&e), "/S");
        assert!(uninstall_command(&Entry::default(), &extra).is_none());
    }

    #[test]
    fn app_directory() {
        let e = |uninstall: &str, location: Option<&str>, msi| Entry {
            uninstall: Some(uninstall.into()),
            location: location.map(Into::into),
            msi,
            ..Entry::default()
        };
        let dir = |e: Entry| e.dir().map(|d| d.to_string_lossy().into_owned());
        assert_eq!(dir(e("x", Some(r"C:\A\"), false)).unwrap(), r"C:\A\");
        assert_eq!(dir(e("MsiExec.exe /X{0}", None, true)), None);
        #[cfg(windows)]
        assert_eq!(
            dir(e(r#""C:\P\Kimi\Uninstall Kimi.exe" /S"#, None, false)).unwrap(),
            r"C:\P\Kimi"
        );
    }

    #[test]
    fn exit_codes_and_product_codes() {
        assert!(!check_exit(0).unwrap());
        assert!(check_exit(3010).unwrap());
        assert!(matches!(check_exit(1602), Err(WinAppError::Cancelled)));
        assert!(matches!(check_exit(5), Err(WinAppError::ExitCode(5))));
        assert!(is_product_code("{26A24AE4-039D-4CA4-87B4-2F64180201F0}"));
        assert!(!is_product_code(
            "{26A24AE4-039D-4CA4-87B4-2F64180201F0} /x"
        ));
        assert!(!is_product_code("Kimi"));
        assert_eq!(quote_arg("/D=C:\\a b"), "\"/D=C:\\a b\"");
    }
}
