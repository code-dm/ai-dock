//! 工具清单（Recipe）数据模型。
//!
//! 一个 Recipe 描述一个 AI 工具在每个平台上：从哪里下载（[`Source`]）、怎么安装（[`Method`]）、
//! 怎么确认下载内容可信（[`Verify`]）、怎么判断已安装（[`Detect`]）。
//! `recipes/*.yaml` 是这些数据的唯一来源，`schemas/recipe.schema.json` 由这里的类型生成。

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// 一个 AI 工具的安装清单。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Recipe {
    /// 唯一标识，小写字母、数字和连字符，例如 `claude-code`。
    pub id: String,
    /// 展示名称。
    pub name: String,
    /// 一句话介绍，面向普通用户。
    pub description: String,
    pub category: Category,
    /// 官网地址。
    pub homepage: String,
    /// 展示在卡片上的提示，例如"需当地网络与服务可用"。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
    pub platforms: Platforms,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum Category {
    /// 对话助手（ChatGPT、豆包、Kimi…）。
    Chat,
    /// 办公助手（WorkBuddy…）。
    Office,
    /// 编程工具（Trae、Claude Code、Codex…）。
    Coding,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum Dependency {
    /// AIDock 管理的私有 Node.js 运行时（不会改动系统里已有的 Node）。
    Node,
    /// Git，仅对 Windows 有效。系统里没有时安装 AIDock 私有的 Git for Windows。
    /// 属于推荐依赖：装不上时只提示，不中断安装。
    Git,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Platforms {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub macos: Option<PlatformRecipe>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub windows: Option<PlatformRecipe>,
}

/// 当前支持的平台。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum Platform {
    Macos,
    Windows,
}

impl Platform {
    pub fn as_str(self) -> &'static str {
        match self {
            Platform::Macos => "macos",
            Platform::Windows => "windows",
        }
    }
}

impl Platforms {
    pub fn get(&self, platform: Platform) -> Option<&PlatformRecipe> {
        match platform {
            Platform::Macos => self.macos.as_ref(),
            Platform::Windows => self.windows.as_ref(),
        }
    }

    pub fn iter(&self) -> impl Iterator<Item = (Platform, &PlatformRecipe)> {
        [
            (Platform::Macos, self.macos.as_ref()),
            (Platform::Windows, self.windows.as_ref()),
        ]
        .into_iter()
        .filter_map(|(p, r)| r.map(|r| (p, r)))
    }
}

/// 某个工具在某个平台上的安装方式。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PlatformRecipe {
    pub source: Source,
    pub method: Method,
    /// 最低系统版本，例如 `13.0`、`10.0.19041`。下载前检查，避免白下载几百 MB。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_os: Option<String>,
    /// x64（Intel）的最低系统版本，与 `min_os` 不同时填写。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub x64_min_os: Option<String>,
    /// 该平台上依赖的运行时或工具（目前支持 `node`、`git`），由 AIDock 先行安装。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub depends: Vec<Dependency>,
    #[serde(default)]
    pub verify: Verify,
    pub detect: Detect,
}

/// 下载来源。URL 中的 `{arch}` 会被替换为 `x64` 或 `arm64`。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "kebab-case", deny_unknown_fields)]
pub enum Source {
    /// 厂商官方下载链接（固定版本链接或 latest 链接）。
    Direct {
        url: String,
        /// x64（Intel）专用链接，用于两种架构的文件名没有统一规律、`{arch}` 表达不了的情况；
        /// 不填则都用 `url`。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        x64_url: Option<String>,
    },
    /// 厂商官方的版本接口（返回 JSON），从中取出最新安装包的地址。
    /// 用于下载链接带版本号、没有固定 latest 链接的工具。
    Api {
        url: String,
        /// 下载地址在 JSON 中的位置（JSON Pointer），例如 `/data/url`。
        url_pointer: String,
        /// x64（Intel）的下载地址位置；不填则都用 `url_pointer`。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        x64_url_pointer: Option<String>,
        /// 版本号的位置。填写后，已安装的版本不低于它时不会重新下载。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        version_pointer: Option<String>,
        /// 安装包 SHA-256 的位置，用来发现下载损坏；是否可信仍以厂商签名为准。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sha256_pointer: Option<String>,
    },
    /// 厂商的版本接口只给出版本号，下载地址按固定规则拼成。
    /// 下载地址中的 `{version}` 会替换为接口返回的版本号。
    Versioned {
        /// 版本接口（返回 JSON）。
        version_url: String,
        /// 版本号在 JSON 中的位置（JSON Pointer）。
        version_pointer: String,
        url: String,
        /// x64（Intel）专用链接；不填则都用 `url`。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        x64_url: Option<String>,
    },
    /// 微软商店：通过 displaycatalog + SFS 接口获取官方 MSIX；
    /// 若提供 `fallback_direct`，会与厂商 CDN 比较版本取较新者。
    MsStore {
        product_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        fallback_direct: Option<String>,
    },
    /// npm 包，安装到 AIDock 私有的全局目录。
    Npm {
        package: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        version: Option<String>,
    },
    /// 厂商官方安装脚本。
    Script { url: String },
    /// 只有网页版，创建桌面快捷方式。
    Web { url: String },
}

/// 安装方式。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "kebab-case", deny_unknown_fields)]
pub enum Method {
    /// macOS：挂载 dmg 并拷贝其中的 `.app`。
    Dmg {
        /// dmg 内的应用名，例如 `ChatGPT.app`。
        app: String,
        /// 应用不在 dmg 根目录时，它所在的目录。例如 Kimi 的 dmg 里是一个安装器，
        /// 真正的应用在 `Kimi Installer.app/Contents/Helpers`。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        folder: Option<String>,
    },
    /// macOS：解压 zip 并拷贝其中的 `.app`。
    Zip { app: String },
    /// macOS：系统安装器安装 pkg（会弹出系统的管理员授权窗口）。
    Pkg,
    /// Windows：运行 exe 安装程序。
    Exe {
        /// 静默安装参数，例如 `["/S"]`。
        #[serde(default)]
        silent_args: Vec<String>,
        /// 静默卸载参数。只在应用没有登记静默卸载命令（QuietUninstallString）时需要。
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        uninstall_args: Vec<String>,
    },
    /// Windows：`msiexec /i`，只显示进度条。
    Msi,
    /// Windows：`Add-AppxPackage`，按当前用户安装。
    Msix,
    /// `npm install -g`（配合 [`Source::Npm`]）。
    Npm,
    /// 运行官方脚本（配合 [`Source::Script`]）。
    Script,
    /// 创建网页快捷方式（配合 [`Source::Web`]）。
    Shortcut,
}

impl Method {
    /// 该安装方式能用于哪个平台；`None` 表示两个平台都可以。
    pub fn platform(&self) -> Option<Platform> {
        match self {
            Method::Dmg { .. } | Method::Zip { .. } | Method::Pkg => Some(Platform::Macos),
            Method::Exe { .. } | Method::Msi | Method::Msix => Some(Platform::Windows),
            Method::Npm | Method::Script | Method::Shortcut => None,
        }
    }

    /// 安装的是否为需要下载的二进制安装包（需要签名或哈希校验）。
    pub fn installs_binary(&self) -> bool {
        !matches!(self, Method::Npm | Method::Shortcut)
    }
}

/// 下载内容的可信校验。厂商签名是主要依据；
/// `sha256` 只在链接带固定版本号时填写。
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Verify {
    /// macOS：期望的 Apple Developer Team ID。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub apple_team_id: Option<String>,
    /// Windows：期望的 Authenticode 签名信息。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub authenticode: Option<Authenticode>,
    /// Windows MSIX：期望的包身份。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub msix_identity: Option<MsixIdentity>,
    /// 固定版本链接对应的 SHA-256（小写十六进制）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
}

impl Verify {
    pub fn has_vendor_signature(&self) -> bool {
        self.apple_team_id.is_some() || self.authenticode.is_some()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Authenticode {
    /// 证书 Subject 必须包含的文本，例如 `CN=OpenAI`。
    pub subject_contains: String,
    /// 证书 Issuer 必须包含的文本（可选）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub issuer_contains: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MsixIdentity {
    /// `AppxManifest.xml` 中 `Identity/@Name`。
    pub name: String,
    /// `AppxManifest.xml` 中 `Identity/@Publisher`（可选）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub publisher: Option<String>,
}

/// 判断是否已安装。至少填写一项；填写多项时任一命中即视为已安装。
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Detect {
    /// macOS：应用的 bundle id。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bundle_id: Option<String>,
    /// 应用或可执行文件路径，支持 `~` 和 `%LOCALAPPDATA%` 等变量。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// Windows：`Get-AppxPackage` 的包名。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub appx_name: Option<String>,
    /// Windows：“已安装的应用”里的名称（注册表 Uninstall 键的 DisplayName）。
    /// 允许后面多出版本号或括号说明：`Kimi` 能匹配 `Kimi 3.2.35`，不匹配 `Kimi Code`。
    /// 与子键名相同也算匹配，名称随系统语言变化时仍能找到。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub registry_display_name: Option<String>,
    /// 命令行工具：在 AIDock 的 bin 目录中能运行的命令，例如 `claude --version`。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
}

impl Detect {
    pub fn is_empty(&self) -> bool {
        self.bundle_id.is_none()
            && self.path.is_none()
            && self.appx_name.is_none()
            && self.registry_display_name.is_none()
            && self.command.is_none()
    }
}
