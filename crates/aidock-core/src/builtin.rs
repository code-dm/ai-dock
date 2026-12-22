//! 编进程序的内置清单（来自仓库的 `recipes/*.yaml`，见 `build.rs`）。
//!
//! 内置清单随程序一起签名，离线也能用；从 CDN 拿到更新的签名清单时以它为准（见 [`crate::online`]）。
//!
//! 版本号 `BUILTIN_VERSION` 是构建时那个提交的历史提交数，和在线清单用同一套规则，可以直接比较。

use aidock_types::Recipe;

use crate::catalog::TrustedKey;
use crate::recipe::{self, RecipeError};

include!(concat!(env!("OUT_DIR"), "/builtin_recipes.rs"));

/// 解析并校验全部内置清单，按 id 排序。
pub fn recipes() -> Result<Vec<Recipe>, RecipeError> {
    let mut out = BUILTIN_RECIPES
        .iter()
        .map(|(_, text)| recipe::parse_yaml(text))
        .collect::<Result<Vec<_>, _>>()?;
    out.sort_by(|a, b| a.id.cmp(&b.id));
    Ok(out)
}

/// 验证在线清单用的公钥（来自 `keys/*.pub`）。
pub fn catalog_keys() -> Vec<TrustedKey> {
    CATALOG_KEYS
        .iter()
        .filter_map(|(id, key)| TrustedKey::from_base64(id, key).ok())
        .collect()
}

/// 按 id 查找内置清单。
pub fn find(id: &str) -> Result<Option<Recipe>, RecipeError> {
    Ok(recipes()?.into_iter().find(|r| r.id == id))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_builtin_recipes_are_valid() {
        let rs = recipes().unwrap();
        assert!(rs.len() >= 3);
        for (file, _) in BUILTIN_RECIPES {
            assert!(
                rs.iter().any(|r| format!("{}.yaml", r.id) == *file),
                "{file} 的文件名应与 id 一致"
            );
        }
        assert!(find("claude-code").unwrap().is_some());
        assert!(find("nope").unwrap().is_none());
    }

    #[test]
    fn all_builtin_keys_are_valid() {
        assert_eq!(catalog_keys().len(), CATALOG_KEYS.len());
    }
}
