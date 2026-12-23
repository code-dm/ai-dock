//! Windows MSIX 安装包：校验微软签名与包身份，按当前用户安装、检测、卸载。

use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::Duration;

use aidock_types::{Authenticode, MsixIdentity};
use quick_xml::events::{BytesStart, Event};

use crate::env::Arch;
use crate::powershell::{self, PsError};

#[derive(Debug, thiserror::Error)]
pub enum MsixError {
    #[error("安装包的数字签名无效，已停止安装（{0}）。文件可能被篡改，请重试或联系客服")]
    BadSignature(String),
    #[error("安装包的签名者与预期不符，已停止安装：{0}")]
    WrongSigner(String),
    #[error("安装包内容与预期不符，已停止安装：{0}")]
    WrongPackage(String),
    #[error("系统版本过低：需要 Windows {need} 或更高版本，当前是 {have}")]
    OsTooOld { need: String, have: String },
    #[error("{hint}\n  系统信息：{detail}")]
    Install { hint: &'static str, detail: String },
    #[error("{0}")]
    PowerShell(#[from] PsError),
}

/// `AppxManifest.xml` 中与安装有关的信息。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Manifest {
    pub name: String,
    pub publisher: String,
    pub version: String,
    /// `x64`、`arm64`、`neutral` 等。
    pub arch: String,
    /// `Windows.Desktop` 要求的最低系统版本。
    pub min_os: Option<String>,
}

/// 把 `10.0.19041.0` 这样的版本号转成可比较的数字，缺少的段按 0 处理。
pub fn parse_version(v: &str) -> Option<[u64; 4]> {
    let mut out = [0; 4];
    for (i, seg) in v.trim().split('.').enumerate() {
        *out.get_mut(i)? = seg.parse().ok()?;
    }
    Some(out)
}

/// `have` 是否不低于 `want`；任何一个无法解析时返回 `false`。
pub fn at_least(have: &str, want: &str) -> bool {
    parse_version(have)
        .zip(parse_version(want))
        .is_some_and(|(h, w)| h >= w)
}

fn attr(e: &BytesStart<'_>, name: &str) -> Option<String> {
    let a = e.try_get_attribute(name).ok()??;
    quick_xml::escape::unescape(&a.value)
        .ok()
        .map(|s| s.into_owned())
}

pub fn parse_manifest(xml: &str) -> Result<Manifest, MsixError> {
    let bad = |m: String| MsixError::WrongPackage(m);
    let mut reader = quick_xml::Reader::from_str(xml.trim_start_matches('\u{feff}'));
    let mut m = Manifest::default();
    let mut depth = 0usize;
    loop {
        let ev = reader
            .read_event()
            .map_err(|e| bad(format!("清单无法解析：{e}")))?;
        let (e, opens) = match &ev {
            Event::Start(e) => (e, true),
            Event::Empty(e) => (e, false),
            Event::End(_) => {
                depth = depth.saturating_sub(1);
                continue;
            }
            Event::Eof => break,
            _ => continue,
        };
        match e.local_name().as_ref() {
            // 只认根元素 Package 的直接子元素
            "Identity" if depth == 1 && m.name.is_empty() => {
                m.name = attr(e, "Name").unwrap_or_default();
                m.publisher = attr(e, "Publisher").unwrap_or_default();
                m.version = attr(e, "Version").unwrap_or_default();
                m.arch = attr(e, "ProcessorArchitecture").unwrap_or_else(|| "neutral".into());
            }
            "TargetDeviceFamily" if attr(e, "Name").as_deref() == Some("Windows.Desktop") => {
                m.min_os = attr(e, "MinVersion");
            }
            _ => {}
        }
        if opens {
            depth += 1;
        }
    }
    if m.name.is_empty() || parse_version(&m.version).is_none() {
        return Err(bad("清单缺少包名或版本".into()));
    }
    Ok(m)
}

/// 读取安装包里的 `AppxManifest.xml`。
pub fn read_manifest(file: &Path) -> Result<Manifest, MsixError> {
    let read = || -> Result<String, Box<dyn std::error::Error>> {
        let mut zip = zip::ZipArchive::new(std::fs::File::open(file)?)?;
        let mut s = String::new();
        zip.by_name("AppxManifest.xml")?
            .take(4 * 1024 * 1024)
            .read_to_string(&mut s)?;
        Ok(s)
    };
    parse_manifest(&read().map_err(|e| MsixError::WrongPackage(e.to_string()))?)
}

/// 核对包名、发布者、架构和最低系统版本。
pub fn check_manifest(
    m: &Manifest,
    want: &MsixIdentity,
    arch: Arch,
    os_version: &str,
) -> Result<(), MsixError> {
    let mismatch = |what: &str, want: &str, got: &str| {
        Err(MsixError::WrongPackage(format!(
            "{what}应为 {want}，实际是 {got}"
        )))
    };
    if m.name != want.name {
        return mismatch("包名", &want.name, &m.name);
    }
    if let Some(p) = &want.publisher
        && m.publisher != *p
    {
        return mismatch("发布者", p, &m.publisher);
    }
    if m.arch != "neutral" && m.arch != arch.as_str() {
        return mismatch("架构", arch.as_str(), &m.arch);
    }
    if let (Some(need), Some(need_v), Some(have)) = (
        &m.min_os,
        m.min_os.as_deref().and_then(parse_version),
        parse_version(os_version),
    ) && have[..3] < need_v[..3]
    {
        return Err(MsixError::OsTooOld {
            need: need.clone(),
            have: os_version.into(),
        });
    }
    Ok(())
}

fn check_signer(
    status: &str,
    subject: &str,
    issuer: &str,
    want: &Authenticode,
) -> Result<(), MsixError> {
    if status != "Valid" {
        return Err(MsixError::BadSignature(status.into()));
    }
    if want.subject_contains.is_empty() || !subject.contains(&want.subject_contains) {
        return Err(MsixError::WrongSigner(subject.into()));
    }
    if let Some(i) = &want.issuer_contains
        && !issuer.contains(i.as_str())
    {
        return Err(MsixError::WrongSigner(format!("颁发者 {issuer}")));
    }
    Ok(())
}

/// 校验 Authenticode 签名及签名者。
pub async fn verify_signature(file: &Path, want: &Authenticode) -> Result<(), MsixError> {
    let v = powershell::run(
        "$s = Get-AuthenticodeSignature -LiteralPath $env:AIDOCK_FILE; \
         @{ status=[string]$s.Status; subject=[string]$s.SignerCertificate.Subject; \
         issuer=[string]$s.SignerCertificate.Issuer }",
        &[("AIDOCK_FILE", &file.to_string_lossy())],
        Duration::from_secs(10 * 60),
    )
    .await?;
    let s = |k: &str| v[k].as_str().unwrap_or_default();
    check_signer(s("status"), s("subject"), s("issuer"), want)
}

/// 当前用户已安装的版本。
pub async fn installed_version(name: &str) -> Result<Option<String>, MsixError> {
    let v = powershell::run(
        "$p = @(Get-AppxPackage -Name $env:AIDOCK_APPX | Sort-Object { [version]$_.Version } -Descending); \
         if ($p.Count) { @{ version=[string]$p[0].Version } } else { @{} }",
        &[("AIDOCK_APPX", name)],
        Duration::from_secs(60),
    )
    .await?;
    Ok(v["version"].as_str().map(str::to_string))
}

/// 当前用户安装的应用所在的目录，用来找出它正在运行的程序。
pub async fn install_dir(name: &str) -> Result<Option<PathBuf>, MsixError> {
    let v = powershell::run(
        "$p = Get-AppxPackage -Name $env:AIDOCK_APPX | Select-Object -First 1; \
         @{ dir=[string]$p.InstallLocation }",
        &[("AIDOCK_APPX", name)],
        Duration::from_secs(60),
    )
    .await?;
    let dir = v["dir"].as_str().filter(|d| !d.is_empty());
    Ok(dir.map(PathBuf::from))
}

/// 按当前用户安装，不需要管理员权限。
pub async fn install(file: &Path) -> Result<(), MsixError> {
    powershell::run(
        "Add-AppxPackage -Path $env:AIDOCK_FILE; @{}",
        &[("AIDOCK_FILE", &file.to_string_lossy())],
        Duration::from_secs(30 * 60),
    )
    .await
    .map(drop)
    .map_err(explain)
}

pub async fn uninstall(name: &str) -> Result<(), MsixError> {
    powershell::run(
        "Get-AppxPackage -Name $env:AIDOCK_APPX | Remove-AppxPackage; @{}",
        &[("AIDOCK_APPX", name)],
        Duration::from_secs(10 * 60),
    )
    .await
    .map(drop)
    .map_err(explain)
}

/// 把常见的 Appx 错误码转成用户能照着做的建议。
fn explain(e: PsError) -> MsixError {
    let PsError::Script { message, hresult } = &e else {
        return e.into();
    };
    let text = format!("{message} {hresult}").to_uppercase();
    let hints = [
        ("0X80073D02", "应用正在运行，请先关闭它再重试"),
        ("0X80073D06", "已经安装了更新的版本，无需重复安装"),
        ("0X80070070", "磁盘空间不足，请清理后重试"),
        ("0X80073CF3", "缺少系统组件，请先运行 Windows 更新后重试"),
        ("0X80073CFD", "系统版本过低，请先运行 Windows 更新后重试"),
        (
            "0X80073CFF",
            "系统设置不允许安装此类应用，请在 Windows 设置中开启后重试",
        ),
        ("0X80073D01", "单位的系统策略禁止安装此应用，请联系管理员"),
        ("0X800704EC", "单位的系统策略禁止安装此应用，请联系管理员"),
        (
            "0X80070422",
            "系统的应用安装服务（AppXSvc）被禁用，请恢复后重试",
        ),
    ];
    match hints.iter().find(|(code, _)| text.contains(code)) {
        Some((_, hint)) => MsixError::Install {
            hint,
            detail: e.to_string(),
        },
        None => e.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const XML: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<Package xmlns="http://schemas.microsoft.com/appx/manifest/foundation/windows10">
  <Identity Name="OpenAI.Codex" Publisher="CN=50BD &amp; Co" Version="26.1215.8310.0" ProcessorArchitecture="x64" />
  <Dependencies><TargetDeviceFamily Name="Windows.Desktop" MinVersion="10.0.19041.0" MaxVersionTested="10.0.26100.0" /></Dependencies>
  <Extensions><Extension><Identity Name="Evil" Version="9.9.9.9" /></Extension></Extensions>
</Package>"#;

    fn want() -> MsixIdentity {
        MsixIdentity {
            name: "OpenAI.Codex".into(),
            publisher: None,
        }
    }

    #[test]
    fn parses_manifest() {
        let m = parse_manifest(&format!("\u{feff}{XML}")).unwrap();
        assert_eq!(m.name, "OpenAI.Codex");
        assert_eq!(m.publisher, "CN=50BD & Co");
        assert_eq!(m.version, "26.1215.8310.0");
        assert_eq!(m.arch, "x64");
        assert_eq!(m.min_os.as_deref(), Some("10.0.19041.0"));
        assert!(parse_manifest("<Package></Package>").is_err());
        assert!(parse_manifest(r#"<P><X><Identity Name="a" Version="1.0"/></X></P>"#).is_err());
    }

    #[test]
    fn checks_identity_arch_and_os() {
        let m = parse_manifest(XML).unwrap();
        let ok = |w: &MsixIdentity, a, os| check_manifest(&m, w, a, os);
        assert!(ok(&want(), Arch::X64, "10.0.19041").is_ok());
        assert!(ok(&want(), Arch::X64, "10.0.26100.1").is_ok());
        assert!(ok(&want(), Arch::Arm64, "10.0.26100").is_err());
        assert!(matches!(
            ok(&want(), Arch::X64, "10.0.18363"),
            Err(MsixError::OsTooOld { .. })
        ));
        let mut w = want();
        w.name = "OpenAI.ChatGPT".into();
        assert!(ok(&w, Arch::X64, "10.0.26100").is_err());
        let mut w = want();
        w.publisher = Some("CN=Other".into());
        assert!(ok(&w, Arch::X64, "10.0.26100").is_err());
    }

    #[test]
    fn checks_signer() {
        let w = Authenticode {
            subject_contains: "CN=50BD".into(),
            issuer_contains: Some("O=Microsoft Corporation".into()),
        };
        let ms = "CN=Microsoft Marketplace CA, O=Microsoft Corporation, C=US";
        assert!(check_signer("Valid", "CN=50BD", ms, &w).is_ok());
        for s in ["NotSigned", "HashMismatch", "NotTrusted", "", "valid"] {
            assert!(matches!(
                check_signer(s, "CN=50BD", ms, &w),
                Err(MsixError::BadSignature(_))
            ));
        }
        assert!(check_signer("Valid", "CN=Evil", ms, &w).is_err());
        assert!(check_signer("Valid", "CN=50BD", "O=Evil", &w).is_err());
    }

    #[test]
    fn explains_common_errors() {
        let e = |message: &str| {
            explain(PsError::Script {
                message: message.into(),
                hresult: "0x80131500".into(),
            })
            .to_string()
        };
        assert!(e("Deployment failed with HRESULT: 0x80073D02, in use").contains("请先关闭"));
        assert!(e("something else").contains("something else"));
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn real_signature_check_rejects_unsigned_files() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("假的 安装包.msix");
        std::fs::write(&file, b"not a real package").unwrap();
        let w = Authenticode {
            subject_contains: "CN=".into(),
            issuer_contains: None,
        };
        assert!(matches!(
            verify_signature(&file, &w).await,
            Err(MsixError::BadSignature(_))
        ));
        assert_eq!(
            installed_version("AIDock.NoSuchPackage").await.unwrap(),
            None
        );
    }

    #[test]
    fn compares_versions() {
        assert!(parse_version("26.1215.8310.0") > parse_version("26.1214.9999.0"));
        assert_eq!(parse_version("10.0"), Some([10, 0, 0, 0]));
        assert_eq!(parse_version("1.x"), None);
        assert!(at_least("26.1215.8310.0", "26.1215.2850.0"));
        assert!(at_least("1.2", "1.2.0.0"));
        assert!(!at_least("26.1215.2850.0", "26.1215.8310.0"));
        assert!(!at_least("beta", "beta"));
        assert_eq!(parse_version("1.2.3.4.5"), None);
    }
}
