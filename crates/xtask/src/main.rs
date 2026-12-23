//! 开发与发布辅助工具：`cargo xtask <命令>`。
//!
//! * `schema [--check]`：由 aidock-types 生成 `schemas/recipe.schema.json`
//! * `recipes`：校验 `recipes/*.yaml` 并检查 id 与文件名一致
//! * `keygen --id <key_id>`：生成一对 ed25519 密钥（私钥写入 `.secrets/`，公钥写入 `keys/`）
//! * `catalog --version <n>`：组装并签名清单集合，私钥从环境变量 `AIDOCK_CATALOG_KEY` 读取
//! * `verify-catalog [文件]`：用 `keys/` 里的公钥检查签好的清单
//! * `watch`：巡检每个工具的版本接口和下载地址
//! * `sidecar [--target <triple>]`：构建内置到桌面应用里的 `aidock` 命令
//! * `release-manifest`：为发布目录生成 `.sha256`、`LATEST`、`latest.json`
//! * `site`：生成官网到 `dist/site`
//! * `scripts`：生成发布用的安装脚本到 `dist/scripts`

mod release;
mod site;
mod watch;

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use aidock_core::catalog::{self, Verified};
use aidock_core::recipe;
use aidock_types::{Recipe, SignedCatalog};
use anyhow::{Context, Result, bail, ensure};
use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;
use clap::{Parser, Subcommand};
use ed25519_dalek::SigningKey;

const SCHEMA_PATH: &str = "schemas/recipe.schema.json";
const RECIPES_DIR: &str = "recipes";

#[derive(Parser)]
#[command(name = "xtask")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// 生成清单 JSON Schema
    Schema {
        /// 只检查文件是否最新，不写入（用于 CI）
        #[arg(long)]
        check: bool,
    },
    /// 校验全部清单
    Recipes,
    /// 生成签名密钥对
    Keygen {
        #[arg(long)]
        id: String,
    },
    /// 组装并签名清单集合
    Catalog {
        /// 发布序号，不能小于上一次发布。正式发布用 `git rev-list --count HEAD`
        #[arg(long)]
        version: u64,
        /// 签名公钥标识，对应 keys/<id>.pub；不填则找出与私钥匹配的那个
        #[arg(long)]
        key_id: Option<String>,
        /// 有效期（天）
        #[arg(long, default_value_t = 30)]
        ttl_days: i64,
        #[arg(long, default_value = "dist/catalog.json")]
        out: PathBuf,
    },
    /// 用 keys/ 里的公钥检查签好的清单
    VerifyCatalog {
        #[arg(default_value = "dist/catalog.json")]
        file: PathBuf,
    },
    /// 巡检每个工具的版本接口和下载地址能否访问
    Watch {
        /// 同时检查已发布的清单能否验签、是否快要过期
        #[arg(long)]
        catalog_url: Option<String>,
    },
    /// 构建内置到桌面应用的 aidock 命令（Tauri externalBin）
    Sidecar {
        /// 目标平台，例如 universal-apple-darwin、x86_64-pc-windows-msvc；默认本机
        #[arg(long)]
        target: Option<String>,
    },
    /// 生成发布目录中的 .sha256、LATEST、latest.json
    ReleaseManifest {
        /// 发布目录（其中应有 v<版本>/ 子目录）
        #[arg(long, default_value = "dist/release")]
        dir: PathBuf,
        #[arg(long)]
        version: String,
        /// 发布目录对应的下载地址，例如 https://dl.example.com/aidock
        #[arg(long)]
        base_url: String,
        /// 更新说明
        #[arg(long)]
        notes: Option<String>,
    },
    /// 生成官网
    Site {
        #[arg(long)]
        version: String,
        /// 官网域名；安装包在 dl.<域名>，安装脚本在 get.<域名>
        #[arg(long)]
        domain: String,
        /// ICP 备案号，显示在页面底部
        #[arg(long, default_value = "")]
        icp: String,
        /// 发布目录；给出时检查安装包是否齐全，并在页面上显示大小
        #[arg(long)]
        release_dir: Option<PathBuf>,
        #[arg(long, default_value = "dist/site")]
        out: PathBuf,
    },
    /// 生成发布用的安装脚本：填入域名和签名信息
    Scripts {
        #[arg(long)]
        domain: String,
        /// Apple Team ID；没有时 install.sh 拒绝安装（除非加 --unsigned）
        #[arg(long, default_value = "")]
        team_id: String,
        /// Windows 证书 Subject 中能识别我方的部分；没有时 install.ps1 拒绝安装（除非加 --unsigned）
        #[arg(long, default_value = "")]
        subject: String,
        /// 没有证书也允许发布：缺少签名信息的脚本只核对 SHA-256
        #[arg(long)]
        unsigned: bool,
        #[arg(long, default_value = "dist/scripts")]
        out: PathBuf,
    },
}

fn main() -> Result<()> {
    std::env::set_current_dir(workspace_root())?;
    match Cli::parse().command {
        Command::Schema { check } => schema(check),
        Command::Recipes => {
            let recipes = load_recipes()?;
            println!("✓ {} 个清单校验通过", recipes.len());
            Ok(())
        }
        Command::Keygen { id } => keygen(&id),
        Command::Catalog {
            version,
            key_id,
            ttl_days,
            out,
        } => build_catalog(version, key_id, ttl_days, &out),
        Command::VerifyCatalog { file } => verify_catalog(&file),
        Command::Watch { catalog_url } => watch::run(&load_recipes()?, catalog_url.as_deref()),
        Command::Sidecar { target } => release::sidecar(target),
        Command::ReleaseManifest {
            dir,
            version,
            base_url,
            notes,
        } => release::manifest(&dir, &version, &base_url, notes.as_deref()),
        Command::Site {
            version,
            domain,
            icp,
            release_dir,
            out,
        } => {
            let options = site::Options {
                version: &version,
                domain: &domain,
                icp: icp.trim(),
                release_dir: release_dir.as_deref(),
            };
            site::build(&options, &load_recipes()?, &out)
        }
        Command::Scripts {
            domain,
            team_id,
            subject,
            unsigned,
            out,
        } => {
            let or_none = |v: String| match v.is_empty() && unsigned {
                true => release::UNSIGNED.to_string(),
                false => v,
            };
            release::scripts(&domain, &or_none(team_id), &or_none(subject), &out)
        }
    }
}

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .expect("xtask 位于 crates/xtask")
        .to_path_buf()
}

fn schema(check: bool) -> Result<()> {
    let schema = schemars::schema_for!(Recipe);
    let text = serde_json::to_string_pretty(&schema)? + "\n";
    if check {
        let current = fs::read_to_string(SCHEMA_PATH).unwrap_or_default();
        ensure!(
            current == text,
            "{SCHEMA_PATH} 不是最新的，请运行 `cargo xtask schema` 后提交"
        );
        println!("✓ {SCHEMA_PATH} 已是最新");
    } else {
        fs::write(SCHEMA_PATH, text)?;
        println!("已写入 {SCHEMA_PATH}");
    }
    Ok(())
}

fn load_recipes() -> Result<Vec<Recipe>> {
    let mut paths: Vec<_> = fs::read_dir(RECIPES_DIR)?
        .map(|e| e.map(|e| e.path()))
        .collect::<Result<_, _>>()?;
    paths.retain(|p| p.extension().is_some_and(|e| e == "yaml"));
    paths.sort();

    let mut recipes = Vec::new();
    let mut errors = Vec::new();
    for path in &paths {
        let text = fs::read_to_string(path)?;
        match recipe::parse_yaml(&text) {
            Ok(r) => {
                let stem = path.file_stem().unwrap_or_default().to_string_lossy();
                if stem != r.id {
                    errors.push(format!("{}：文件名应为 {}.yaml", path.display(), r.id));
                }
                recipes.push(r);
            }
            Err(e) => errors.push(format!("{}：{e}", path.display())),
        }
    }
    if !errors.is_empty() {
        bail!("清单校验失败：\n{}", errors.join("\n"));
    }
    Ok(recipes)
}

fn keygen(id: &str) -> Result<()> {
    ensure!(
        id.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_'),
        "key id 只能包含字母、数字、- 和 _"
    );
    let secret_path = PathBuf::from(format!(".secrets/{id}.key"));
    let public_path = PathBuf::from(format!("keys/{id}.pub"));
    ensure!(
        !secret_path.exists() && !public_path.exists(),
        "密钥 `{id}` 已存在，不会覆盖"
    );

    let mut seed = [0u8; 32];
    getrandom::fill(&mut seed).context("无法获取系统随机数")?;
    let key = SigningKey::from_bytes(&seed);

    fs::create_dir_all(".secrets")?;
    fs::create_dir_all("keys")?;
    write_secret(&secret_path, &(B64.encode(seed) + "\n"))?;
    fs::write(&public_path, catalog::public_key_base64(&key) + "\n")?;
    println!(
        "私钥：{}（不要提交，不要上传到服务器）",
        secret_path.display()
    );
    println!("公钥：{}", public_path.display());
    Ok(())
}

#[cfg(unix)]
fn write_secret(path: &Path, content: &str) -> Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let mut f = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)?;
    f.write_all(content.as_bytes())?;
    Ok(())
}

#[cfg(not(unix))]
fn write_secret(path: &Path, content: &str) -> Result<()> {
    use std::io::Write;
    let mut f = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)?;
    f.write_all(content.as_bytes())?;
    Ok(())
}

fn build_catalog(version: u64, key_id: Option<String>, ttl_days: i64, out: &Path) -> Result<()> {
    ensure!((1..=90).contains(&ttl_days), "有效期应在 1 到 90 天之间");
    let secret = std::env::var("AIDOCK_CATALOG_KEY")
        .context("请通过环境变量 AIDOCK_CATALOG_KEY 提供签名私钥（base64）")?;
    let key = catalog::signing_key_from_base64(&secret)?;

    // 防止用错密钥：私钥必须与仓库里登记的某个公钥一致。
    let public = catalog::public_key_base64(&key);
    let key_id = registered_keys()?
        .into_iter()
        .find(|(id, k)| *k == public && key_id.as_ref().is_none_or(|want| want == id))
        .map(|(id, _)| id)
        .context("私钥与 keys/ 里登记的公钥不匹配")?;

    let recipes = load_recipes()?;
    // 空清单会让所有用户的工具列表变空，一定是哪里弄错了
    ensure!(!recipes.is_empty(), "没有找到任何清单");
    let built = catalog::build(recipes, version, now(), ttl_days * 86_400)?;
    let signed = catalog::sign(&built, &key_id, &key);

    if let Some(dir) = out.parent() {
        fs::create_dir_all(dir)?;
    }
    fs::write(out, serde_json::to_string_pretty(&signed)? + "\n")?;
    println!("已写入 {}（密钥 {key_id}）", out.display());
    // 签完立即用公钥验一遍，确保产物可用。
    verify_catalog(out)
}

/// `keys/*.pub` 的 `(key_id, 公钥)`。
fn registered_keys() -> Result<Vec<(String, String)>> {
    let mut keys = Vec::new();
    for entry in fs::read_dir("keys").context("找不到 keys 目录，请先运行 cargo xtask keygen")?
    {
        let path = entry?.path();
        if path.extension().is_some_and(|e| e == "pub") {
            let id = path.file_stem().unwrap_or_default().to_string_lossy();
            keys.push((id.into_owned(), fs::read_to_string(&path)?.trim().into()));
        }
    }
    Ok(keys)
}

/// 和客户端用同样的方法验签、检查有效期和每一条内容。
fn verify(signed: &SignedCatalog) -> Result<Verified> {
    let trusted = registered_keys()?
        .iter()
        .map(|(id, key)| catalog::TrustedKey::from_base64(id, key))
        .collect::<Result<Vec<_>, _>>()?;
    let v = catalog::verify(signed, &trusted, now(), None)?;
    // 客户端会跳过看不懂的条目，但自己发布的清单不应该有
    if let Some(s) = v.skipped.first() {
        bail!(
            "{} 没有通过校验：{}",
            s.id.as_deref().unwrap_or("?"),
            s.reason
        );
    }
    Ok(v)
}

fn verify_catalog(file: &Path) -> Result<()> {
    let text = fs::read_to_string(file).with_context(|| format!("无法读取 {}", file.display()))?;
    let c = verify(&serde_json::from_str(&text)?)?.catalog;
    println!(
        "✓ {} 验签通过：版本 {}，{} 个工具，还有 {} 天过期",
        file.display(),
        c.version,
        c.recipes.len(),
        (c.expires_at - now()) / 86_400
    );
    Ok(())
}

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}
