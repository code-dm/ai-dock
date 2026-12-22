//! 管理员登录、会话和 CSRF 防护。
//!
//! 用"数据库会话 + Cookie"而不是 JWT：退出登录和改密码后旧会话立即失效，也不需要保管签名密钥；
//! 代价是每个管理请求多查一次数据库，对单管理员的后台可以忽略。
//!
//! CSRF 有两层防护：Cookie 是 `SameSite=Strict`；修改类请求还必须带 `X-CSRF-Token` 头，
//! 它的值只在登录后返回，其他网站拿不到。登录接口只接受 JSON，跨站页面发不出这种请求。

use std::sync::Arc;

use anyhow::{Context, anyhow, ensure};
use argon2::password_hash::phc::PasswordHash;
use argon2::password_hash::{PasswordHasher, PasswordVerifier};
use argon2::{Argon2, password_hash};
use axum::extract::{Request, State};
use axum::http::{HeaderMap, Method, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::{Extension, Json};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use subtle::ConstantTimeEq;

use crate::error::{ApiJson, AppError, Result};
use crate::net::ClientIp;
use crate::{App, audit, hex, images};

/// `__Host-` 前缀让浏览器强制要求 Secure、Path=/ 且不能带 Domain。
const COOKIE: &str = "__Host-aidock_admin";
const SESSION_SECS: i64 = 12 * 3600;
/// 连续失败这么多次后锁定。
pub const MAX_FAILURES: i32 = 5;
const LOCK_MINUTES: i32 = 15;

const MIN_PASSWORD: usize = 12;
const MAX_PASSWORD: usize = 128;

/// 当前登录的管理员，由 [`require_admin`] 放进请求里。
#[derive(Clone)]
pub struct Admin {
    pub id: i64,
    pub username: String,
    csrf_token: String,
    token_hash: Vec<u8>,
}

#[derive(Serialize)]
pub struct Me {
    username: String,
    csrf_token: String,
}

/// 所有管理接口（登录除外）都要经过这里：检查会话，修改类请求再检查 CSRF 令牌。
pub async fn require_admin(
    State(app): State<Arc<App>>,
    mut req: Request,
    next: Next,
) -> Result<Response> {
    match authenticate(&app, req.method(), req.headers()).await {
        Ok(admin) => {
            req.extensions_mut().insert(admin);
            Ok(next.run(req).await)
        }
        Err(e) => {
            // 上传图片时，不读完请求体就断开连接，nginx 会返回 502 而不是这里的错误
            let _ = axum::body::to_bytes(req.into_body(), images::MAX_BYTES).await;
            Err(e)
        }
    }
}

async fn authenticate(app: &App, method: &Method, headers: &HeaderMap) -> Result<Admin> {
    let unauthorized = || AppError::new(StatusCode::UNAUTHORIZED, "unauthorized", "请先登录");
    let token = session_cookie(headers).ok_or_else(unauthorized)?;
    let token_hash = Sha256::digest(token).to_vec();
    let (id, username, csrf_token): (i64, String, String) = sqlx::query_as(
        "SELECT a.id, a.username, s.csrf_token FROM sessions s JOIN admins a ON a.id = s.admin_id
         WHERE s.token_hash = $1 AND s.expires_at > now()",
    )
    .bind(&token_hash)
    .fetch_optional(&app.pool)
    .await?
    .ok_or_else(unauthorized)?;

    if !matches!(*method, Method::GET | Method::HEAD) {
        let sent = headers.get("x-csrf-token").map(|v| v.as_bytes());
        if !sent.is_some_and(|s| bool::from(s.ct_eq(csrf_token.as_bytes()))) {
            return Err(AppError::new(
                StatusCode::FORBIDDEN,
                "csrf",
                "页面已失效，请刷新后重试",
            ));
        }
    }
    Ok(Admin {
        id,
        username,
        csrf_token,
        token_hash,
    })
}

fn session_cookie(headers: &HeaderMap) -> Option<&str> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .find_map(|c| c.trim().strip_prefix(COOKIE)?.strip_prefix('='))
}

fn set_cookie(token: &str, max_age: i64) -> [(header::HeaderName, String); 1] {
    [(
        header::SET_COOKIE,
        format!("{COOKIE}={token}; Path=/; Max-Age={max_age}; HttpOnly; Secure; SameSite=Strict"),
    )]
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Login {
    username: String,
    password: String,
}

pub async fn login(
    State(app): State<Arc<App>>,
    ClientIp(ip): ClientIp,
    body: Result<ApiJson<Login>>,
) -> Result<Response> {
    app.login_limiter.check(ip)?;
    let ApiJson(Login { username, password }) = body?;
    let username = username.trim();
    if username.len() > 64 || password.len() > MAX_PASSWORD {
        return Err(bad_login());
    }

    // 先记一次失败再校验密码，成功后清零。这样同时发很多请求也绕不过次数限制
    let failures = count_failure(&app.pool, username).await?;
    if failures > MAX_FAILURES {
        return Err(AppError::new(
            StatusCode::TOO_MANY_REQUESTS,
            "locked",
            format!("登录失败次数过多，请 {LOCK_MINUTES} 分钟后再试"),
        ));
    }

    let admin: Option<(i64, String)> =
        sqlx::query_as("SELECT id, password_hash FROM admins WHERE username = $1")
            .bind(username)
            .fetch_optional(&app.pool)
            .await?;
    // 用户名不存在时也校验一次假的哈希，让两种情况用时相同
    let (id, hash) = match admin {
        Some((id, hash)) => (Some(id), hash),
        None => (None, app.dummy_hash.clone()),
    };
    let ok = verify_password(password, hash).await?;
    let Some(id) = id.filter(|_| ok) else {
        // 不记录对不上的用户名：用户可能误把密码填在这里
        let actor = if id.is_some() { username } else { "-" };
        let action = if failures == MAX_FAILURES {
            "login.locked"
        } else {
            "login.failed"
        };
        audit(&app.pool, actor, action, json!({ "ip": ip })).await?;
        return Err(bad_login());
    };

    let (token, csrf_token) = (random_token(), random_token());
    let mut tx = app.pool.begin().await?;
    sqlx::query("DELETE FROM login_failures WHERE username = $1")
        .bind(username)
        .execute(&mut *tx)
        .await?;
    sqlx::query("DELETE FROM sessions WHERE expires_at <= now()")
        .execute(&mut *tx)
        .await?;
    sqlx::query(
        "INSERT INTO sessions (token_hash, admin_id, csrf_token, expires_at)
         VALUES ($1, $2, $3, now() + make_interval(secs => $4))",
    )
    .bind(Sha256::digest(&token).to_vec())
    .bind(id)
    .bind(&csrf_token)
    .bind(SESSION_SECS as f64)
    .execute(&mut *tx)
    .await?;
    audit(&mut *tx, username, "login.success", json!({ "ip": ip })).await?;
    tx.commit().await?;

    let me = Me {
        username: username.to_string(),
        csrf_token,
    };
    Ok((set_cookie(&token, SESSION_SECS), Json(me)).into_response())
}

fn bad_login() -> AppError {
    AppError::new(StatusCode::UNAUTHORIZED, "bad_login", "用户名或密码不对")
}

/// 返回包含这一次在内的连续失败次数。锁定后继续尝试不会延长锁定时间。
async fn count_failure(pool: &PgPool, username: &str) -> Result<i32> {
    sqlx::query("DELETE FROM login_failures WHERE updated_at < now() - interval '1 day'")
        .execute(pool)
        .await?;
    Ok(sqlx::query_scalar(
        "INSERT INTO login_failures AS f VALUES ($1, 1, now())
         ON CONFLICT (username) DO UPDATE SET
           failures = CASE WHEN f.updated_at < now() - make_interval(mins => $3) THEN 1
                           ELSE least(f.failures + 1, 1000) END,
           updated_at = CASE WHEN f.updated_at >= now() - make_interval(mins => $3) AND f.failures >= $2
                             THEN f.updated_at ELSE now() END
         RETURNING failures",
    )
    .bind(username)
    .bind(MAX_FAILURES)
    .bind(LOCK_MINUTES)
    .fetch_one(pool)
    .await?)
}

pub async fn me(Extension(admin): Extension<Admin>) -> Json<Me> {
    Json(Me {
        username: admin.username,
        csrf_token: admin.csrf_token,
    })
}

pub async fn logout(
    State(app): State<Arc<App>>,
    Extension(admin): Extension<Admin>,
) -> Result<Response> {
    sqlx::query("DELETE FROM sessions WHERE token_hash = $1")
        .bind(&admin.token_hash)
        .execute(&app.pool)
        .await?;
    audit(&app.pool, &admin.username, "logout", json!({})).await?;
    Ok((StatusCode::NO_CONTENT, set_cookie("", 0)).into_response())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChangePassword {
    current: String,
    new: String,
}

/// 修改密码，其他已登录的会话全部失效。
pub async fn change_password(
    State(app): State<Arc<App>>,
    ClientIp(ip): ClientIp,
    Extension(admin): Extension<Admin>,
    ApiJson(body): ApiJson<ChangePassword>,
) -> Result<StatusCode> {
    // 防止有人拿到已登录的浏览器后反复猜密码
    app.login_limiter.check(ip)?;
    let hash: String = sqlx::query_scalar("SELECT password_hash FROM admins WHERE id = $1")
        .bind(admin.id)
        .fetch_one(&app.pool)
        .await?;
    if body.current.len() > MAX_PASSWORD || !verify_password(body.current, hash).await? {
        return Err(AppError::invalid("当前密码不对"));
    }
    check_password(&body.new).map_err(|e| AppError::invalid(e.to_string()))?;
    let hash = hash_password(body.new).await?;
    let mut tx = app.pool.begin().await?;
    sqlx::query("UPDATE admins SET password_hash = $2 WHERE id = $1")
        .bind(admin.id)
        .bind(hash)
        .execute(&mut *tx)
        .await?;
    sqlx::query("DELETE FROM sessions WHERE admin_id = $1 AND token_hash <> $2")
        .bind(admin.id)
        .bind(&admin.token_hash)
        .execute(&mut *tx)
        .await?;
    audit(&mut *tx, &admin.username, "password.change", json!({})).await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

fn check_password(password: &str) -> anyhow::Result<()> {
    ensure!(
        password.chars().count() >= MIN_PASSWORD,
        "密码至少需要 {MIN_PASSWORD} 个字符"
    );
    ensure!(password.len() <= MAX_PASSWORD, "密码太长");
    Ok(())
}

/// 256 位随机数的十六进制。
fn random_token() -> String {
    hex(&rand::random::<[u8; 32]>())
}

/// argon2 每次要算几十毫秒，放到专门的线程里，不影响其他请求。
pub async fn hash_password(password: String) -> anyhow::Result<String> {
    tokio::task::spawn_blocking(move || {
        Argon2::default()
            .hash_password(password.as_bytes())
            .map(|h| h.to_string())
            .map_err(|e| anyhow!("计算密码哈希失败：{e}"))
    })
    .await?
}

async fn verify_password(password: String, hash: String) -> anyhow::Result<bool> {
    tokio::task::spawn_blocking(move || {
        let hash = PasswordHash::new(&hash).map_err(|e| anyhow!("密码哈希格式错误：{e}"))?;
        match Argon2::default().verify_password(password.as_bytes(), &hash) {
            Ok(()) => Ok(true),
            Err(password_hash::Error::PasswordInvalid) => Ok(false),
            Err(e) => Err(anyhow!("校验密码失败：{e}")),
        }
    })
    .await?
}

pub async fn has_admin(pool: &PgPool) -> anyhow::Result<bool> {
    Ok(sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM admins)")
        .fetch_one(pool)
        .await?)
}

/// 创建第一个管理员。已经有管理员时报错。
pub async fn create_admin(pool: &PgPool, username: &str, password: String) -> anyhow::Result<()> {
    let username = username.trim();
    ensure!(
        !username.is_empty() && username.len() <= 64,
        "用户名应为 1 到 64 个字符"
    );
    check_password(&password)?;
    let hash = hash_password(password).await?;
    let created = sqlx::query(
        "INSERT INTO admins (username, password_hash)
         SELECT $1, $2 WHERE NOT EXISTS (SELECT 1 FROM admins)",
    )
    .bind(username)
    .bind(hash)
    .execute(pool)
    .await?
    .rows_affected();
    ensure!(
        created == 1,
        "已经有管理员了。忘记密码请用 reset-password 命令"
    );
    audit(pool, username, "admin.create", json!({})).await?;
    Ok(())
}

/// 重置密码，同时解除锁定并让所有会话失效。返回管理员的用户名。
pub async fn reset_password(pool: &PgPool, password: String) -> anyhow::Result<String> {
    check_password(&password)?;
    let hash = hash_password(password).await?;
    let mut tx = pool.begin().await?;
    let username: String =
        sqlx::query_scalar("UPDATE admins SET password_hash = $1 RETURNING username")
            .bind(hash)
            .fetch_optional(&mut *tx)
            .await?
            .context("还没有管理员，请先用 create-admin 命令创建")?;
    sqlx::query("DELETE FROM sessions")
        .execute(&mut *tx)
        .await?;
    sqlx::query("DELETE FROM login_failures")
        .execute(&mut *tx)
        .await?;
    audit(&mut *tx, &username, "password.reset", json!({})).await?;
    tx.commit().await?;
    Ok(username)
}
