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
    /// 系统版本，例如 `14.5` 或 `10.0.22631`。
    pub os_version: String,
    /// 系统名称，例如 `Mac OS`、`Windows`。
    pub os_name: String,
}

impl Environment {
    pub fn detect() -> Environment {
        let info = os_info::get();
        // 注意：x64 版本的程序在 Apple Silicon（Rosetta）或 Windows ARM（转译）上运行时，
        // 这里得到的是 x64。下载原生 ARM64 安装包需要额外的宿主机架构探测，在 M2 实现。
        Environment {
            platform: platform_from_rust_os(std::env::consts::OS),
            arch: Arch::from_rust_arch(std::env::consts::ARCH),
            os_version: info.version().to_string(),
            os_name: info.os_type().to_string(),
        }
    }

    pub fn is_supported(&self) -> bool {
        self.platform.is_some() && self.arch.is_some()
    }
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
    fn expands_arch_placeholder() {
        assert_eq!(
            expand_url("https://x.example/ChatGPT-{arch}.msix", Arch::Arm64),
            "https://x.example/ChatGPT-arm64.msix"
        );
    }
}
