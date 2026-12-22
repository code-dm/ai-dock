//! 清单集合的签名与验签。
//!
//! 签名只在 CI 或离线环境中进行，线上服务端和客户端只持有公钥。

use std::collections::HashSet;

use aidock_types::{CATALOG_SCHEMA, Catalog, Recipe, SignedCatalog};
use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;
use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};

use crate::recipe::{self, RecipeError};

/// 允许的时钟偏差（秒）：签发时间比本机时间晚不超过这个值仍然接受。
pub const CLOCK_SKEW_SECS: i64 = 10 * 60;

#[derive(Debug, thiserror::Error)]
pub enum CatalogError {
    #[error("未知的签名公钥 `{0}`")]
    UnknownKey(String),
    #[error("签名格式错误")]
    MalformedSignature,
    #[error("签名校验失败，清单可能被篡改")]
    BadSignature,
    #[error("清单内容格式错误：{0}")]
    Malformed(String),
    #[error("不支持的清单格式版本 {0}")]
    UnsupportedSchema(u32),
    #[error("清单已过期，请检查系统时间或更新 AIDock")]
    Expired,
    #[error("清单签发时间晚于本机时间，请检查系统时间")]
    NotYetValid,
    #[error("清单版本 {got} 低于已使用过的版本 {min}，已拒绝（可能是回滚攻击）")]
    Rollback { got: u64, min: u64 },
    #[error("清单中存在重复的工具 id `{0}`")]
    DuplicateId(String),
    #[error(transparent)]
    Recipe(#[from] RecipeError),
}

/// 一个受信任的公钥。
#[derive(Debug, Clone)]
pub struct TrustedKey {
    pub key_id: String,
    pub key: VerifyingKey,
}

impl TrustedKey {
    /// 由 base64 编码的 32 字节公钥构造。
    pub fn from_base64(key_id: &str, b64: &str) -> Result<TrustedKey, CatalogError> {
        let bytes: [u8; 32] = B64
            .decode(b64.trim())
            .ok()
            .and_then(|v| v.try_into().ok())
            .ok_or(CatalogError::Malformed("公钥应为 32 字节的 base64".into()))?;
        let key = VerifyingKey::from_bytes(&bytes)
            .map_err(|_| CatalogError::Malformed("无效的 ed25519 公钥".into()))?;
        Ok(TrustedKey {
            key_id: key_id.to_string(),
            key,
        })
    }
}

/// 把一组清单组装成 Catalog（会逐个校验并检查 id 唯一）。
pub fn build(
    mut recipes: Vec<Recipe>,
    version: u64,
    issued_at: i64,
    ttl_secs: i64,
) -> Result<Catalog, CatalogError> {
    recipes.sort_by(|a, b| a.id.cmp(&b.id));
    check_recipes(&recipes)?;
    Ok(Catalog {
        schema: CATALOG_SCHEMA,
        version,
        issued_at,
        expires_at: issued_at + ttl_secs,
        recipes,
    })
}

/// 签名。
pub fn sign(catalog: &Catalog, key_id: &str, key: &SigningKey) -> SignedCatalog {
    let payload = serde_json::to_string(catalog).expect("Catalog 序列化不会失败");
    let signature = key.sign(payload.as_bytes());
    SignedCatalog {
        key_id: key_id.to_string(),
        payload,
        signature: B64.encode(signature.to_bytes()),
    }
}

/// 验签并检查有效期与版本。
///
/// * `now`：当前 Unix 秒。
/// * `min_version`：本机曾经接受过的最高版本；收到更低的版本视为回滚。
pub fn verify(
    signed: &SignedCatalog,
    trusted: &[TrustedKey],
    now: i64,
    min_version: Option<u64>,
) -> Result<Catalog, CatalogError> {
    let key = trusted
        .iter()
        .find(|k| k.key_id == signed.key_id)
        .ok_or_else(|| CatalogError::UnknownKey(signed.key_id.clone()))?;

    let sig_bytes: [u8; 64] = B64
        .decode(signed.signature.trim())
        .ok()
        .and_then(|v| v.try_into().ok())
        .ok_or(CatalogError::MalformedSignature)?;
    key.key
        .verify(
            signed.payload.as_bytes(),
            &Signature::from_bytes(&sig_bytes),
        )
        .map_err(|_| CatalogError::BadSignature)?;

    // 以下检查都在验签之后：未经验证的内容不做任何解析。
    let catalog: Catalog = serde_json::from_str(&signed.payload)
        .map_err(|e| CatalogError::Malformed(e.to_string()))?;
    if catalog.schema != CATALOG_SCHEMA {
        return Err(CatalogError::UnsupportedSchema(catalog.schema));
    }
    if now >= catalog.expires_at {
        return Err(CatalogError::Expired);
    }
    if catalog.issued_at > now + CLOCK_SKEW_SECS {
        return Err(CatalogError::NotYetValid);
    }
    if let Some(min) = min_version
        && catalog.version < min
    {
        return Err(CatalogError::Rollback {
            got: catalog.version,
            min,
        });
    }
    check_recipes(&catalog.recipes)?;
    Ok(catalog)
}

fn check_recipes(recipes: &[Recipe]) -> Result<(), CatalogError> {
    let mut ids = HashSet::new();
    for r in recipes {
        recipe::validate(r)?;
        if !ids.insert(r.id.as_str()) {
            return Err(CatalogError::DuplicateId(r.id.clone()));
        }
    }
    Ok(())
}

/// 由 32 字节种子（base64）构造签名私钥。
pub fn signing_key_from_base64(b64: &str) -> Result<SigningKey, CatalogError> {
    let bytes: [u8; 32] = B64
        .decode(b64.trim())
        .ok()
        .and_then(|v| v.try_into().ok())
        .ok_or(CatalogError::Malformed("私钥应为 32 字节的 base64".into()))?;
    Ok(SigningKey::from_bytes(&bytes))
}

/// 公钥的 base64 表示。
pub fn public_key_base64(key: &SigningKey) -> String {
    B64.encode(key.verifying_key().to_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;
    use aidock_types::*;

    fn key(seed: u8) -> SigningKey {
        SigningKey::from_bytes(&[seed; 32])
    }

    fn trusted(k: &SigningKey) -> Vec<TrustedKey> {
        vec![TrustedKey {
            key_id: "test".into(),
            key: k.verifying_key(),
        }]
    }

    fn sample_recipe(id: &str) -> Recipe {
        Recipe {
            id: id.into(),
            name: "Demo".into(),
            description: "d".into(),
            category: Category::Chat,
            homepage: "https://example.com".into(),
            notes: None,
            platforms: Platforms {
                macos: Some(PlatformRecipe {
                    x64_min_os: None,
                    source: Source::Direct {
                        url: "https://example.com/Demo.dmg".into(),
                        x64_url: None,
                    },
                    method: Method::Dmg {
                        app: "Demo.app".into(),
                        folder: None,
                    },
                    min_os: None,
                    depends: vec![],
                    verify: Verify {
                        apple_team_id: Some("ABCDE12345".into()),
                        ..Default::default()
                    },
                    detect: Detect {
                        bundle_id: Some("com.example.demo".into()),
                        ..Default::default()
                    },
                }),
                windows: None,
            },
        }
    }

    const NOW: i64 = 1_800_000_000;

    fn signed(k: &SigningKey, version: u64) -> SignedCatalog {
        let c = build(vec![sample_recipe("demo")], version, NOW, 3600).unwrap();
        sign(&c, "test", k)
    }

    #[test]
    fn round_trip() {
        let k = key(1);
        let c = verify(&signed(&k, 5), &trusted(&k), NOW + 10, Some(5)).unwrap();
        assert_eq!(c.version, 5);
        assert_eq!(c.recipes[0].id, "demo");
    }

    #[test]
    fn rejects_tampered_payload() {
        let k = key(1);
        let mut s = signed(&k, 5);
        s.payload = s.payload.replace("Demo.dmg", "Evil.dmg");
        assert!(matches!(
            verify(&s, &trusted(&k), NOW, None),
            Err(CatalogError::BadSignature)
        ));
    }

    #[test]
    fn rejects_wrong_key() {
        let s = signed(&key(1), 5);
        assert!(matches!(
            verify(&s, &trusted(&key(2)), NOW, None),
            Err(CatalogError::BadSignature)
        ));
    }

    #[test]
    fn rejects_unknown_key_id() {
        let k = key(1);
        let mut s = signed(&k, 5);
        s.key_id = "other".into();
        assert!(matches!(
            verify(&s, &trusted(&k), NOW, None),
            Err(CatalogError::UnknownKey(_))
        ));
    }

    #[test]
    fn rejects_rollback() {
        let k = key(1);
        assert!(matches!(
            verify(&signed(&k, 4), &trusted(&k), NOW, Some(5)),
            Err(CatalogError::Rollback { got: 4, min: 5 })
        ));
    }

    #[test]
    fn rejects_expired_and_future() {
        let k = key(1);
        let s = signed(&k, 1);
        assert!(matches!(
            verify(&s, &trusted(&k), NOW + 3600, None),
            Err(CatalogError::Expired)
        ));
        assert!(matches!(
            verify(&s, &trusted(&k), NOW - CLOCK_SKEW_SECS - 1, None),
            Err(CatalogError::NotYetValid)
        ));
    }

    #[test]
    fn rejects_duplicate_ids() {
        assert!(matches!(
            build(vec![sample_recipe("a"), sample_recipe("a")], 1, NOW, 60),
            Err(CatalogError::DuplicateId(_))
        ));
    }

    #[test]
    fn key_base64_round_trip() {
        let k = key(7);
        let seed = B64.encode(k.to_bytes());
        let k2 = signing_key_from_base64(&seed).unwrap();
        let t = TrustedKey::from_base64("x", &public_key_base64(&k2)).unwrap();
        assert_eq!(t.key, k.verifying_key());
    }
}
