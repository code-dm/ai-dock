//! 已签名的工具清单。
//!
//! 清单在 CI 或离线环境里签好名，再放到服务器的配置目录。服务端没有签名私钥，
//! 只把文件原样返回，由客户端验签；这里解析内容只是为了在后台显示工具名称和过期时间。

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use aidock_types::SignedCatalog;
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::public::etag;

pub struct Loaded {
    /// 文件原文。
    pub bytes: Vec<u8>,
    pub etag: String,
    pub info: Info,
}

/// 只取后台需要的字段，清单增加新字段时服务端不用跟着升级。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Info {
    pub version: u64,
    pub expires_at: i64,
    #[serde(rename(deserialize = "recipes"), skip_serializing)]
    pub tools: Vec<Tool>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Tool {
    pub id: String,
    pub name: String,
    pub category: String,
}

type Stamp = (SystemTime, u64);

pub struct Store {
    path: PathBuf,
    cache: Mutex<Option<(Stamp, Arc<Loaded>)>>,
}

impl Store {
    pub fn new(dir: &Path) -> Store {
        Store {
            path: dir.join("catalog.json"),
            cache: Mutex::default(),
        }
    }

    /// 文件更新后自动重新读取，不需要重启。新文件读不出来时继续用上一份；从来没有过则返回 `None`。
    pub async fn get(&self) -> Option<Arc<Loaded>> {
        let last = self.cache.lock().unwrap().clone();
        match self.load(last.as_ref().map(|(s, _)| *s)).await {
            Ok(None) => last.map(|(_, l)| l),
            Ok(Some((stamp, loaded))) => {
                let loaded = Arc::new(loaded);
                *self.cache.lock().unwrap() = Some((stamp, loaded.clone()));
                Some(loaded)
            }
            Err(e) => {
                tracing::error!("读取清单 {} 失败：{e:#}", self.path.display());
                last.map(|(_, l)| l)
            }
        }
    }

    /// 文件和上次相比没有变化时返回 `Ok(None)`。
    async fn load(&self, last: Option<Stamp>) -> Result<Option<(Stamp, Loaded)>> {
        let meta = tokio::fs::metadata(&self.path).await?;
        let stamp = (meta.modified()?, meta.len());
        if last == Some(stamp) {
            return Ok(None);
        }
        let bytes = tokio::fs::read(&self.path).await?;
        let signed: SignedCatalog = serde_json::from_slice(&bytes).context("不是已签名的清单")?;
        let info = serde_json::from_str(&signed.payload).context("清单内容格式错误")?;
        let etag = etag(&bytes);
        Ok(Some((stamp, Loaded { bytes, etag, info })))
    }
}
