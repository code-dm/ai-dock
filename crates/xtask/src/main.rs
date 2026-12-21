//! 开发与发布辅助工具：`cargo xtask <命令>`。
//!
//! * `schema [--check]`：由 aidock-types 生成 `schemas/recipe.schema.json`
//! * `recipes`：校验 `recipes/*.yaml` 并检查 id 与文件名一致
//! * `keygen --id <key_id>`：生成一对 ed25519 密钥（私钥写入 `.secrets/`，公钥写入 `keys/`）
//! * `catalog --version <n>`：组装并签名清单集合，私钥从环境变量 `AIDOCK_CATALOG_KEY` 读取
//! * `sidecar [--target <triple>]`：构建内置到桌面应用里的 `aidock` 命令
//! * `release-manifest`：为发布目录生成 `.sha256`、`LATEST`、`latest.json`

mod release;

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use aidock_core::catalog;
use aidock_core::recipe;
use aidock_types::Recipe;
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
        /// 发布序号，必须大于上一次发布
        #[arg(long)]
        version: u64,
        /// 签名公钥标识，对应 keys/<id>.pub
        #[arg(long)]
        key_id: String,
        /// 有效期（天）
        #[arg(long, default_value_t = 30)]
        ttl_days: i64,
        #[arg(long, default_value = "dist/catalog.json")]
        out: PathBuf,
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
        /// 发布目录对应的下载地址，例如 https://dl.aidock.cn/aidock
        #[arg(long)]
        base_url: String,
        /// 更新说明
        #[arg(long)]
        notes: Option<String>,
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
        } => build_catalog(version, &key_id, ttl_days, &out),
        Command::Sidecar { target } => release::sidecar(target),
        Command::ReleaseManifest {
            dir,
            version,
            base_url,
            notes,
        } => release::manifest(&dir, &version, &base_url, notes.as_deref()),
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

fn build_catalog(version: u64, key_id: &str, ttl_days: i64, out: &Path) -> Result<()> {
    ensure!((1..=90).contains(&ttl_days), "有效期应在 1 到 90 天之间");
    let secret = std::env::var("AIDOCK_CATALOG_KEY")
        .context("请通过环境变量 AIDOCK_CATALOG_KEY 提供签名私钥（base64）")?;
    let key = catalog::signing_key_from_base64(&secret)?;

    // 防止用错密钥：私钥必须与仓库里登记的公钥一致。
    let registered = fs::read_to_string(format!("keys/{key_id}.pub"))
        .with_context(|| format!("找不到 keys/{key_id}.pub"))?;
    ensure!(
        registered.trim() == catalog::public_key_base64(&key),
        "私钥与 keys/{key_id}.pub 不匹配"
    );

    let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs() as i64;
    let built = catalog::build(load_recipes()?, version, now, ttl_days * 86_400)?;
    let signed = catalog::sign(&built, key_id, &key);

    // 签完立即用公钥验一遍，确保产物可用。
    let trusted = [catalog::TrustedKey::from_base64(key_id, &registered)?];
    catalog::verify(&signed, &trusted, now, Some(version))?;

    if let Some(dir) = out.parent() {
        fs::create_dir_all(dir)?;
    }
    fs::write(out, serde_json::to_string_pretty(&signed)? + "\n")?;
    println!(
        "已写入 {}（版本 {version}，{} 个工具）",
        out.display(),
        built.recipes.len()
    );
    Ok(())
}
