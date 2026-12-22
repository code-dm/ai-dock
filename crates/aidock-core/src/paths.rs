//! AIDock 的用户目录约定与 PATH 管理。
//!
//! * `~/.aidock/bin`：放 `aidock` 命令以及 AIDock 安装的命令行工具（claude、codex…），加入用户 PATH。
//! * macOS：在 `~/.zprofile` 和 `~/.bash_profile` 中写入带标记的一段配置。
//! * Windows：修改 `HKCU\Environment` 的 `Path`，并广播 `WM_SETTINGCHANGE`。
//!
//! `scripts/install.sh` 与 `scripts/install.ps1` 遵循同样的约定（同样的标记和目录），
//! 修改这里时要同步修改脚本。

use std::io;
use std::path::{Path, PathBuf};

/// Windows 用户 PATH 中的条目。用环境变量而不是绝对路径：中文用户名的路径
/// 在 `cmd` 按 GBK 读取时会乱码，变量形式只含 ASCII。
pub const WINDOWS_PATH_ENTRY: &str = r"%USERPROFILE%\.aidock\bin";

/// 写入 shell 配置文件的起止标记。
pub const PROFILE_BEGIN: &str = "# >>> aidock >>>";
pub const PROFILE_END: &str = "# <<< aidock <<<";

/// `~/.aidock`
pub fn aidock_home() -> io::Result<PathBuf> {
    std::env::home_dir()
        .map(|h| h.join(".aidock"))
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "找不到用户主目录"))
}

/// `~/.aidock/bin`
pub fn bin_dir() -> io::Result<PathBuf> {
    Ok(aidock_home()?.join("bin"))
}

/// 写入 shell 配置文件的片段。用 `$HOME` 而不是绝对路径，换用户名或迁移主目录也能用。
pub fn profile_snippet() -> String {
    format!("{PROFILE_BEGIN}\nexport PATH=\"$HOME/.aidock/bin:$PATH\"\n{PROFILE_END}\n")
}

/// 在配置文件内容中加入片段；已存在时返回 `None`。
pub fn profile_with_snippet(content: &str) -> Option<String> {
    if content.contains(PROFILE_BEGIN) {
        return None;
    }
    let mut out = content.to_string();
    if !out.is_empty() && !out.ends_with('\n') {
        out.push('\n');
    }
    if !out.is_empty() {
        out.push('\n');
    }
    out.push_str(&profile_snippet());
    Some(out)
}

/// 从配置文件内容中移除片段（含起止标记之间的全部内容）；不存在时返回 `None`。
pub fn profile_without_snippet(content: &str) -> Option<String> {
    let start = content.find(PROFILE_BEGIN)?;
    let end_marker = content[start..].find(PROFILE_END)? + start;
    let mut end = end_marker + PROFILE_END.len();
    if content[end..].starts_with('\n') {
        end += 1;
    }
    // 同时去掉 add 时插入的空行
    let mut begin = start;
    if content[..begin].ends_with("\n\n") {
        begin -= 1;
    }
    Some(format!("{}{}", &content[..begin], &content[end..]))
}

/// Windows `Path` 中加入目录（大小写不敏感、忽略末尾 `\`）；已存在时返回 `None`。
pub fn windows_path_with(current: &str, dir: &str) -> Option<String> {
    if windows_path_entries(current).any(|e| same_windows_dir(e, dir)) {
        return None;
    }
    let trimmed = current.trim_end_matches(';');
    Some(if trimmed.is_empty() {
        dir.to_string()
    } else {
        format!("{trimmed};{dir}")
    })
}

/// Windows 用户 PATH 中加入 [`WINDOWS_PATH_ENTRY`]。`expanded_dir` 是它展开后的绝对路径，
/// 已经以任一形式存在时返回 `None`。
pub fn windows_path_with_aidock(current: &str, expanded_dir: &str) -> Option<String> {
    if windows_path_entries(current).any(|e| same_windows_dir(e, expanded_dir)) {
        return None;
    }
    windows_path_with(current, WINDOWS_PATH_ENTRY)
}

/// `aidock.cmd` 转发脚本的内容。`target` 位于 `local_app_data` 下时改写为
/// `%LOCALAPPDATA%\...`，保证文件只含 ASCII（cmd 按系统代码页读取 .cmd 文件）。
pub fn windows_cmd_shim(target: &str, local_app_data: Option<&str>) -> String {
    let target = match local_app_data {
        Some(base) if !base.is_empty() => {
            let base = base.trim_end_matches('\\');
            match target.get(..base.len()) {
                Some(prefix)
                    if prefix.eq_ignore_ascii_case(base)
                        && target[base.len()..].starts_with('\\') =>
                {
                    format!("%LOCALAPPDATA%{}", &target[base.len()..])
                }
                _ => target.to_string(),
            }
        }
        _ => target.to_string(),
    };
    format!("@\"{target}\" %*\r\n")
}

/// Windows `Path` 中移除目录；不存在时返回 `None`。
pub fn windows_path_without(current: &str, dir: &str) -> Option<String> {
    let kept: Vec<&str> = windows_path_entries(current)
        .filter(|e| !same_windows_dir(e, dir))
        .collect();
    if kept.len() == windows_path_entries(current).count() {
        return None;
    }
    Some(kept.join(";"))
}

fn windows_path_entries(path: &str) -> impl Iterator<Item = &str> {
    path.split(';').filter(|e| !e.trim().is_empty())
}

fn same_windows_dir(a: &str, b: &str) -> bool {
    let norm = |s: &str| s.trim().trim_end_matches(['\\', '/']).to_lowercase();
    norm(a) == norm(b)
}

/// 命令行工具在 `~/.aidock/bin` 中的入口文件名。
pub fn cli_entry_name() -> &'static str {
    if cfg!(windows) {
        "aidock.cmd"
    } else {
        "aidock"
    }
}

/// 应用内置的命令行程序（Tauri externalBin，与主程序在同一目录）。
///
/// 文件名是 `aidock-cli` 而不是 `aidock`：macOS 和 Windows 的文件名默认不区分大小写，
/// `aidock` 会和主程序 `AIDock` 互相覆盖。用户使用的命令仍然是 `aidock`。
pub fn bundled_cli() -> io::Result<PathBuf> {
    let exe = std::env::current_exe()?;
    let dir = exe
        .parent()
        .ok_or_else(|| io::Error::other("无法确定程序所在目录"))?;
    Ok(dir.join(if cfg!(windows) {
        "aidock-cli.exe"
    } else {
        "aidock-cli"
    }))
}

/// 命令行工具是否已安装到 `~/.aidock/bin`。
pub fn cli_installed() -> bool {
    bin_dir()
        .map(|d| d.join(cli_entry_name()).exists())
        .unwrap_or(false)
}

/// 把应用内置的 `aidock` 命令安装到 `~/.aidock/bin`，并把该目录加入用户 PATH。
///
/// * macOS：创建指向应用内二进制的软链接，应用更新后自动指向新版本。
/// * Windows：写一个 `aidock.cmd` 转发脚本，同样不随更新失效。
pub fn install_cli(bundled: &Path) -> io::Result<PathBuf> {
    if !bundled.exists() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!("应用中没有找到 aidock 命令：{}", bundled.display()),
        ));
    }
    let bin = bin_dir()?;
    std::fs::create_dir_all(&bin)?;
    let entry = bin.join(cli_entry_name());
    write_entry(&entry, bundled)?;
    ensure_on_path(&bin)?;
    Ok(entry)
}

#[cfg(unix)]
fn write_entry(entry: &Path, target: &Path) -> io::Result<()> {
    if entry.symlink_metadata().is_ok() {
        std::fs::remove_file(entry)?;
    }
    std::os::unix::fs::symlink(target, entry)
}

#[cfg(windows)]
fn write_entry(entry: &Path, target: &Path) -> io::Result<()> {
    let local = std::env::var("LOCALAPPDATA").ok();
    std::fs::write(
        entry,
        windows_cmd_shim(&target.display().to_string(), local.as_deref()),
    )
}

/// 新打开的终端能否找到 `~/.aidock/bin` 里的命令。
#[cfg(unix)]
pub fn is_on_path() -> bool {
    std::env::home_dir()
        .and_then(|h| std::fs::read_to_string(h.join(".zprofile")).ok())
        .is_some_and(|c| c.contains(PROFILE_BEGIN))
}

/// 新打开的终端能否找到 `~/.aidock/bin` 里的命令。
#[cfg(windows)]
pub fn is_on_path() -> bool {
    bin_dir().is_ok_and(|d| {
        win::user_path()
            .is_ok_and(|p| windows_path_with_aidock(&p, &d.display().to_string()).is_none())
    })
}

/// 把目录加入用户 PATH。返回是否做了修改。
#[cfg(unix)]
pub fn ensure_on_path(_dir: &Path) -> io::Result<bool> {
    // 片段里用的是 $HOME/.aidock/bin，与 bin_dir() 一致。
    let home = std::env::home_dir()
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "找不到用户主目录"))?;
    let mut changed = false;
    for name in [".zprofile", ".bash_profile"] {
        let path = home.join(name);
        let content = match std::fs::read_to_string(&path) {
            Ok(c) => c,
            Err(e) if e.kind() == io::ErrorKind::NotFound => String::new(),
            Err(e) => return Err(e),
        };
        if let Some(updated) = profile_with_snippet(&content) {
            std::fs::write(&path, updated)?;
            changed = true;
        }
    }
    Ok(changed)
}

/// 把目录加入用户 PATH。返回是否做了修改。
#[cfg(windows)]
pub fn ensure_on_path(dir: &Path) -> io::Result<bool> {
    win::add_user_path(&dir.display().to_string())
}

#[cfg(windows)]
mod win {
    use std::io;

    use winreg::RegKey;
    use winreg::enums::{HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, RegType};

    pub fn user_path() -> io::Result<String> {
        let env =
            RegKey::predef(HKEY_CURRENT_USER).open_subkey_with_flags("Environment", KEY_READ)?;
        Ok(raw_to_string(&env.get_raw_value("Path")?.bytes))
    }

    pub fn add_user_path(dir: &str) -> io::Result<bool> {
        let env = RegKey::predef(HKEY_CURRENT_USER)
            .open_subkey_with_flags("Environment", KEY_READ | KEY_WRITE)?;
        // 读原始值，避免把 %USERPROFILE% 之类的变量展开后写回去
        let current = match env.get_raw_value("Path") {
            Ok(v) => raw_to_string(&v.bytes),
            Err(e) if e.kind() == io::ErrorKind::NotFound => String::new(),
            Err(e) => return Err(e),
        };
        let Some(updated) = super::windows_path_with_aidock(&current, dir) else {
            return Ok(false);
        };
        // 条目里含 %USERPROFILE%，必须是 REG_EXPAND_SZ 才会被展开
        env.set_raw_value(
            "Path",
            &winreg::RegValue {
                bytes: string_to_raw(&updated).into(),
                vtype: RegType::REG_EXPAND_SZ,
            },
        )?;
        broadcast_env_change();
        Ok(true)
    }

    fn raw_to_string(bytes: &[u8]) -> String {
        let wide: Vec<u16> = bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|&c| u16::from_le_bytes(c))
            .take_while(|&c| c != 0)
            .collect();
        String::from_utf16_lossy(&wide)
    }

    fn string_to_raw(s: &str) -> Vec<u8> {
        s.encode_utf16()
            .chain(std::iter::once(0))
            .flat_map(u16::to_le_bytes)
            .collect()
    }

    /// 通知资源管理器等程序环境变量已变化，新开的终端即可生效。
    fn broadcast_env_change() {
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            HWND_BROADCAST, SMTO_ABORTIFHUNG, SendMessageTimeoutW, WM_SETTINGCHANGE,
        };
        let param: Vec<u16> = "Environment\0".encode_utf16().collect();
        let mut result = 0usize;
        // SAFETY：参数均为有效指针，param 在调用期间存活。
        unsafe {
            SendMessageTimeoutW(
                HWND_BROADCAST,
                WM_SETTINGCHANGE,
                0,
                param.as_ptr() as isize,
                SMTO_ABORTIFHUNG,
                5000,
                &mut result,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundled_cli_does_not_collide_with_main_binary() {
        // 主程序名见 tauri.conf.json 的 mainBinaryName；文件系统不区分大小写
        let cli = bundled_cli().unwrap();
        let stem = cli.file_stem().unwrap().to_string_lossy().to_lowercase();
        let conf = include_str!("../../../apps/desktop/src-tauri/tauri.conf.json");
        let conf: serde_json::Value = serde_json::from_str(conf).unwrap();
        assert_ne!(
            stem,
            conf["mainBinaryName"].as_str().unwrap().to_lowercase()
        );
        let release = include_str!("../../../apps/desktop/src-tauri/tauri.release.conf.json");
        assert!(release.contains(&format!("\"binaries/{stem}\"")));
    }

    #[test]
    fn profile_add_and_remove_round_trip() {
        let original = "export FOO=1\n";
        let added = profile_with_snippet(original).unwrap();
        assert!(added.starts_with(original));
        assert!(added.contains("$HOME/.aidock/bin"));
        assert_eq!(profile_with_snippet(&added), None, "重复添加应无变化");
        assert_eq!(profile_without_snippet(&added).unwrap(), original);
        assert_eq!(profile_without_snippet(original), None);
    }

    #[test]
    fn profile_add_to_empty_and_unterminated() {
        assert_eq!(profile_with_snippet("").unwrap(), profile_snippet());
        let added = profile_with_snippet("export A=1").unwrap();
        assert!(added.starts_with("export A=1\n\n# >>> aidock"));
        assert_eq!(profile_without_snippet(&added).unwrap(), "export A=1\n");
    }

    #[test]
    fn profile_remove_keeps_following_lines() {
        let content = format!("a\n\n{}b\n", profile_snippet());
        assert_eq!(profile_without_snippet(&content).unwrap(), "a\nb\n");
    }

    #[test]
    fn windows_path_add_is_idempotent_and_case_insensitive() {
        let dir = r"C:\Users\Li\.aidock\bin";
        assert_eq!(windows_path_with("", dir).unwrap(), dir);
        assert_eq!(
            windows_path_with(r"C:\a;C:\b;", dir).unwrap(),
            format!(r"C:\a;C:\b;{dir}")
        );
        assert_eq!(
            windows_path_with(r"C:\a;c:\users\li\.aidock\bin\", dir),
            None
        );
    }

    #[test]
    fn windows_path_uses_variable_entry() {
        let abs = r"C:\Users\李雷\.aidock\bin";
        assert_eq!(
            windows_path_with_aidock(r"C:\a", abs).unwrap(),
            r"C:\a;%USERPROFILE%\.aidock\bin"
        );
        assert_eq!(
            windows_path_with_aidock(r"C:\a;%userprofile%\.aidock\bin", abs),
            None
        );
        assert_eq!(windows_path_with_aidock(&format!(r"C:\a;{abs}"), abs), None);
    }

    #[test]
    fn cmd_shim_is_ascii_under_localappdata() {
        let shim = windows_cmd_shim(
            r"C:\Users\李雷\AppData\Local\AIDock\aidock-cli.exe",
            Some(r"C:\Users\李雷\AppData\Local"),
        );
        assert_eq!(shim, "@\"%LOCALAPPDATA%\\AIDock\\aidock-cli.exe\" %*\r\n");
        assert!(shim.is_ascii());
        // 不在 LOCALAPPDATA 下时保持原样
        assert_eq!(
            windows_cmd_shim(
                r"D:\Apps\AIDock\aidock-cli.exe",
                Some(r"C:\Users\a\AppData\Local")
            ),
            "@\"D:\\Apps\\AIDock\\aidock-cli.exe\" %*\r\n"
        );
        // 前缀相同但不是目录边界
        assert!(windows_cmd_shim(r"C:\LocalX\a.exe", Some(r"C:\Local")).contains(r"C:\LocalX"));
    }

    #[test]
    fn windows_path_remove() {
        let dir = r"C:\Users\Li\.aidock\bin";
        assert_eq!(
            windows_path_without(r"C:\a;C:\USERS\LI\.aidock\bin;C:\b", dir).unwrap(),
            r"C:\a;C:\b"
        );
        assert_eq!(windows_path_without(r"C:\a", dir), None);
    }
}
