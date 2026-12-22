//! 清单解析与校验。
//!
//! serde 负责结构层面的约束（字段名、类型、未知字段）；这里补充语义层面的规则，
//! 例如"Windows 上的二进制安装包必须声明 Authenticode 发布者或 sha256"。

use std::collections::HashSet;
use std::fmt;

use aidock_types::{Dependency, Method, Platform, PlatformRecipe, Recipe, Source};

/// 一条校验问题，`path` 指向出问题的字段，例如 `platforms.windows.verify`。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Issue {
    pub path: String,
    pub message: String,
}

impl fmt::Display for Issue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.path, self.message)
    }
}

#[derive(Debug, thiserror::Error)]
pub enum RecipeError {
    #[error("清单格式错误：{0}")]
    Parse(String),
    #[error("清单 `{id}` 校验失败：\n{}", format_issues(.issues))]
    Invalid { id: String, issues: Vec<Issue> },
}

fn format_issues(issues: &[Issue]) -> String {
    issues
        .iter()
        .map(|i| format!("  - {i}"))
        .collect::<Vec<_>>()
        .join("\n")
}

/// 解析 YAML 并校验。
pub fn parse_yaml(text: &str) -> Result<Recipe, RecipeError> {
    let recipe: Recipe =
        serde_yaml_ng::from_str(text).map_err(|e| RecipeError::Parse(e.to_string()))?;
    validate(&recipe)?;
    Ok(recipe)
}

/// 校验单个清单，返回全部问题而不是第一个。
pub fn validate(recipe: &Recipe) -> Result<(), RecipeError> {
    let mut issues = Vec::new();
    let mut push = |path: &str, message: String| {
        issues.push(Issue {
            path: path.to_string(),
            message,
        })
    };

    if !is_kebab_id(&recipe.id) {
        push(
            "id",
            "只能包含小写字母、数字和连字符，且不能以连字符开头或结尾".into(),
        );
    }
    if recipe.name.trim().is_empty() {
        push("name", "不能为空".into());
    }
    if recipe.description.trim().is_empty() {
        push("description", "不能为空".into());
    }
    if let Err(m) = check_url(&recipe.homepage, false) {
        push("homepage", m);
    }

    let mut any_platform = false;
    for (platform, pr) in recipe.platforms.iter() {
        any_platform = true;
        let base = format!("platforms.{}", platform.as_str());
        for (path, message) in validate_platform(platform, pr) {
            push(&format!("{base}.{path}"), message);
        }
    }
    if !any_platform {
        push("platforms", "至少要提供 macos 或 windows 其中之一".into());
    }

    if issues.is_empty() {
        Ok(())
    } else {
        Err(RecipeError::Invalid {
            id: recipe.id.clone(),
            issues,
        })
    }
}

fn validate_platform(platform: Platform, pr: &PlatformRecipe) -> Vec<(&'static str, String)> {
    let mut out = Vec::new();
    let depends = &pr.depends;

    let mut seen = HashSet::new();
    for dep in depends {
        if !seen.insert(dep) {
            out.push(("depends", format!("重复的依赖 `{dep:?}`")));
        }
    }

    // 安装方式与平台匹配
    if let Some(p) = pr.method.platform()
        && p != platform
    {
        out.push(("method", format!("该安装方式只能用于 {}", p.as_str())));
    }

    // 来源与安装方式匹配
    let pairing_ok = match (&pr.source, &pr.method) {
        (Source::Direct { .. } | Source::Api { .. } | Source::Versioned { .. }, m) => {
            m.installs_binary() && !matches!(m, Method::Script)
        }
        (Source::MsStore { .. }, Method::Msix) => true,
        (Source::Npm { .. }, Method::Npm) => true,
        (Source::Script { .. }, Method::Script) => true,
        (Source::Web { .. }, Method::Shortcut) => true,
        _ => false,
    };
    if !pairing_ok {
        out.push(("method", "来源类型与安装方式不匹配".into()));
    }

    // 来源字段
    match &pr.source {
        Source::Direct { url, x64_url } => {
            if let Err(m) = check_url(url, true) {
                out.push(("source.url", m));
            }
            if let Some(Err(m)) = x64_url.as_ref().map(|u| check_url(u, true)) {
                out.push(("source.x64_url", m));
            }
        }
        Source::Api {
            url,
            url_pointer,
            x64_url_pointer,
            version_pointer,
            sha256_pointer,
        } => {
            if let Err(m) = check_url(url, true) {
                out.push(("source.url", m));
            }
            for (path, p) in [
                ("source.url_pointer", Some(url_pointer)),
                ("source.x64_url_pointer", x64_url_pointer.as_ref()),
                ("source.version_pointer", version_pointer.as_ref()),
                ("source.sha256_pointer", sha256_pointer.as_ref()),
            ] {
                if p.is_some_and(|p| !p.starts_with('/')) {
                    out.push((path, "应为 `/data/url` 这样的 JSON Pointer".into()));
                }
            }
        }
        Source::Versioned {
            version_url,
            version_pointer,
            url,
            x64_url,
        } => {
            if let Err(m) = check_url(version_url, true) {
                out.push(("source.version_url", m));
            }
            if !version_pointer.starts_with('/') {
                out.push((
                    "source.version_pointer",
                    "应为 `/data/version` 这样的 JSON Pointer".into(),
                ));
            }
            for (path, u) in [
                ("source.url", Some(url)),
                ("source.x64_url", x64_url.as_ref()),
            ] {
                let Some(u) = u else { continue };
                // 版本号只能出现在路径里，不能影响访问哪个网站
                if let Err(m) = check_url(&u.replace("{version}", "1.0"), true) {
                    out.push((path, m));
                } else if !u.contains("{version}")
                    || u.split('/').nth(2).is_some_and(|h| h.contains('{'))
                {
                    out.push((path, "路径中应包含 `{version}`".into()));
                }
            }
        }
        Source::Script { url } | Source::Web { url } => {
            if let Err(m) = check_url(url, true) {
                out.push(("source.url", m));
            }
        }
        Source::MsStore {
            product_id,
            fallback_direct,
        } => {
            if platform != Platform::Windows {
                out.push(("source", "微软商店来源只能用于 windows".into()));
            }
            if !(product_id.len() == 12 && product_id.chars().all(|c| c.is_ascii_alphanumeric())) {
                out.push((
                    "source.product_id",
                    "应为 12 位字母数字的商店 ProductId".into(),
                ));
            }
            if let Some(url) = fallback_direct
                && let Err(m) = check_url(url, true)
            {
                out.push(("source.fallback_direct", m));
            }
        }
        Source::Npm { package, version } => {
            if !crate::npm::valid_package_name(package) {
                out.push(("source.package", "npm 包名无效".into()));
            }
            if version
                .as_deref()
                .is_some_and(|v| !crate::npm::valid_version(v))
            {
                out.push(("source.version", "npm 版本无效".into()));
            }
            if !depends.contains(&Dependency::Node) {
                out.push(("depends", "npm 来源必须声明依赖 node".into()));
            }
            if pr.detect.command.is_none() {
                out.push(("detect.command", "npm 来源必须提供检测命令".into()));
            }
        }
    }

    // 可信校验：厂商签名为主，sha256 为辅
    let v = &pr.verify;
    if let Some(h) = &v.sha256
        && !is_sha256_hex(h)
    {
        out.push(("verify.sha256", "应为 64 位小写十六进制".into()));
    }
    if let Some(team) = &v.apple_team_id {
        if platform != Platform::Macos {
            out.push(("verify.apple_team_id", "只能用于 macos".into()));
        }
        if !(team.len() == 10
            && team
                .chars()
                .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit()))
        {
            out.push(("verify.apple_team_id", "应为 10 位大写字母数字".into()));
        }
    }
    if let Some(a) = &v.authenticode {
        if platform != Platform::Windows {
            out.push(("verify.authenticode", "只能用于 windows".into()));
        }
        if a.subject_contains.trim().is_empty() {
            out.push(("verify.authenticode.subject_contains", "不能为空".into()));
        }
    }
    if v.msix_identity.is_some() && !matches!(pr.method, Method::Msix) {
        out.push(("verify.msix_identity", "只能用于 msix 安装方式".into()));
    }
    match &pr.method {
        Method::Script => {
            // 脚本没有代码签名，只能固定版本并校验哈希。
            if v.sha256.is_none() {
                out.push(("verify.sha256", "脚本安装必须提供 sha256".into()));
            }
        }
        Method::Msix => {
            if v.authenticode.is_none() {
                out.push((
                    "verify.authenticode",
                    "msix 必须校验 Authenticode 签名".into(),
                ));
            }
            if v.msix_identity.is_none() {
                out.push(("verify.msix_identity", "msix 必须校验包身份".into()));
            }
        }
        m if m.installs_binary() && !v.has_vendor_signature() && v.sha256.is_none() => {
            out.push((
                "verify",
                "二进制安装包必须提供厂商签名校验（apple_team_id / authenticode）或 sha256".into(),
            ));
        }
        _ => {}
    }

    if let Method::Dmg { app, .. } | Method::Zip { app } = &pr.method
        && (!app.ends_with(".app") || app.starts_with('.') || app.contains(['/', '\\', ':']))
    {
        out.push(("method.app", "应为 `名称.app`，不能包含路径".into()));
    }
    if let Method::Dmg {
        folder: Some(f), ..
    } = &pr.method
        && (f.contains(['\\', ':'])
            || f.split('/')
                .any(|seg| seg.is_empty() || seg == "." || seg == ".."))
    {
        out.push(("method.folder", "应为安装包内的相对路径".into()));
    }
    if let Method::Exe {
        silent_args,
        uninstall_args,
    } = &pr.method
    {
        for (path, args) in [
            ("method.silent_args", silent_args),
            ("method.uninstall_args", uninstall_args),
        ] {
            if args.iter().any(|a| a.is_empty() || a.contains('"')) {
                out.push((path, "参数不能为空，也不能包含引号".into()));
            }
        }
    }
    if matches!(pr.method, Method::Exe { .. } | Method::Msi) {
        if v.authenticode.is_none() {
            out.push((
                "verify.authenticode",
                "exe / msi 必须校验 Authenticode 签名".into(),
            ));
        }
        if pr.detect.registry_display_name.is_none() {
            out.push((
                "detect.registry_display_name",
                "exe / msi 必须提供“已安装的应用”中的名称".into(),
            ));
        }
    }
    if matches!(
        pr.method,
        Method::Dmg { .. } | Method::Zip { .. } | Method::Pkg
    ) {
        if v.apple_team_id.is_none() {
            out.push((
                "verify.apple_team_id",
                "macOS 应用必须校验 Apple Team ID".into(),
            ));
        }
        if pr.detect.bundle_id.is_none() {
            out.push(("detect.bundle_id", "macOS 应用必须提供 bundle_id".into()));
        }
    }
    for (path, v) in [("min_os", &pr.min_os), ("x64_min_os", &pr.x64_min_os)] {
        if v.as_deref()
            .is_some_and(|v| crate::msix::parse_version(v).is_none())
        {
            out.push((path, "应为 13.0 这样的版本号".into()));
        }
    }

    // 安装检测
    let d = &pr.detect;
    if d.is_empty() {
        out.push(("detect", "至少提供一种检测方式".into()));
    }
    if platform == Platform::Windows && d.bundle_id.is_some() {
        out.push(("detect.bundle_id", "只能用于 macos".into()));
    }
    if platform == Platform::Macos && (d.appx_name.is_some() || d.registry_display_name.is_some()) {
        out.push((
            "detect",
            "appx_name / registry_display_name 只能用于 windows".into(),
        ));
    }
    if matches!(pr.method, Method::Msix) && d.appx_name.is_none() {
        out.push(("detect.appx_name", "msix 安装方式必须提供 appx_name".into()));
    }

    out
}

/// id 规则：`^[a-z0-9]+(-[a-z0-9]+)*$`。
fn is_kebab_id(id: &str) -> bool {
    !id.is_empty()
        && id.split('-').all(|part| {
            !part.is_empty()
                && part
                    .chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        })
}

fn is_sha256_hex(s: &str) -> bool {
    s.len() == 64 && s.chars().all(|c| matches!(c, '0'..='9' | 'a'..='f'))
}

/// 只允许 https；下载链接中只允许 `{arch}` 这一个占位符。
fn check_url(raw: &str, allow_arch: bool) -> Result<(), String> {
    let probe = if allow_arch {
        raw.replace("{arch}", "x64")
    } else {
        raw.to_string()
    };
    if probe.contains('{') || probe.contains('}') {
        return Err("只支持 `{arch}` 占位符".into());
    }
    let url = url::Url::parse(&probe).map_err(|e| format!("不是有效的 URL：{e}"))?;
    if url.scheme() != "https" {
        return Err("必须使用 https".into());
    }
    if url.host_str().is_none_or(str::is_empty) {
        return Err("缺少主机名".into());
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err("URL 中不能包含账号密码".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const CHATGPT: &str = r#"
id: chatgpt
name: ChatGPT
description: OpenAI 的 AI 助手
category: chat
homepage: https://chatgpt.com
notes: 需当地网络与服务可用
platforms:
  windows:
    source:
      type: ms-store
      product_id: 9PLM9XGG6VKS
      fallback_direct: https://persistent.oaistatic.com/codex-app-prod/ChatGPT-{arch}.msix
    method: { type: msix }
    verify:
      authenticode:
        subject_contains: CN=50BDFD77-8903-4850-9FFE-6E8522F64D5B
        issuer_contains: O=Microsoft Corporation
      msix_identity: { name: OpenAI.Codex }
    detect: { appx_name: OpenAI.Codex }
"#;

    fn messages(err: RecipeError) -> Vec<String> {
        match err {
            RecipeError::Invalid { issues, .. } => {
                issues.into_iter().map(|i| i.to_string()).collect()
            }
            other => panic!("expected Invalid, got {other}"),
        }
    }

    #[test]
    fn accepts_valid_msix_recipe() {
        let r = parse_yaml(CHATGPT).unwrap();
        assert_eq!(r.id, "chatgpt");
        assert!(r.platforms.windows.is_some());
    }

    #[test]
    fn rejects_unknown_fields() {
        let text = CHATGPT.replace("notes:", "nots:");
        assert!(matches!(parse_yaml(&text), Err(RecipeError::Parse(_))));
    }

    #[test]
    fn dmg_requires_team_bundle_id_and_plain_app_name() {
        let good = include_str!("../../../recipes/chatgpt.yaml");
        assert!(parse_yaml(good).is_ok());
        for (from, to, field) in [
            (
                "      apple_team_id: 2DC432GLL2\n",
                "      sha256: null\n",
                "verify.apple_team_id",
            ),
            (
                "      bundle_id: com.openai.codex\n",
                "      path: /Applications/ChatGPT.app\n",
                "detect.bundle_id",
            ),
            ("app: ChatGPT.app", "app: ../ChatGPT.app", "method.app"),
            ("app: ChatGPT.app", "app: ChatGPT", "method.app"),
            ("min_os: \"13.0\"", "min_os: Ventura", "min_os"),
            ("x64_url: https:", "x64_url: http:", "source.x64_url"),
        ] {
            assert!(good.contains(from), "{from}");
            let err = parse_yaml(&good.replace(from, to)).unwrap_err().to_string();
            assert!(
                err.contains(&format!("platforms.macos.{field}")),
                "{to}: {err}"
            );
        }
    }

    #[test]
    fn exe_requires_signature_name_and_safe_args() {
        let good = include_str!("../../../recipes/kimi.yaml");
        parse_yaml(good).unwrap();
        for (from, to, field) in [
            (
                "silent_args: [\"/S\"]",
                "silent_args: ['\"']",
                "windows.method.silent_args",
            ),
            (
                "registry_display_name: Kimi",
                "path: C:/Kimi",
                "windows.detect.registry_display_name",
            ),
            (
                "folder: Kimi Installer.app/Contents/Helpers",
                "folder: ../Helpers",
                "macos.method.folder",
            ),
            ("x64_min_os: \"15.0\"", "x64_min_os: x", "macos.x64_min_os"),
        ] {
            assert!(good.contains(from), "{from}");
            let err = parse_yaml(&good.replace(from, to)).unwrap_err().to_string();
            assert!(err.contains(&format!("platforms.{field}")), "{to}: {err}");
        }
        let versioned = include_str!("../../../recipes/doubao.yaml");
        parse_yaml(versioned).unwrap();
        for (from, to) in [
            ("Doubao_universal_{version}.dmg", "a.dmg"),
            ("https://lf-flow-web-cdn", "https://{version}.lf"),
        ] {
            let text = versioned.replace("doubao_pc/{version}/", "doubao_pc/");
            let err = parse_yaml(&text.replace(from, to)).unwrap_err().to_string();
            assert!(err.contains("platforms.macos.source.url"), "{to}: {err}");
        }

        let api = include_str!("../../../recipes/workbuddy.yaml");
        parse_yaml(api).unwrap();
        let err = parse_yaml(&api.replace("url_pointer: /url", "url_pointer: url"));
        assert!(err.unwrap_err().to_string().contains("source.url_pointer"));
    }

    #[test]
    fn msix_requires_signature_and_identity() {
        let text = CHATGPT
            .replace(
                "      authenticode:\n        subject_contains: CN=50BDFD77-8903-4850-9FFE-6E8522F64D5B\n        issuer_contains: O=Microsoft Corporation\n",
                "",
            )
            .replace("      msix_identity: { name: OpenAI.Codex }\n", "");
        let msgs = messages(parse_yaml(&text).unwrap_err());
        assert!(
            msgs.iter().any(|m| m.contains("verify.authenticode")),
            "{msgs:?}"
        );
        assert!(
            msgs.iter().any(|m| m.contains("verify.msix_identity")),
            "{msgs:?}"
        );
    }

    #[test]
    fn rejects_http_and_unknown_placeholders() {
        let text = CHATGPT.replace(
            "https://persistent.oaistatic.com/codex-app-prod/ChatGPT-{arch}.msix",
            "http://example.com/{version}.msix",
        );
        let msgs = messages(parse_yaml(&text).unwrap_err());
        assert!(
            msgs.iter().any(|m| m.contains("source.fallback_direct")),
            "{msgs:?}"
        );
    }

    #[test]
    fn rejects_method_on_wrong_platform() {
        let text = r#"
id: demo
name: Demo
description: d
category: chat
homepage: https://example.com
platforms:
  macos:
    source: { type: direct, url: "https://example.com/a.msi" }
    method: { type: msi }
    verify: { sha256: "0000000000000000000000000000000000000000000000000000000000000000" }
    detect: { bundle_id: com.example.demo }
"#;
        let msgs = messages(parse_yaml(text).unwrap_err());
        assert!(
            msgs.iter().any(|m| m.contains("只能用于 windows")),
            "{msgs:?}"
        );
    }

    #[test]
    fn binary_without_any_verification_is_rejected() {
        let text = r#"
id: demo
name: Demo
description: d
category: chat
homepage: https://example.com
platforms:
  macos:
    source: { type: direct, url: "https://example.com/Demo.dmg" }
    method: { type: dmg, app: Demo.app }
    detect: { bundle_id: com.example.demo }
"#;
        let msgs = messages(parse_yaml(text).unwrap_err());
        assert!(msgs.iter().any(|m| m.contains("厂商签名")), "{msgs:?}");
    }

    #[test]
    fn npm_requires_node_and_command() {
        let text = r#"
id: demo-cli
name: Demo CLI
description: d
category: coding
homepage: https://example.com
platforms:
  macos:
    source: { type: npm, package: "@example/cli" }
    method: { type: npm }
    detect: { path: "~/.aidock/bin/demo" }
"#;
        let msgs = messages(parse_yaml(text).unwrap_err());
        assert!(msgs.iter().any(|m| m.contains("依赖 node")), "{msgs:?}");
        assert!(
            msgs.iter().any(|m| m.contains("detect.command")),
            "{msgs:?}"
        );
    }

    #[test]
    fn kebab_ids() {
        assert!(is_kebab_id("claude-code"));
        assert!(is_kebab_id("trae"));
        assert!(!is_kebab_id("-x"));
        assert!(!is_kebab_id("a--b"));
        assert!(!is_kebab_id("Claude"));
        assert!(!is_kebab_id(""));
    }
}
