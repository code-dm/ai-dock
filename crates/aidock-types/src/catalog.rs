//! 已签名的工具清单集合（Catalog）。
//!
//! CI 把 `recipes/*.yaml` 合成一个 [`Catalog`]，序列化为 JSON 后用 ed25519 签名，
//! 得到 [`SignedCatalog`] 上传到 CDN。客户端验签后才会使用其中的清单。

use serde::{Deserialize, Serialize};

use crate::recipe::Recipe;

/// 清单集合本体。`version` 单调递增，客户端拒绝比本地缓存更旧的版本（防回滚）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Catalog {
    /// 格式版本，目前为 1。
    pub schema: u32,
    /// 发布序号，单调递增。
    pub version: u64,
    /// 签发时间（Unix 秒）。
    pub issued_at: i64,
    /// 过期时间（Unix 秒），过期后客户端拒绝使用并提示更新。
    pub expires_at: i64,
    pub recipes: Vec<Recipe>,
}

pub const CATALOG_SCHEMA: u32 = 1;

/// 签名后的传输格式。`payload` 是 [`Catalog`] 的 JSON 原文，签名针对这串字节，
/// 因此验签不依赖 JSON 序列化的细节。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SignedCatalog {
    /// 签名所用公钥的标识，便于将来轮换密钥。
    pub key_id: String,
    /// Catalog 的 JSON 原文。
    pub payload: String,
    /// ed25519 签名，标准 base64。
    pub signature: String,
}
