//! AIDock 后台服务：给客户端的公开接口（`/api/v1`）和管理接口（`/admin/api`）。

mod admin;
pub mod auth;
mod catalog;
mod error;
mod images;
mod net;
mod public;
mod releases;
pub mod settings;
mod store;

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use axum::Router;
use axum::extract::{DefaultBodyLimit, Request};
use axum::http::{HeaderValue, header};
use axum::middleware::{Next, from_fn, from_fn_with_state};
use axum::response::Response;
use axum::routing::{get, patch, post, put};
use ipnet::IpNet;
use serde::Serialize;
use serde_json::Value;
use sqlx::postgres::PgPoolOptions;
use sqlx::{PgExecutor, PgPool};

use crate::error::AppError;
use crate::net::RateLimiter;
use crate::settings::Settings;

/// 每个 IP 每分钟最多上报的统计次数。
pub const EVENTS_PER_MINUTE: u32 = 30;
/// 每个 IP 每分钟最多尝试登录的次数。
pub const LOGINS_PER_MINUTE: u32 = 10;

pub struct App {
    pool: PgPool,
    public_url: String,
    trusted_proxies: Vec<IpNet>,
    catalog: catalog::Store,
    event_limiter: RateLimiter,
    login_limiter: RateLimiter,
    /// 一个随机密码的哈希，用户名不存在时拿来校验。
    dummy_hash: String,
}

impl App {
    pub async fn new(pool: PgPool, settings: Settings) -> Result<App> {
        let minute = Duration::from_secs(60);
        Ok(App {
            pool,
            public_url: settings.public_url,
            trusted_proxies: settings.trusted_proxies,
            catalog: catalog::Store::new(&settings.catalog_dir),
            event_limiter: RateLimiter::new(EVENTS_PER_MINUTE, minute),
            login_limiter: RateLimiter::new(LOGINS_PER_MINUTE, minute),
            dummy_hash: auth::hash_password(hex(&rand::random::<[u8; 16]>())).await?,
        })
    }

    fn image_url(&self, id: &str) -> String {
        format!("{}/api/v1/images/{id}", self.public_url)
    }
}

/// 连接数据库并执行还没有执行过的迁移。
pub async fn connect(database_url: &str) -> Result<PgPool> {
    let pool = PgPoolOptions::new()
        .max_connections(10)
        .acquire_timeout(Duration::from_secs(10))
        .connect(database_url)
        .await
        .context("连接数据库失败")?;
    sqlx::migrate!()
        .run(&pool)
        .await
        .context("数据库迁移失败")?;
    Ok(pool)
}

pub fn router(app: Arc<App>) -> Router {
    let admin = Router::new()
        .route("/me", get(auth::me))
        .route("/logout", post(auth::logout))
        .route("/password", post(auth::change_password))
        .route("/overview", get(admin::overview))
        .route("/stats", get(admin::stats))
        .route("/audit", get(admin::audit_log))
        .route("/support", get(admin::get_support).put(admin::put_support))
        .route("/groups", get(admin::list_groups).post(admin::create_group))
        .route(
            "/groups/{id}",
            put(admin::update_group).delete(admin::delete_group),
        )
        .route("/tools", get(admin::list_tools).put(admin::put_tools))
        .route("/releases", get(releases::list).post(releases::create))
        .route(
            "/releases/{id}",
            patch(releases::update).delete(releases::delete),
        )
        .route(
            "/images",
            post(admin::upload_image).layer(DefaultBodyLimit::max(images::MAX_BYTES)),
        )
        // 登录检查加在整组路由上，新增接口时不会漏掉
        .route_layer(from_fn_with_state(app.clone(), auth::require_admin))
        .route(
            "/login",
            post(auth::login).layer(DefaultBodyLimit::max(1024)),
        )
        .layer(from_fn(no_store));

    let public = Router::new()
        .route("/config", get(public::config))
        .route("/catalog", get(public::catalog))
        .route("/releases/latest", get(public::latest_release))
        .route(
            "/events",
            post(public::event).layer(DefaultBodyLimit::max(1024)),
        )
        .route("/images/{id}", get(public::image));

    Router::new()
        .nest("/api/v1", public)
        .nest("/admin/api", admin)
        .route("/healthz", get(async || "ok"))
        .fallback(async || AppError::not_found())
        .layer(DefaultBodyLimit::max(256 * 1024))
        .layer(from_fn(nosniff))
        .with_state(app)
}

async fn no_store(req: Request, next: Next) -> Response {
    let mut res = next.run(req).await;
    let value = HeaderValue::from_static("no-store");
    res.headers_mut().insert(header::CACHE_CONTROL, value);
    res
}

/// 禁止浏览器猜测内容类型，避免把上传的图片当成网页执行。
async fn nosniff(req: Request, next: Next) -> Response {
    let mut res = next.run(req).await;
    let value = HeaderValue::from_static("nosniff");
    res.headers_mut()
        .insert(header::X_CONTENT_TYPE_OPTIONS, value);
    res
}

pub async fn serve(app: App, listen: SocketAddr) -> Result<()> {
    let listener = tokio::net::TcpListener::bind(listen)
        .await
        .with_context(|| format!("无法监听 {listen}"))?;
    tracing::info!("已启动：http://{}", listener.local_addr()?);
    let service = router(Arc::new(app)).into_make_service_with_connect_info::<SocketAddr>();
    axum::serve(listener, service)
        .with_graceful_shutdown(shutdown())
        .await?;
    Ok(())
}

/// 等待 Ctrl+C 或 `docker stop`（SIGTERM）。
async fn shutdown() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let term = async {
        use tokio::signal::unix::{SignalKind, signal};
        match signal(SignalKind::terminate()) {
            Ok(mut s) => {
                s.recv().await;
            }
            Err(_) => std::future::pending().await,
        }
    };
    #[cfg(not(unix))]
    let term = std::future::pending::<()>();
    tokio::select! {
        _ = ctrl_c => {}
        _ = term => {}
    }
}

/// 写一条操作日志。修改数据时传入同一个事务，保证两者同时成功或失败。
async fn audit(
    db: impl PgExecutor<'_>,
    actor: &str,
    action: &str,
    detail: Value,
) -> sqlx::Result<()> {
    sqlx::query("INSERT INTO audit_log (actor, action, detail) VALUES ($1, $2, $3)")
        .bind(actor)
        .bind(action)
        .bind(detail)
        .execute(db)
        .await?;
    Ok(())
}

/// 当前时间（Unix 秒）。
fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// 枚举在 JSON 里的名称，例如 `Platform::Macos` → `macos`。数据库里也存这个名称。
fn tag<T: Serialize>(value: &T) -> String {
    match serde_json::to_value(value) {
        Ok(Value::String(s)) => s,
        other => unreachable!("不是没有字段的枚举：{other:?}"),
    }
}
