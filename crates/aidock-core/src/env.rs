//! 运行环境探测：平台、CPU 架构、系统版本。

use std::fmt;

use aidock_types::Platform;

/// CPU 架构，取值与清单 URL 中 `{arch}` 的替换结果一致。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Arch {
    X64,
    Arm64,
}

impl Arch {
    pub fn as_str(self) -> &'static str {
        match self {
            Arch::X64 => "x64",
            Arch::Arm64 => "arm64",
        }
    }

    /// 由 Rust 的架构名（`std::env::consts::ARCH`）转换。
    pub fn from_rust_arch(arch: &str) -> Option<Arch> {
        match arch {
            "x86_64" => Some(Arch::X64),
            "aarch64" => Some(Arch::Arm64),
            _ => None,
        }
    }
}

impl fmt::Display for Arch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// 由 Rust 的系统名（`std::env::consts::OS`）转换；不支持的系统返回 `None`。
pub fn platform_from_rust_os(os: &str) -> Option<Platform> {
    match os {
        "macos" => Some(Platform::Macos),
        "windows" => Some(Platform::Windows),
        _ => None,
    }
}

#[derive(Debug, Clone)]
pub struct Environment {
    /// 当前平台；在不支持的系统上（例如 Linux 开发机）为 `None`。
    pub platform: Option<Platform>,
    /// 程序本身编译的架构。
    pub arch: Option<Arch>,
    /// 硬件的真实架构。x64 版程序在 Windows ARM 上转译运行时，`arch` 是 x64，这里是 arm64。
    pub host_arch: Option<Arch>,
    /// 系统版本，例如 `14.5` 或 `10.0.22631`。
    pub os_version: String,
    /// 系统名称，例如 `Mac OS`、`Windows`。
    pub os_name: String,
}

impl Environment {
    pub fn detect() -> Environment {
        let info = os_info::get();
        let arch = Arch::from_rust_arch(std::env::consts::ARCH);
        Environment {
            platform: platform_from_rust_os(std::env::consts::OS),
            arch,
            host_arch: host_arch().or(arch),
            os_version: info.version().to_string(),
            os_name: info.os_type().to_string(),
        }
    }

    pub fn is_supported(&self) -> bool {
        self.platform.is_some() && self.arch.is_some()
    }
}

/// 硬件的真实架构。macOS 上的 AIDock 是 universal 程序，总是原生运行，直接用编译架构即可。
#[cfg(not(windows))]
fn host_arch() -> Option<Arch> {
    None
}

#[cfg(windows)]
fn host_arch() -> Option<Arch> {
    use windows_sys::Win32::System::SystemInformation::{
        IMAGE_FILE_MACHINE, IMAGE_FILE_MACHINE_AMD64, IMAGE_FILE_MACHINE_ARM64,
    };
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, IsWow64Process2};

    let mut process: IMAGE_FILE_MACHINE = 0;
    let mut native: IMAGE_FILE_MACHINE = 0;
    // SAFETY: 传入当前进程的伪句柄和两个有效的输出指针
    let ok = unsafe { IsWow64Process2(GetCurrentProcess(), &mut process, &mut native) };
    if ok == 0 {
        return None;
    }
    match native {
        IMAGE_FILE_MACHINE_ARM64 => Some(Arch::Arm64),
        IMAGE_FILE_MACHINE_AMD64 => Some(Arch::X64),
        _ => None,
    }
}

/// 解析 `14.5.1` 这样的系统版本号的前两段。
pub fn parse_os_version(v: &str) -> Option<(u32, u32)> {
    let mut it = v.trim().split('.');
    let major = it.next()?.parse().ok()?;
    let minor = it.next().map_or(Some(0), |m| m.parse().ok())?;
    Some((major, minor))
}

/// 把 URL 模板里的 `{arch}` 替换为实际架构。
pub fn expand_url(template: &str, arch: Arch) -> String {
    template.replace("{arch}", arch.as_str())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_rust_names() {
        assert_eq!(Arch::from_rust_arch("x86_64"), Some(Arch::X64));
        assert_eq!(Arch::from_rust_arch("aarch64"), Some(Arch::Arm64));
        assert_eq!(Arch::from_rust_arch("riscv64"), None);
        assert_eq!(platform_from_rust_os("macos"), Some(Platform::Macos));
        assert_eq!(platform_from_rust_os("windows"), Some(Platform::Windows));
        assert_eq!(platform_from_rust_os("linux"), None);
    }

    #[test]
    fn parses_os_versions() {
        assert_eq!(parse_os_version("14.5.1"), Some((14, 5)));
        assert_eq!(parse_os_version("13"), Some((13, 0)));
        assert_eq!(parse_os_version("10.0.22631"), Some((10, 0)));
        assert_eq!(parse_os_version("Unknown"), None);
    }

    #[test]
    fn expands_arch_placeholder() {
        assert_eq!(
            expand_url("https://x.example/ChatGPT-{arch}.msix", Arch::Arm64),
            "https://x.example/ChatGPT-arm64.msix"
        );
    }
}
