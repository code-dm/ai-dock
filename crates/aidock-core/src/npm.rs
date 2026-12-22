//! 用私有 Node 安装 npm 包，并在 `~/.aidock/bin` 里生成包装命令。
//!
//! * 包装到 `~/.aidock/npm`（`npm install -g --prefix`），不碰系统 npm 的全局目录。
//! * registry 默认用 npmmirror；环境变量 `AIDOCK_NPM_REGISTRY`（https）可覆盖。
//! * 包装命令先把私有 Node 放到 PATH 最前面再启动工具，所以系统里没有 Node 也能用。
//!   - macOS：`~/.aidock/bin/<命令>` 是 sh 脚本，转到 npm 生成的 `~/.aidock/npm/bin/<命令>`。
//!   - Windows：`%USERPROFILE%\.aidock\bin\<命令>.cmd`，直接用私有 node.exe 运行包里的入口脚本，
//!     内容只含 ASCII（cmd 按系统代码页读取 .cmd，中文路径会乱码，所以用环境变量表示路径）。

use std::io;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use serde::Deserialize;

use crate::runtime::NodeRuntime;

pub const DEFAULT_REGISTRY: &str = "https://registry.npmmirror.com";

/// npm 安装最长允许的时间。
const NPM_TIMEOUT: Duration = Duration::from_secs(30 * 60);

/// 包装命令里的标记，用来确认文件是 AIDock 为某个工具生成的（只含 ASCII）。
fn marker(tool_id: &str) -> String {
    format!("AIDock wrapper for {tool_id}")
}

#[derive(Debug, thiserror::Error)]
pub enum NpmError {
    #[error("npm 包名或版本不合法：{0}")]
    InvalidSpec(String),
    #[error("npm 安装失败（退出码 {code}）：\n{tail}")]
    Failed { code: String, tail: String },
    #[error("npm 运行超时")]
    Timeout,
    #[error("无法读取已安装的包信息：{0}")]
    BadPackage(String),
    #[error("命令 `{0}` 已被其他程序占用（{1}），为避免覆盖，已停止安装")]
    Conflict(String, String),
    #[error("{0}")]
    Io(#[from] io::Error),
}

/// 当前使用的 registry。
pub fn registry() -> String {
    std::env::var("AIDOCK_NPM_REGISTRY")
        .ok()
        .filter(|r| r.starts_with("https://"))
        .unwrap_or_else(|| DEFAULT_REGISTRY.to_string())
}

/// `~/.aidock/npm`
pub fn prefix(home: &Path) -> PathBuf {
    home.join("npm")
}

/// npm 全局安装后包所在目录。
pub fn package_dir(prefix: &Path, package: &str) -> PathBuf {
    let modules = if cfg!(windows) {
        prefix.join("node_modules")
    } else {
        prefix.join("lib").join("node_modules")
    };
    package.split('/').fold(modules, |p, seg| p.join(seg))
}

/// 校验 npm 包名（可带 scope），防止把参数当成选项传给 npm。
pub fn valid_package_name(name: &str) -> bool {
    fn seg(s: &str) -> bool {
        !s.is_empty()
            && !s.starts_with(['.', '_', '-'])
            && s.bytes().all(|b| {
                b.is_ascii_lowercase()
                    || b.is_ascii_digit()
                    || matches!(b, b'-' | b'.' | b'_' | b'~')
            })
    }
    match name.strip_prefix('@') {
        Some(rest) => rest.split_once('/').is_some_and(|(s, n)| seg(s) && seg(n)),
        None => seg(name),
    }
}

/// 校验版本或 dist-tag（`2.1.0`、`^2`、`latest`）。
pub fn valid_version(v: &str) -> bool {
    !v.is_empty()
        && !v.starts_with('-')
        && v.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'+' | b'^' | b'~'))
}

#[derive(Debug, Deserialize)]
struct PackageJson {
    name: String,
    version: String,
    #[serde(default)]
    bin: Option<Bin>,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum Bin {
    One(String),
    Many(std::collections::BTreeMap<String, String>),
}

/// 已安装的包。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Installed {
    pub version: String,
    /// `(命令名, 相对包目录的入口脚本)`
    pub bins: Vec<(String, String)>,
}

/// 解析 `package.json`，得到版本和命令列表。
pub fn parse_package_json(text: &str) -> Result<Installed, NpmError> {
    let pkg: PackageJson =
        serde_json::from_str(text).map_err(|e| NpmError::BadPackage(e.to_string()))?;
    let bins = match pkg.bin {
        None => Vec::new(),
        // 只有一个入口时，命令名是包名去掉 scope
        Some(Bin::One(path)) => {
            let name = pkg.name.rsplit('/').next().unwrap_or(&pkg.name).to_string();
            vec![(name, path)]
        }
        Some(Bin::Many(map)) => map.into_iter().collect(),
    };
    for (name, path) in &bins {
        let ok_name = !name.is_empty()
            && name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
            && !name.starts_with('.');
        // 不用 Path::is_absolute：它在 Windows 上不认为 `/abs.js` 是绝对路径。
        // 显式拒绝以 / 或 \ 开头、含盘符（:）和 `..` 的路径，两个平台规则一致
        let ok_path = !path.is_empty()
            && !path.starts_with(['/', '\\'])
            && !path.contains(':')
            && !path.split(['/', '\\']).any(|s| s == "..")
            && path.is_ascii()
            && !path.contains(['"', '%', '\r', '\n']);
        if !ok_name || !ok_path {
            return Err(NpmError::BadPackage(format!(
                "命令定义不安全：{name} → {path}"
            )));
        }
    }
    Ok(Installed {
        version: pkg.version,
        bins,
    })
}

/// 包装命令的文件名。
pub fn wrapper_file(bin: &str) -> String {
    if cfg!(windows) {
        format!("{bin}.cmd")
    } else {
        bin.to_string()
    }
}

/// macOS 的包装脚本。
pub fn unix_wrapper(tool_id: &str, bin: &str) -> String {
    format!(
        "#!/bin/sh\n# {}\n# 由 AIDock 生成，卸载请运行：aidock uninstall {tool_id}\n\
         PATH=\"$HOME/.aidock/runtime/node/bin:$PATH\" exec \"$HOME/.aidock/npm/bin/{bin}\" \"$@\"\n",
        marker(tool_id)
    )
}

/// Windows 的包装脚本（只含 ASCII，CRLF 换行）。
///
/// 入口是 `.exe`（例如 Claude Code 的原生程序）时直接运行，否则用私有 node.exe 运行脚本。
pub fn windows_wrapper(tool_id: &str, package: &str, entry: &str) -> String {
    let target = format!(
        "%USERPROFILE%\\.aidock\\npm\\node_modules\\{}\\{}",
        package.replace('/', "\\"),
        entry.trim_start_matches("./").replace('/', "\\")
    );
    let run = if entry.to_ascii_lowercase().ends_with(".exe") {
        format!("\"{target}\" %*")
    } else {
        format!("\"%USERPROFILE%\\.aidock\\runtime\\node\\node.exe\" \"{target}\" %*")
    };
    let mut lines = vec![
        "@echo off".to_string(),
        format!("rem {}", marker(tool_id)),
        "setlocal".to_string(),
    ];
    if package == "@anthropic-ai/claude-code" {
        // Claude Code 用这个变量找 Git Bash，找不到时会改用 PowerShell。
        // 只在用户没有设置、PATH 里也没有 Git 时才指向私有 Git（必须在下面修改 PATH 之前判断）
        let bash = r"%USERPROFILE%\.aidock\runtime\git\bin\bash.exe";
        lines.push(format!(
            "for %%G in (git.exe) do if \"%%~$PATH:G\"==\"\" if not defined CLAUDE_CODE_GIT_BASH_PATH \
             if exist \"{bash}\" set \"CLAUDE_CODE_GIT_BASH_PATH={bash}\""
        ));
    }
    // 私有 Git 放在最后：用户以后自己装了 Git，就用用户的
    lines.push(
        r#"set "PATH=%USERPROFILE%\.aidock\runtime\node;%PATH%;%USERPROFILE%\.aidock\runtime\git\cmd""#
            .to_string(),
    );
    lines.push(run);
    lines.push(String::new());
    lines.join("\r\n")
}

/// 判断已有文件是否是 AIDock 为 `tool_id` 生成的包装命令。
pub fn is_our_wrapper(path: &Path, tool_id: &str) -> bool {
    std::fs::read_to_string(path).is_ok_and(|t| t.contains(&marker(tool_id)))
}

fn npm_command(node: &NodeRuntime, home: &Path, args: &[&str]) -> tokio::process::Command {
    let mut cmd = tokio::process::Command::new(node.node_exe());
    cmd.arg(node.npm_cli());
    cmd.args(args);
    let path = std::env::var_os("PATH").unwrap_or_default();
    let mut paths = vec![node.bin_dir()];
    paths.extend(std::env::split_paths(&path));
    if let Ok(joined) = std::env::join_paths(paths) {
        cmd.env("PATH", joined);
    }
    cmd.env("npm_config_cache", home.join("cache").join("npm"))
        .env("npm_config_update_notifier", "false")
        .env("npm_config_fund", "false")
        .env("npm_config_audit", "false")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(windows)]
    {
        // 不弹出控制台窗口（桌面应用调用时）
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

async fn run_npm(node: &NodeRuntime, home: &Path, args: &[&str]) -> Result<(), NpmError> {
    let child = npm_command(node, home, args).spawn()?;
    let out = tokio::time::timeout(NPM_TIMEOUT, child.wait_with_output())
        .await
        .map_err(|_| NpmError::Timeout)??;
    if out.status.success() {
        return Ok(());
    }
    let mut text = String::from_utf8_lossy(&out.stdout).into_owned();
    text.push_str(&String::from_utf8_lossy(&out.stderr));
    let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
    let tail = lines[lines.len().saturating_sub(20)..].join("\n");
    Err(NpmError::Failed {
        code: out
            .status
            .code()
            .map_or_else(|| "未知".into(), |c| c.to_string()),
        tail,
    })
}

/// 私有 Node 自带的 npm 的主版本号。
fn npm_major(node: &NodeRuntime) -> Option<u32> {
    let pkg = node.npm_cli().parent()?.parent()?.join("package.json");
    let text = std::fs::read_to_string(pkg).ok()?;
    let v: serde_json::Value = serde_json::from_str(&text).ok()?;
    v.get("version")?.as_str()?.split('.').next()?.parse().ok()
}

/// 安装（或升级）一个 npm 包，并生成包装命令。返回已安装的版本和命令列表。
pub async fn install(
    node: &NodeRuntime,
    home: &Path,
    tool_id: &str,
    package: &str,
    version: Option<&str>,
) -> Result<Installed, NpmError> {
    if !valid_package_name(package) {
        return Err(NpmError::InvalidSpec(package.into()));
    }
    let version = version.unwrap_or("latest");
    if !valid_version(version) {
        return Err(NpmError::InvalidSpec(version.into()));
    }
    let prefix = prefix(home);
    tokio::fs::create_dir_all(&prefix).await?;
    let prefix_s = prefix.to_string_lossy().into_owned();
    let registry = registry();
    let spec = format!("{package}@{version}");
    let mut args = vec![
        "install",
        "--global",
        "--prefix",
        &prefix_s,
        "--registry",
        &registry,
        "--no-fund",
        "--no-audit",
        "--loglevel=error",
    ];
    // npm 12 起默认不运行安装脚本，而 Claude Code 等工具要靠安装脚本放置原生程序。
    // 只对要安装的这一个包放开（npm 11 不认识这个参数，所以按版本添加）。
    let allow = format!("--allow-scripts={package}");
    if npm_major(node).is_some_and(|m| m >= 12) {
        args.push(&allow);
    }
    args.push(&spec);
    run_npm(node, home, &args).await?;

    let pkg_json = package_dir(&prefix, package).join("package.json");
    let installed = parse_package_json(&tokio::fs::read_to_string(&pkg_json).await?)?;
    write_wrappers(home, tool_id, package, &installed)?;
    Ok(installed)
}

/// 生成包装命令；已有同名文件且不是本工具的包装命令时拒绝覆盖。
pub fn write_wrappers(
    home: &Path,
    tool_id: &str,
    package: &str,
    installed: &Installed,
) -> Result<(), NpmError> {
    let bin_dir = home.join("bin");
    std::fs::create_dir_all(&bin_dir)?;
    for (bin, _) in &installed.bins {
        let path = bin_dir.join(wrapper_file(bin));
        if bin.eq_ignore_ascii_case("aidock") {
            return Err(NpmError::Conflict(bin.clone(), "AIDock 自己的命令".into()));
        }
        if path.symlink_metadata().is_ok() && !is_our_wrapper(&path, tool_id) {
            return Err(NpmError::Conflict(bin.clone(), path.display().to_string()));
        }
    }
    for (bin, entry) in &installed.bins {
        let path = bin_dir.join(wrapper_file(bin));
        let content = if cfg!(windows) {
            windows_wrapper(tool_id, package, entry)
        } else {
            unix_wrapper(tool_id, bin)
        };
        std::fs::write(&path, content)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755))?;
        }
    }
    Ok(())
}

/// 卸载 npm 包并删除包装命令。私有 Node 不在时直接删除文件。
pub async fn uninstall(
    node: Option<&NodeRuntime>,
    home: &Path,
    tool_id: &str,
    package: &str,
    commands: &[String],
) -> Result<(), NpmError> {
    if !valid_package_name(package) {
        return Err(NpmError::InvalidSpec(package.into()));
    }
    let prefix = prefix(home);
    let dir = package_dir(&prefix, package);
    if let Some(node) = node
        && dir.exists()
    {
        let prefix_s = prefix.to_string_lossy().into_owned();
        run_npm(
            node,
            home,
            &[
                "uninstall",
                "--global",
                "--prefix",
                &prefix_s,
                "--loglevel=error",
                package,
            ],
        )
        .await?;
    }
    if dir.exists() {
        tokio::fs::remove_dir_all(&dir).await?;
    }
    for bin in commands {
        let path = home.join("bin").join(wrapper_file(bin));
        if is_our_wrapper(&path, tool_id) {
            tokio::fs::remove_file(&path).await?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_package_names() {
        for ok in [
            "@anthropic-ai/claude-code",
            "@openai/codex",
            "left-pad",
            "a.b_c~d",
        ] {
            assert!(valid_package_name(ok), "{ok}");
        }
        for bad in [
            "", "-g", "@scope", "@/x", "Upper", "../x", "a b", "@s/../x", ".hidden",
        ] {
            assert!(!valid_package_name(bad), "{bad}");
        }
    }

    #[test]
    fn validates_versions() {
        for ok in ["latest", "2.1.0", "^2", "~1.2.3", "1.0.0-beta.1+build"] {
            assert!(valid_version(ok), "{ok}");
        }
        for bad in ["", "--registry=x", "1 2", "a;b", "$(x)"] {
            assert!(!valid_version(bad), "{bad}");
        }
    }

    #[test]
    fn single_bin_is_named_after_package() {
        let i = parse_package_json(
            r#"{"name":"@anthropic-ai/claude-code","version":"2.1.0","bin":"cli.js"}"#,
        )
        .unwrap();
        assert_eq!(i.version, "2.1.0");
        assert_eq!(i.bins, vec![("claude-code".into(), "cli.js".into())]);
    }

    #[test]
    fn bin_map_is_used_as_is() {
        let i = parse_package_json(
            r#"{"name":"@openai/codex","version":"0.9.0","bin":{"codex":"bin/codex.js"}}"#,
        )
        .unwrap();
        assert_eq!(i.bins, vec![("codex".into(), "bin/codex.js".into())]);
    }

    #[test]
    fn rejects_unsafe_bins() {
        for bin in [
            r#"{"x":"../../evil.js"}"#,
            r#"{"x":"/abs.js"}"#,
            r#"{"x":"\\\\server\\share.js"}"#,
            r#"{"x":"C:\\evil.js"}"#,
            r#"{"../x":"a.js"}"#,
            r#"{"x":"a\".js"}"#,
            r#"{"x":"%PATH%.js"}"#,
        ] {
            let json = format!(r#"{{"name":"p","version":"1.0.0","bin":{bin}}}"#);
            assert!(parse_package_json(&json).is_err(), "{bin}");
        }
    }

    #[test]
    fn windows_wrapper_is_ascii_crlf() {
        let w = windows_wrapper("claude-code", "@anthropic-ai/claude-code", "./cli.js");
        assert!(w.is_ascii());
        assert!(w.contains("\r\n"));
        assert!(!w.replace("\r\n", "").contains('\n'));
        assert!(w.contains(
            r#""%USERPROFILE%\.aidock\runtime\node\node.exe" "%USERPROFILE%\.aidock\npm\node_modules\@anthropic-ai\claude-code\cli.js" %*"#
        ));
        assert!(w.contains("AIDock wrapper for claude-code"));
        assert!(w.contains(r";%PATH%;%USERPROFILE%\.aidock\runtime\git\cmd"));
        let bash = w.find("CLAUDE_CODE_GIT_BASH_PATH").unwrap();
        assert!(
            bash < w.find("set \"PATH=").unwrap(),
            "要在修改 PATH 之前判断"
        );
        let codex = windows_wrapper("codex", "@openai/codex", "bin/codex.js");
        assert!(!codex.contains("CLAUDE"));
        assert!(w.ends_with("\r\n") && codex.ends_with("\r\n"));
    }

    #[test]
    fn windows_wrapper_runs_native_entries_directly() {
        let w = windows_wrapper("claude-code", "@anthropic-ai/claude-code", "bin/claude.exe");
        assert!(w.contains(
            "\r\n\"%USERPROFILE%\\.aidock\\npm\\node_modules\\@anthropic-ai\\claude-code\\bin\\claude.exe\" %*\r\n"
        ));
        assert!(!w.contains("node.exe\" \""));
        let js = windows_wrapper("codex", "@openai/codex", "bin/codex.js");
        assert!(js.contains(
            r#"node.exe" "%USERPROFILE%\.aidock\npm\node_modules\@openai\codex\bin\codex.js" %*"#
        ));
    }

    #[test]
    fn unix_wrapper_prepends_private_node() {
        let w = unix_wrapper("codex", "codex");
        assert!(w.starts_with("#!/bin/sh\n"));
        assert!(w.contains(
            r#"PATH="$HOME/.aidock/runtime/node/bin:$PATH" exec "$HOME/.aidock/npm/bin/codex" "$@""#
        ));
    }

    #[test]
    fn refuses_to_overwrite_foreign_commands() {
        let home = tempfile::tempdir().unwrap();
        let bin = home.path().join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let installed = Installed {
            version: "1.0.0".into(),
            bins: vec![("claude".into(), "cli.js".into())],
        };
        std::fs::write(bin.join(wrapper_file("claude")), "someone else").unwrap();
        assert!(matches!(
            write_wrappers(home.path(), "claude-code", "p", &installed),
            Err(NpmError::Conflict(..))
        ));

        // 自己生成的可以覆盖（升级）
        std::fs::remove_file(bin.join(wrapper_file("claude"))).unwrap();
        write_wrappers(home.path(), "claude-code", "p", &installed).unwrap();
        write_wrappers(home.path(), "claude-code", "p", &installed).unwrap();
        assert!(is_our_wrapper(
            &bin.join(wrapper_file("claude")),
            "claude-code"
        ));
        // 另一个工具不能覆盖
        assert!(write_wrappers(home.path(), "other", "p", &installed).is_err());

        let mine = Installed {
            version: "1.0.0".into(),
            bins: vec![("aidock".into(), "x.js".into())],
        };
        assert!(write_wrappers(home.path(), "evil", "p", &mine).is_err());
    }

    #[test]
    fn package_dir_handles_scopes() {
        let p = package_dir(Path::new("/h/npm"), "@openai/codex");
        assert!(p.ends_with(Path::new("node_modules").join("@openai").join("codex")));
    }
}
