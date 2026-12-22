//! 把仓库的 `recipes/*.yaml` 编进程序，作为内置清单（离线可用，且随程序签名一起受保护）。

use std::fmt::Write;
use std::path::Path;

fn main() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../recipes");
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
    let dest = Path::new(&std::env::var("OUT_DIR").unwrap()).join("builtin_recipes.rs");
    std::fs::write(dest, out).unwrap();
}
