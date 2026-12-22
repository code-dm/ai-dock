//! 生成官网（`apps/site` → `dist/site`）：填入版本号、下载地址和工具列表。
//!
//! 结果是纯静态文件，整体上传到官网域名的根目录即可。

use std::fs;
use std::path::Path;

use aidock_types::Recipe;
use anyhow::{Context, Result, bail};
use serde_json::Value;

use crate::release;

const SRC: &str = "apps/site";
const SUPPORT: &str = "apps/desktop/src/support.json";
/// 工具图标，和桌面应用共用。
const ICONS: &str = "recipes/icons";
const PAGES: [&str; 2] = ["index.html", "help/index.html"];
const ASSETS: [&str; 4] = ["style.css", "main.js", "icon.png", "app.png"];

pub struct Options<'a> {
    pub version: &'a str,
    /// 官网域名。安装包在 `https://dl.<域名>/aidock`，安装脚本在 `https://get.<域名>`。
    pub domain: &'a str,
    /// ICP 备案号；中国内地的网站必须在页面底部显示。
    pub icp: &'a str,
    /// 发布目录；给出时检查安装包是否齐全，并显示大小。
    pub release_dir: Option<&'a Path>,
}

pub fn build(o: &Options, recipes: &[Recipe], out: &Path) -> Result<()> {
    release::check_domain(o.domain)?;
    let vars = variables(o, recipes)?;
    for page in PAGES {
        let src = Path::new(SRC).join(page);
        let html =
            fs::read_to_string(&src).with_context(|| format!("无法读取 {}", src.display()))?;
        let dest = out.join(page);
        fs::create_dir_all(dest.parent().unwrap_or(out))?;
        fs::write(dest, render(&html, &vars).with_context(|| page)?)?;
    }
    let icons = out.join("tools");
    fs::create_dir_all(&icons)?;
    for r in recipes {
        let name = format!("{}.png", r.id);
        fs::copy(Path::new(ICONS).join(&name), icons.join(&name))
            .with_context(|| format!("缺少工具图标 {ICONS}/{name}"))?;
    }
    for f in ASSETS {
        fs::copy(Path::new(SRC).join(f), out.join(f)).with_context(|| format!("无法复制 {f}"))?;
    }
    if o.icp.is_empty() {
        println!("提示：没有填写 ICP 备案号，页面底部不会显示");
    }
    println!("✓ 官网已生成到 {}（版本 {}）", out.display(), o.version);
    Ok(())
}

type Vars = Vec<(&'static str, String)>;

fn variables(o: &Options, recipes: &[Recipe]) -> Result<Vars> {
    let base = format!("https://dl.{}/aidock", o.domain);
    let v = o.version;
    let (mac, win) = (release::dmg_name(v), release::win_setup_name(v));
    let size = |name: &str| -> Result<String> {
        let Some(dir) = o.release_dir else {
            return Ok(String::new());
        };
        let file = dir.join(format!("v{v}")).join(name);
        let len = fs::metadata(&file)
            .with_context(|| format!("缺少安装包 {}", file.display()))?
            .len();
        Ok(format!("，{} MB", len.div_ceil(1024 * 1024)))
    };
    let support = fs::read_to_string(SUPPORT).with_context(|| format!("无法读取 {SUPPORT}"))?;
    let icp = match escape(o.icp) {
        s if s.is_empty() => s,
        s => format!(r#"<a href="https://beian.miit.gov.cn/">{s}</a>"#),
    };
    Ok(vec![
        ("VERSION", escape(v)),
        ("MAC_SIZE", size(&mac)?),
        ("WIN_SIZE", size(&win)?),
        ("MAC_URL", escape(&format!("{base}/v{v}/{mac}"))),
        ("WIN_URL", escape(&format!("{base}/v{v}/{win}"))),
        ("GET_URL", format!("https://get.{}", o.domain)),
        ("ICP", icp),
        ("TOOLS", tools(recipes)),
        ("LOGOS", logos(recipes)),
        ("CONTACT", contact(&serde_json::from_str(&support)?)),
    ])
}

fn logo(r: &Recipe) -> String {
    let id = escape(&r.id);
    format!(r#"<img src="/tools/{id}.png" width="48" height="48" alt="">"#)
}

fn logos(recipes: &[Recipe]) -> String {
    let items: Vec<_> = recipes
        .iter()
        .map(|r| format!("      <li>{}</li>", logo(r)))
        .collect();
    items.join("\n")
}

fn tools(recipes: &[Recipe]) -> String {
    let mut out = Vec::new();
    for r in recipes {
        let only = match (&r.platforms.macos, &r.platforms.windows) {
            (Some(_), Some(_)) => None,
            (Some(_), None) => Some("只支持 macOS"),
            (None, Some(_)) => Some("只支持 Windows"),
            (None, None) => continue,
        };
        let notes: Vec<&str> = r.notes.as_deref().into_iter().chain(only).collect();
        let note = match notes.is_empty() {
            true => String::new(),
            false => format!(r#"<p class="note">{}</p>"#, escape(&notes.join("，"))),
        };
        out.push(format!(
            "      <li>{}<h3>{}</h3><p>{}</p>{note}</li>",
            logo(r),
            escape(&r.name),
            escape(&r.description)
        ));
    }
    out.join("\n")
}

/// 客服信息和桌面应用内置的一致；没有填写时整块不显示。
fn contact(v: &Value) -> String {
    let rows: String = [
        ("wechat", "客服微信"),
        ("phone", "客服电话"),
        ("hours", "服务时间"),
    ]
    .iter()
    .filter_map(|(key, label)| {
        let text = v["support"][key].as_str().filter(|s| !s.is_empty())?;
        Some(format!("<dt>{label}</dt><dd>{}</dd>", escape(text)))
    })
    .collect();
    match rows.is_empty() {
        true => rows,
        false => format!(r#"  <dl class="contact">{rows}</dl>"#),
    }
}

/// 替换 `{{名称}}`。写错名称时报错，不能把占位符发布出去。
fn render(html: &str, vars: &Vars) -> Result<String> {
    let mut out = String::with_capacity(html.len());
    let mut rest = html;
    while let Some((before, after)) = rest.split_once("{{") {
        let (name, tail) = after.split_once("}}").context("占位符没有写完整")?;
        let Some((_, value)) = vars.iter().find(|(n, _)| *n == name) else {
            bail!("不认识的占位符 {{{{{name}}}}}");
        };
        out.push_str(before);
        out.push_str(value);
        rest = tail;
    }
    out.push_str(rest);
    Ok(out)
}

fn escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn unknown_placeholders_are_rejected() {
        let vars = vec![("A", "1".to_string())];
        assert_eq!(render("x{{A}}y{{A}}", &vars).unwrap(), "x1y1");
        assert!(render("{{B}}", &vars).is_err());
        assert!(render("{{A", &vars).is_err());
    }

    #[test]
    fn contact_is_hidden_until_filled_in() {
        assert_eq!(contact(&json!({ "support": {} })), "");
        let html = contact(&json!({ "support": { "wechat": "a<b", "phone": "" } }));
        assert!(html.contains("a&lt;b") && !html.contains("客服电话"));
    }

    /// 用真实的页面和清单生成一遍，检查链接和内容。
    #[test]
    fn builds_the_real_site() {
        std::env::set_current_dir(crate::workspace_root()).unwrap();
        let recipes = crate::load_recipes().unwrap();
        let mut o = Options {
            version: "1.2.3",
            domain: "example.com",
            icp: "测试ICP备1号",
            release_dir: None,
        };
        let out = Path::new("target/site-test");
        build(&o, &recipes, out).unwrap();
        let home = fs::read_to_string(out.join("index.html")).unwrap();
        for s in [
            "https://dl.example.com/aidock/v1.2.3/AIDock_1.2.3_universal.dmg",
            "https://dl.example.com/aidock/v1.2.3/AIDock_1.2.3_x64-setup.exe",
            "curl -fsSL https://get.example.com/install.sh | sh",
            "irm https://get.example.com/install.ps1 | iex",
            "测试ICP备1号",
        ] {
            assert!(home.contains(s), "首页缺少 {s}");
        }
        assert_eq!(home.matches("<h3>").count(), recipes.len());
        for r in &recipes {
            let icon = format!("tools/{}.png", r.id);
            // 首屏一次，工具列表一次
            assert_eq!(home.matches(&format!("/{icon}")).count(), 2);
            assert!(out.join(&icon).is_file());
        }
        // 两种安装方式并列，两个系统都有
        assert_eq!(home.matches(r#"class="way""#).count(), 4);
        // 首页链接到的帮助小节都存在
        let help = fs::read_to_string(out.join("help/index.html")).unwrap();
        for id in home
            .split("/help/#")
            .skip(1)
            .filter_map(|s| s.split('"').next())
        {
            assert!(help.contains(&format!(r#"id="{id}""#)), "帮助页缺少 {id}");
        }

        // 安装包不齐时不能发布
        o.release_dir = Some(Path::new("target/no-such-dir"));
        assert!(build(&o, &recipes, out).is_err());
    }
}
