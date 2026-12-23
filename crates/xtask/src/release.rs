//! 发布相关：构建内置的 `aidock` 命令（Tauri sidecar），生成发布目录与更新清单。
//!
//! 发布目录结构（整体上传到 CDN 的 `aidock/` 下）：
//!
//! ```text
//! LATEST                                   最新版本号，供 install.sh / install.ps1 读取
//! latest.json                              Tauri 自动更新清单
//! v<版本>/AIDock_<版本>_universal.dmg        macOS 安装包（+ .sha256）
//! v<版本>/AIDock_<版本>_universal.app.tar.gz macOS 更新包（+ .sig）
//! v<版本>/AIDock_<版本>_x64-setup.exe        Windows 安装包（+ .sha256、.sig）
//! ```

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail, ensure};
use serde_json::json;
use sha2::{Digest, Sha256};

pub const SIDECAR_DIR: &str = "apps/desktop/src-tauri/binaries";
/// 没有证书时写进安装脚本的值：脚本不核对发布者，只核对 SHA-256。
pub const UNSIGNED: &str = "none";
const UNIVERSAL_MAC: &str = "universal-apple-darwin";

/// 发布物文件名（与 Tauri 默认产物名一致，便于在 CI 中直接拷贝）。
pub fn dmg_name(version: &str) -> String {
    format!("AIDock_{version}_universal.dmg")
}
pub fn mac_update_name(version: &str) -> String {
    format!("AIDock_{version}_universal.app.tar.gz")
}
pub fn win_setup_name(version: &str) -> String {
    format!("AIDock_{version}_x64-setup.exe")
}

/// 域名会写进脚本和网页，只接受普通域名。
pub fn check_domain(domain: &str) -> Result<()> {
    let ok = domain.contains('.')
        && domain.split('.').all(|part| {
            !part.is_empty()
                && !part.starts_with('-')
                && !part.ends_with('-')
                && part.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
        });
    ensure!(
        ok,
        "域名应形如 example.com，不带 https:// 和路径：{domain:?}"
    );
    Ok(())
}

/// 生成发布用的安装脚本，并写出 `SHA256SUMS`。
pub fn scripts(domain: &str, team_id: &str, subject: &str, out: &Path) -> Result<()> {
    check_domain(domain)?;
    ensure!(
        team_id.chars().all(|c| c.is_ascii_alphanumeric()),
        "Apple Team ID 只能包含字母和数字"
    );
    fs::create_dir_all(out)?;
    let mut sums = String::new();
    for name in ["install.sh", "install.ps1"] {
        let src = Path::new("scripts").join(name);
        let text =
            fs::read_to_string(&src).with_context(|| format!("无法读取 {}", src.display()))?;
        let text = fill_script(&text, domain, team_id, subject);
        fs::write(out.join(name), &text)?;
        sums.push_str(&format!("{}  {name}\n", hex(&Sha256::digest(&text))));
    }
    fs::write(out.join("SHA256SUMS"), &sums)?;
    for (value, script) in [(team_id, "install.sh"), (subject, "install.ps1")] {
        if value.is_empty() {
            println!(
                "::warning::没有签名信息：{script} 将拒绝安装（除非设置 AIDOCK_ALLOW_UNSIGNED=1）"
            );
        } else if value == UNSIGNED {
            println!("::warning::没有证书：{script} 只核对 SHA-256，不核对发布者");
        }
    }
    print!("{sums}");
    Ok(())
}

/// 没有签名信息时保留占位符，脚本看到占位符会拒绝安装。
fn fill_script(text: &str, domain: &str, team_id: &str, subject: &str) -> String {
    let mut text = text.replace("__AIDOCK_DOMAIN__", domain);
    if !team_id.is_empty() {
        text = text.replace("__AIDOCK_TEAM_ID__", team_id);
    }
    if !subject.is_empty() {
        // 写在 PowerShell 的单引号字符串里
        text = text.replace(
            "__AIDOCK_AUTHENTICODE_SUBJECT__",
            &subject.replace('\'', "''"),
        );
    }
    text
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// 构建 `aidock` 命令并放到 Tauri externalBin 期望的位置：`binaries/aidock-cli-<target>[.exe]`。
pub fn sidecar(target: Option<String>) -> Result<()> {
    let target = match target {
        Some(t) => t,
        None => host_triple()?,
    };
    fs::create_dir_all(SIDECAR_DIR)?;
    let exe = if target.contains("windows") {
        ".exe"
    } else {
        ""
    };
    let dest = PathBuf::from(format!("{SIDECAR_DIR}/aidock-cli-{target}{exe}"));

    if target == UNIVERSAL_MAC {
        // Tauri 打 universal 包时会先分别构建两种架构，每次都要找对应架构的文件，
        // 最后打包时再用合并后的 universal 文件，所以三个都要生成。
        let mut parts = Vec::new();
        for arch in ["aarch64-apple-darwin", "x86_64-apple-darwin"] {
            let built = build_cli(arch)?;
            let per_arch = PathBuf::from(format!("{SIDECAR_DIR}/aidock-cli-{arch}"));
            fs::copy(&built, &per_arch)
                .with_context(|| format!("拷贝 {} 失败", built.display()))?;
            println!("已生成 {}", per_arch.display());
            parts.push(built);
        }
        run(Command::new("lipo")
            .arg("-create")
            .arg("-output")
            .arg(&dest)
            .args(&parts))?;
    } else {
        let built = build_cli(&target)?;
        fs::copy(&built, &dest).with_context(|| format!("拷贝 {} 失败", built.display()))?;
    }
    println!("已生成 {}", dest.display());
    Ok(())
}

fn build_cli(target: &str) -> Result<PathBuf> {
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".into());
    run(Command::new(cargo).args([
        "build",
        "--release",
        "--package",
        "aidock-cli",
        "--target",
        target,
    ]))?;
    let exe = if target.contains("windows") {
        ".exe"
    } else {
        ""
    };
    Ok(PathBuf::from(format!(
        "target/{target}/release/aidock{exe}"
    )))
}

fn host_triple() -> Result<String> {
    let out = Command::new("rustc").arg("-vV").output()?;
    let text = String::from_utf8(out.stdout)?;
    text.lines()
        .find_map(|l| l.strip_prefix("host: "))
        .map(str::to_string)
        .context("无法从 rustc -vV 得到 host")
}

fn run(cmd: &mut Command) -> Result<()> {
    let status = cmd.status().with_context(|| format!("无法运行 {cmd:?}"))?;
    ensure!(status.success(), "{cmd:?} 执行失败：{status}");
    Ok(())
}

/// 在发布目录中生成 `.sha256`、`LATEST` 与 `latest.json`。
///
/// `dir` 中应已有 `v<版本>/` 及其中的安装包、更新包和 `.sig` 签名文件。
pub fn manifest(dir: &Path, version: &str, base_url: &str, notes: Option<&str>) -> Result<()> {
    ensure!(is_semver(version), "版本号应形如 1.2.3：{version}");
    let base_url = base_url.trim_end_matches('/');
    ensure!(base_url.starts_with("https://"), "base-url 必须使用 https");
    let vdir = dir.join(format!("v{version}"));
    ensure!(vdir.is_dir(), "找不到 {}", vdir.display());

    // 安装包：写 .sha256，供安装脚本校验下载完整性
    for name in [dmg_name(version), win_setup_name(version)] {
        let path = vdir.join(&name);
        let hash = sha256_file(&path)?;
        fs::write(
            vdir.join(format!("{name}.sha256")),
            format!("{hash}  {name}\n"),
        )?;
        println!("{hash}  {name}");
    }

    // 自动更新清单：签名由 Tauri 构建时生成（.sig），插件用内置公钥校验
    let url = |name: &str| format!("{base_url}/v{version}/{name}");
    let mac_update = mac_update_name(version);
    let win_setup = win_setup_name(version);
    let mac = json!({ "url": url(&mac_update), "signature": read_sig(&vdir, &mac_update)? });
    let win = json!({ "url": url(&win_setup), "signature": read_sig(&vdir, &win_setup)? });
    let latest = json!({
        "version": version,
        "notes": notes.unwrap_or(""),
        "platforms": {
            // universal 包同时服务两种 Mac
            "darwin-aarch64": mac,
            "darwin-x86_64": mac,
            "windows-x86_64": win,
        }
    });
    fs::write(
        dir.join("latest.json"),
        serde_json::to_string_pretty(&latest)? + "\n",
    )?;
    fs::write(dir.join("LATEST"), format!("{version}\n"))?;
    println!("已生成 {}/LATEST 与 latest.json", dir.display());
    Ok(())
}

fn read_sig(dir: &Path, name: &str) -> Result<String> {
    let path = dir.join(format!("{name}.sig"));
    let sig =
        fs::read_to_string(&path).with_context(|| format!("找不到更新签名 {}", path.display()))?;
    let sig = sig.trim();
    if sig.is_empty() {
        bail!("{} 为空", path.display());
    }
    Ok(sig.to_string())
}

pub fn sha256_file(path: &Path) -> Result<String> {
    let mut f = fs::File::open(path).with_context(|| format!("找不到 {}", path.display()))?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 1 << 16];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect())
}

fn is_semver(v: &str) -> bool {
    let parts: Vec<_> = v.split('.').collect();
    parts.len() == 3
        && parts
            .iter()
            .all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn domain_is_checked() {
        for ok in ["example.com", "ai-dock.example.cn"] {
            assert!(check_domain(ok).is_ok(), "{ok}");
        }
        for bad in [
            "",
            "example",
            "https://a.com",
            "a.com/x",
            "a.com;rm",
            "-a.com",
            "a..com",
        ] {
            assert!(check_domain(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn scripts_are_filled_in() {
        let read = |name: &str| {
            let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
            fs::read_to_string(root.join("scripts").join(name)).unwrap()
        };
        let sh = fill_script(&read("install.sh"), "example.com", "ABC123", "");
        assert!(sh.contains(r#"DEFAULT_MIRROR="https://dl.example.com/aidock""#));
        assert!(sh.contains(r#"EXPECTED_TEAM_ID="ABC123""#));
        assert!(!sh.contains("__AIDOCK_DOMAIN__"));
        let ps = fill_script(&read("install.ps1"), "example.com", "", "O=O'Neil");
        assert!(ps.contains("$DefaultMirror = 'https://dl.example.com/aidock'"));
        assert!(ps.contains("$ExpectedSubject = 'O=O''Neil'"));
        assert!(!ps.contains("__AIDOCK_DOMAIN__"));
        // 没有签名信息时保留占位符，脚本会拒绝安装
        let ps = fill_script(&read("install.ps1"), "example.com", "", "");
        assert!(ps.contains("'__AIDOCK_AUTHENTICODE_SUBJECT__'"));
        // 明确选择不签名发布
        let sh = fill_script(&read("install.sh"), "example.com", UNSIGNED, UNSIGNED);
        assert!(sh.contains(r#"EXPECTED_TEAM_ID="none""#));
        assert!(sh.contains(r#""$EXPECTED_TEAM_ID" != "none""#));
    }

    #[test]
    fn builds_manifest() {
        let dir = std::env::temp_dir().join(format!("aidock-xtask-test-{}", std::process::id()));
        let v = "1.2.3";
        let vdir = dir.join(format!("v{v}"));
        fs::create_dir_all(&vdir).unwrap();
        fs::write(vdir.join(dmg_name(v)), b"dmg").unwrap();
        fs::write(vdir.join(win_setup_name(v)), b"exe").unwrap();
        fs::write(vdir.join(format!("{}.sig", mac_update_name(v))), "SIGMAC\n").unwrap();
        fs::write(vdir.join(format!("{}.sig", win_setup_name(v))), "SIGWIN").unwrap();

        manifest(&dir, v, "https://dl.example.com/aidock/", Some("说明")).unwrap();

        assert_eq!(fs::read_to_string(dir.join("LATEST")).unwrap(), "1.2.3\n");
        let sha = fs::read_to_string(vdir.join(format!("{}.sha256", dmg_name(v)))).unwrap();
        assert_eq!(
            sha,
            format!(
                "00cbbd0ddbda2762798f7009838ed34ca1f12b93965813c7df22943bc62166d1  {}\n",
                dmg_name(v)
            )
        );
        let latest: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(dir.join("latest.json")).unwrap()).unwrap();
        assert_eq!(latest["version"], "1.2.3");
        assert_eq!(latest["platforms"]["darwin-aarch64"]["signature"], "SIGMAC");
        assert_eq!(
            latest["platforms"]["windows-x86_64"]["url"],
            "https://dl.example.com/aidock/v1.2.3/AIDock_1.2.3_x64-setup.exe"
        );
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn rejects_bad_input() {
        let dir = std::env::temp_dir();
        assert!(manifest(&dir, "1.2", "https://x", None).is_err());
        assert!(manifest(&dir, "1.2.3", "http://x", None).is_err());
    }

    #[test]
    fn semver() {
        assert!(is_semver("0.1.0"));
        assert!(!is_semver("v0.1.0"));
        assert!(!is_semver("0.1.0-beta"));
    }
}
