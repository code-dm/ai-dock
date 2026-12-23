//! 打开已安装的应用、命令行工具和网页。

use std::io;
use std::path::Path;
use std::process::{Command, Stdio};

use aidock_types::Detect;

const MENU: &str = if cfg!(windows) {
    "开始菜单"
} else {
    "“应用程序”"
};

#[derive(Debug, thiserror::Error)]
pub enum LaunchError {
    #[error("没有找到这个应用，可能已经被卸载")]
    NotFound,
    #[error("无法打开，请在{MENU}里手动打开（{0}）")]
    Failed(String),
    #[error("无法打开：{0}")]
    Io(#[from] io::Error),
}

/// 按清单里的检测方式找到应用并打开。命令行工具会在新的终端窗口中运行。
pub async fn open(d: &Detect, home: &Path) -> Result<(), LaunchError> {
    if let Some(cmd) = d.command.as_deref() {
        let name = cmd.split(' ').next().unwrap_or_default();
        // 命令名会拼进命令行，只接受普通字符
        let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.');
        if name.is_empty() || !name.chars().all(plain) {
            return Err(LaunchError::Failed("命令名不合法".into()));
        }
        let found = crate::command::find(cmd, home)
            .await
            .ok_or(LaunchError::NotFound)?;
        return open_terminal(home, name, &found.path);
    }
    open_app(d).await
}

/// 用默认浏览器打开网页。只接受 https 地址。
pub fn open_url(url: &str) -> Result<(), LaunchError> {
    let ok = url::Url::parse(url).is_ok_and(|u| u.scheme() == "https" && u.host().is_some());
    if !ok || url.contains(['"', ' ']) {
        return Err(LaunchError::Failed("不是有效的网址".into()));
    }
    if cfg!(windows) {
        // 不用 `cmd /c start`：网址里的 & 会被当成命令分隔符
        spawn(Command::new("rundll32.exe").args(["url.dll,FileProtocolHandler", url]))
    } else {
        spawn(Command::new("/usr/bin/open").arg(url))
    }
}

fn spawn(cmd: &mut Command) -> Result<(), LaunchError> {
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    // 回收子进程，避免留下僵尸进程
    std::thread::spawn(move || child.wait());
    Ok(())
}

#[cfg(not(windows))]
fn open_terminal(home: &Path, name: &str, file: &Path) -> Result<(), LaunchError> {
    use std::os::unix::fs::PermissionsExt;
    // 通过一个小脚本启动：用户自己装的命令多半是指向 .js 等文件的链接，终端不一定肯直接运行
    let dir = home.join("run");
    std::fs::create_dir_all(&dir)?;
    let script = dir.join(format!("{name}.command"));
    std::fs::write(&script, run_script(file))?;
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755))?;
    spawn(
        Command::new("/usr/bin/open")
            .args(["-a", "Terminal"])
            .arg(script),
    )
}

#[cfg(not(windows))]
fn run_script(file: &Path) -> String {
    let quote = |p: &Path| format!("'{}'", p.to_string_lossy().replace('\'', r"'\''"));
    let dir = quote(file.parent().unwrap_or(Path::new("/")));
    // npm 装的命令要靠 PATH 找到同一个目录里的 node
    format!(
        "#!/bin/sh\nclear\nPATH={dir}:\"$PATH\"\nexport PATH\nexec {}\n",
        quote(file)
    )
}

#[cfg(windows)]
fn open_terminal(_home: &Path, name: &str, file: &Path) -> Result<(), LaunchError> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let bin = file.parent().ok_or(LaunchError::NotFound)?;
    let old = std::env::var_os("PATH").unwrap_or_default();
    // 检测时也找了常用目录。AIDock 启动之后才装的 Node.js 不在它的 PATH 里，这里也要补上
    let dirs = std::iter::once(bin.to_path_buf())
        .chain(std::env::split_paths(&old))
        .chain(crate::command::usual_dirs());
    let path = std::env::join_paths(dirs).map_err(io::Error::other)?;
    // 用 start 打开新窗口：直接创建进程会把 AIDock 的输入输出传过去，工具收不到键盘输入。
    // /k：工具退出后保留窗口，用户能看到提示信息
    let mut cmd = Command::new("cmd.exe");
    cmd.raw_arg(format!("/d /c start \"{name}\" cmd.exe /k {name}"))
        .env("PATH", path)
        .creation_flags(CREATE_NO_WINDOW);
    if let Some(home) = std::env::home_dir() {
        cmd.current_dir(home);
    }
    spawn(&mut cmd)
}

#[cfg(not(windows))]
async fn open_app(d: &Detect) -> Result<(), LaunchError> {
    let id = d.bundle_id.as_deref().ok_or(LaunchError::NotFound)?;
    let app =
        crate::macapp::find_app(&crate::macapp::app_dirs(), id).ok_or(LaunchError::NotFound)?;
    let out = tokio::process::Command::new("/usr/bin/open")
        .arg(&app.path)
        .stdin(Stdio::null())
        .output()
        .await?;
    if out.status.success() {
        Ok(())
    } else {
        let err = String::from_utf8_lossy(&out.stderr);
        Err(LaunchError::Failed(err.trim().to_string()))
    }
}

#[cfg(windows)]
async fn open_app(d: &Detect) -> Result<(), LaunchError> {
    use std::time::Duration;
    let failed = |e: crate::powershell::PsError| LaunchError::Failed(e.to_string());
    let timeout = Duration::from_secs(60);
    if let Some(name) = &d.appx_name {
        let v = crate::powershell::run(
            "$p = Get-AppxPackage -Name $env:AIDOCK_APPX | Select-Object -First 1; \
             if (-not $p) { return @{ found = $false } }; \
             $m = Get-AppxPackageManifest $p; \
             $id = @($m.Package.Applications.Application)[0].Id; \
             Start-Process ('shell:AppsFolder\\' + $p.PackageFamilyName + '!' + $id); \
             @{ found = $true }",
            &[("AIDOCK_APPX", name)],
            timeout,
        )
        .await
        .map_err(failed)?;
        return if v["found"] == true {
            Ok(())
        } else {
            Err(LaunchError::NotFound)
        };
    }
    let name = d
        .registry_display_name
        .as_deref()
        .ok_or(LaunchError::NotFound)?;
    let entry = crate::winapp::find(name).ok_or(LaunchError::NotFound)?;
    let dir = entry
        .dir()
        .ok_or_else(|| LaunchError::Failed("不知道安装位置".into()))?;
    // 找开始菜单和桌面上指向安装目录的快捷方式，和用户自己点开完全一样。
    // 用 Shell.Application 而不是 WScript.Shell：后者在非中文系统上读不了中文文件名
    let v = crate::powershell::run(
        "$d = $env:AIDOCK_DIR + '\\'; \
         $sh = New-Object -ComObject Shell.Application; \
         $dirs = 'Programs','CommonPrograms','DesktopDirectory','CommonDesktopDirectory' | \
         ForEach-Object { [Environment]::GetFolderPath($_) } | Where-Object { $_ }; \
         foreach ($f in @(Get-ChildItem -LiteralPath $dirs -Filter *.lnk -Recurse -ErrorAction SilentlyContinue)) { \
           $i = $sh.NameSpace($f.DirectoryName).ParseName($f.Name); \
           if (-not $i -or -not $i.IsLink) { continue }; \
           $t = [string]$i.GetLink.Path; \
           if ($t.StartsWith($d, [StringComparison]::OrdinalIgnoreCase) -and $t -notmatch 'unins') { \
             Start-Process -FilePath $f.FullName; return @{ found = $true } } }; \
         @{ found = $false }",
        &[(
            "AIDOCK_DIR",
            dir.to_string_lossy().trim_end_matches('\\'),
        )],
        timeout,
    )
    .await
    .map_err(failed)?;
    if v["found"] == true {
        Ok(())
    } else {
        Err(LaunchError::Failed("没有找到快捷方式".into()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_opens_https() {
        for bad in [
            "http://a.cn",
            "file:///etc/passwd",
            "calc.exe",
            "https://a.cn/\" x",
        ] {
            assert!(open_url(bad).is_err(), "{bad}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn run_script_survives_odd_paths() {
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::tempdir().unwrap();
        let dir = d.path().join("it's $HOME dir");
        std::fs::create_dir(&dir).unwrap();
        // 主程序和 npm 装的一样，靠 PATH 找到同一个目录里的程序
        for (name, body) in [
            ("tool", "helper-of-launch"),
            ("helper-of-launch", "echo fine"),
        ] {
            let f = dir.join(name);
            std::fs::write(&f, format!("#!/bin/sh\n{body}\n")).unwrap();
            std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let out = Command::new("/bin/sh")
            .arg("-c")
            .arg(run_script(&dir.join("tool")).replace("clear\n", ""))
            .output()
            .unwrap();
        assert_eq!(String::from_utf8_lossy(&out.stdout), "fine\n");
    }

    #[tokio::test]
    async fn missing_command_is_reported() {
        let home = tempfile::tempdir().unwrap();
        let open_cmd = async |c: &str| {
            let d = Detect {
                command: Some(c.into()),
                ..Default::default()
            };
            open(&d, home.path()).await
        };
        assert!(matches!(
            open_cmd("nope --version").await,
            Err(LaunchError::NotFound)
        ));
        assert!(matches!(
            open_cmd("a&calc --version").await,
            Err(LaunchError::Failed(_))
        ));
    }
}
