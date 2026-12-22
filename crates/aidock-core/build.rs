//! 把仓库的 `recipes/*.yaml` 编进程序，作为内置清单（离线可用，且随程序签名一起受保护）；
//! 同时编进内置清单的版本号，以及 `keys/*.pub` 里验证在线清单用的公钥。

use std::fmt::Write;
use std::path::Path;
use std::process::Command;

fn main() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let dir = root.join("recipes");
    println!("cargo:rerun-if-changed={}", dir.display());
    let mut files: Vec<_> = std::fs::read_dir(&dir)
        .expect("找不到 recipes 目录")
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|x| x == "yaml"))
        .collect();
    files.sort();

    let mut out = String::from("pub const BUILTIN_RECIPES: &[(&str, &str)] = &[\n");
    for f in &files {
        println!("cargo:rerun-if-changed={}", f.display());
        let abs = f.canonicalize().expect("无法解析清单路径");
        let name = f.file_name().unwrap().to_string_lossy();
        // {:?} 会转义反斜杠，Windows 路径也能安全放进字符串字面量
        writeln!(
            out,
            "    ({name:?}, include_str!({:?})),",
            abs.to_string_lossy()
        )
        .unwrap();
    }
    out.push_str("];\n");

    // 没有 keys 目录或里面没有公钥：在线更新自动关闭
    out.push_str("pub const CATALOG_KEYS: &[(&str, &str)] = &[\n");
    let dir = root.join("keys");
    if let Ok(entries) = std::fs::read_dir(&dir) {
        println!("cargo:rerun-if-changed={}", dir.display());
        let mut keys: Vec<_> = entries
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.extension().is_some_and(|x| x == "pub"))
            .collect();
        keys.sort();
        for f in &keys {
            let id = f.file_stem().unwrap().to_string_lossy();
            let key = std::fs::read_to_string(f).expect("无法读取公钥");
            writeln!(out, "    ({id:?}, {:?}),", key.trim()).unwrap();
        }
    }
    out.push_str("];\n");
    writeln!(
        out,
        "pub const BUILTIN_VERSION: u64 = {};",
        catalog_version(&root)
    )
    .unwrap();

    let dest = Path::new(&std::env::var("OUT_DIR").unwrap()).join("builtin_recipes.rs");
    std::fs::write(dest, out).unwrap();
}

/// 内置清单的版本号，规则和在线清单一样：当前提交的历史里一共有多少个提交。
///
/// 发布时由 CI 通过环境变量给出。本地构建直接问 git；没有 git 或只检出了部分历史时得不到
/// 正确的数，用 0 表示“比任何在线清单都旧”。
fn catalog_version(root: &Path) -> u64 {
    const VAR: &str = "AIDOCK_BUILTIN_CATALOG_VERSION";
    println!("cargo:rerun-if-env-changed={VAR}");
    if let Some(v) = std::env::var(VAR).ok().filter(|v| !v.is_empty()) {
        return v.parse().unwrap_or_else(|_| panic!("{VAR} 应为整数：{v}"));
    }
    let git = |args: &[&str]| {
        let out = Command::new("git")
            .args(args)
            .current_dir(root)
            .output()
            .ok()?;
        let text = String::from_utf8(out.stdout).ok()?;
        out.status.success().then(|| text.trim().to_string())
    };
    if git(&["rev-parse", "--is-shallow-repository"]).as_deref() != Some("false") {
        return 0;
    }
    git(&["rev-list", "--count", "HEAD"])
        .and_then(|v| v.parse().ok())
        .unwrap_or(0)
}
