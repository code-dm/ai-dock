//! 公开接口。除了统计上报，都可以被 CDN 缓存。

use std::sync::Arc;

use aidock_types::{EventResult, InstallEvent, PublicConfig};
use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use semver::Version;
use serde::Deserialize;
use sha2::{Digest, Sha256};

use crate::error::{ApiJson, AppError, Result};
use crate::net::ClientIp;
use crate::{App, hex, images, now, releases, store, tag};

/// 配置改动后，客户端最多晚这么久看到（秒）。
const MAX_AGE: i64 = 60;

pub fn etag(bytes: &[u8]) -> String {
    format!("\"{}\"", hex(&Sha256::digest(bytes)[..16]))
}

/// 返回可缓存的 JSON；内容没变时返回 304。
fn cached_json(req: &HeaderMap, etag: &str, body: Vec<u8>, max_age: i64) -> Response {
    let headers = [
        (header::ETAG, etag.to_string()),
        (header::CACHE_CONTROL, format!("public, max-age={max_age}")),
    ];
    let unchanged = req
        .get_all(header::IF_NONE_MATCH)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        // 经过 CDN 压缩后，ETag 会带上 W/ 前缀
        .any(|v| v.trim().trim_start_matches("W/") == etag || v.trim() == "*");
    if unchanged {
        return (StatusCode::NOT_MODIFIED, headers).into_response();
    }
    let json = [(header::CONTENT_TYPE, "application/json")];
    (headers, json, body).into_response()
}

pub async fn config(State(app): State<Arc<App>>, headers: HeaderMap) -> Result<Response> {
    let mut config = PublicConfig {
        support: store::public_support(&app).await?,
        groups: store::public_groups(&app).await?,
        tools: store::tool_displays(&app).await?,
    };
    let now = now();
    config.hide_expired_qr(now);
    // 有二维码快要过期时缩短缓存，避免 CDN 在过期后还返回它
    let max_age = config
        .groups
        .iter()
        .filter_map(|g| g.qr.as_ref()?.expires_at)
        .map(|t| t - now)
        .fold(MAX_AGE, i64::min);
    let body = serde_json::to_vec(&config).map_err(anyhow::Error::from)?;
    Ok(cached_json(&headers, &etag(&body), body, max_age))
}

pub async fn catalog(State(app): State<Arc<App>>, headers: HeaderMap) -> Result<Response> {
    let Some(c) = app.catalog.get().await else {
        return Err(AppError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "catalog_unavailable",
            "服务器上还没有工具清单",
        ));
    };
    Ok(cached_json(&headers, &c.etag, c.bytes.clone(), MAX_AGE))
}

#[derive(Deserialize)]
pub struct LatestQuery {
    /// 对应 Tauri 的 `{{target}}`：`darwin` 或 `windows`。
    target: String,
    /// 对应 Tauri 的 `{{arch}}`：`x86_64` 或 `aarch64`。
    arch: String,
    /// 对应 Tauri 的 `{{current_version}}`。
    current_version: String,
    /// 客户端第一次启动时随机选定并保存的 0-99 的整数。
    bucket: Option<u8>,
}

pub async fn latest_release(
    State(app): State<Arc<App>>,
    Query(q): Query<LatestQuery>,
) -> Result<Response> {
    let current = Version::parse(q.current_version.trim_start_matches('v'))
        .map_err(|_| AppError::invalid("current_version 不是有效的版本号"))?;
    if q.bucket.is_some_and(|b| b > 99) {
        return Err(AppError::invalid("bucket 应为 0 到 99"));
    }
    let published = releases::published(&app).await?;
    let key = format!("{}-{}", q.target, q.arch);
    let cache = [(header::CACHE_CONTROL, format!("public, max-age={MAX_AGE}"))];
    Ok(
        match releases::select(&published, &key, &current, q.bucket) {
            Some(update) => (cache, axum::Json(update)).into_response(),
            None => (StatusCode::NO_CONTENT, cache).into_response(),
        },
    )
}

pub async fn event(
    State(app): State<Arc<App>>,
    ClientIp(ip): ClientIp,
    body: Result<ApiJson<InstallEvent>>,
) -> Result<StatusCode> {
    // 先限流再看内容，无效请求也计数
    app.event_limiter.check(ip)?;
    let ApiJson(e) = body?;
    if (e.result == EventResult::Failure) != e.error_kind.is_some() {
        return Err(AppError::invalid(
            "失败时必须填写 error_kind，其他情况不能填",
        ));
    }
    if e.app_version.len() > 32 || Version::parse(&e.app_version).is_err() {
        return Err(AppError::invalid("app_version 不是有效的版本号"));
    }
    store::check_tool_id(&e.tool_id)?;
    // 有清单时只接受清单里的工具，防止乱填的 id 污染统计
    if let Some(c) = app.catalog.get().await
        && !c.info.tools.iter().any(|t| t.id == e.tool_id)
    {
        return Err(AppError::invalid("没有这个工具"));
    }
    sqlx::query(
        "INSERT INTO install_stats AS s
         VALUES ((now() AT TIME ZONE 'Asia/Shanghai')::date, $1, $2, $3, $4, $5, $6, 1)
         ON CONFLICT (day, tool_id, action, result, error_kind, platform, app_version)
         DO UPDATE SET count = s.count + 1",
    )
    .bind(&e.tool_id)
    .bind(tag(&e.action))
    .bind(tag(&e.result))
    .bind(e.error_kind.map(|k| tag(&k)).unwrap_or_default())
    .bind(e.platform.as_str())
    .bind(&e.app_version)
    .execute(&app.pool)
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn image(State(app): State<Arc<App>>, Path(id): Path<String>) -> Result<Response> {
    let content_type = images::content_type(&id).ok_or_else(AppError::not_found)?;
    let bytes: Vec<u8> = sqlx::query_scalar("SELECT bytes FROM images WHERE id = $1")
        .bind(&id)
        .fetch_optional(&app.pool)
        .await?
        .ok_or_else(AppError::not_found)?;
    let headers = [
        (header::CONTENT_TYPE, content_type),
        // 文件名就是内容的哈希，内容永远不会变
        (header::CACHE_CONTROL, "public, max-age=31536000, immutable"),
    ];
    Ok((headers, Bytes::from(bytes)).into_response())
}
