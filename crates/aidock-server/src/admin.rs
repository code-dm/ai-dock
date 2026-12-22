//! 管理接口：客服、交流群、工具展示、图片上传、统计和操作日志。

use std::collections::HashSet;
use std::sync::Arc;

use aidock_types::{Category, EventAction, Platform, QrKind};
use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::{Extension, Json};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::FromRow;

use crate::auth::Admin;
use crate::error::{ApiJson, AppError, Result};
use crate::store::{self, check_tool_id};
use crate::{App, audit, catalog, images, now, tag};

const DAY: i64 = 24 * 3600;
/// 群二维码到期前多久开始提醒。
const QR_WARN_SECS: i64 = 2 * DAY;
/// 工具清单到期前多久开始提醒。清单过期后，所有客户端都不能再用它。
const CATALOG_WARN_SECS: i64 = 7 * DAY;

/// 去掉首尾空白，空字符串当作没有填写。
fn text(name: &str, value: Option<String>, max: usize) -> Result<Option<String>> {
    let Some(v) = value else { return Ok(None) };
    let v = v.trim();
    if v.chars().count() > max {
        return Err(AppError::invalid(format!("{name}最多 {max} 个字")));
    }
    if v.chars().any(char::is_control) {
        return Err(AppError::invalid(format!("{name}不能包含换行等特殊字符")));
    }
    Ok((!v.is_empty()).then(|| v.to_string()))
}

// ---- 客服 ----

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
#[derive(Default)]
pub struct SupportInput {
    wechat: Option<String>,
    /// 上传图片后得到的 id。
    wechat_qr: Option<String>,
    phone: Option<String>,
    hours: Option<String>,
    wecom_url: Option<String>,
}

#[derive(Serialize)]
pub struct SupportView {
    #[serde(flatten)]
    fields: SupportInput,
    wechat_qr_url: Option<String>,
}

pub async fn get_support(State(app): State<Arc<App>>) -> Result<Json<SupportView>> {
    let s = store::support(&app).await?;
    Ok(Json(SupportView {
        wechat_qr_url: s.wechat_qr.as_ref().map(|id| app.image_url(id)),
        fields: SupportInput {
            wechat: s.wechat,
            wechat_qr: s.wechat_qr,
            phone: s.phone,
            hours: s.hours,
            wecom_url: s.wecom_url,
        },
    }))
}

pub async fn put_support(
    State(app): State<Arc<App>>,
    Extension(admin): Extension<Admin>,
    ApiJson(b): ApiJson<SupportInput>,
) -> Result<Json<SupportView>> {
    let s = SupportInput {
        wechat: text("微信号", b.wechat, 64)?,
        wechat_qr: b.wechat_qr,
        phone: text("电话", b.phone, 64)?,
        hours: text("工作时间", b.hours, 100)?,
        wecom_url: text("企业微信客服链接", b.wecom_url, 500)?,
    };
    if s.wecom_url
        .as_ref()
        .is_some_and(|u| !u.starts_with("https://"))
    {
        return Err(AppError::invalid("企业微信客服链接必须以 https:// 开头"));
    }
    let mut tx = app.pool.begin().await?;
    sqlx::query(
        "UPDATE support SET wechat = $1, wechat_qr = $2, phone = $3, hours = $4, wecom_url = $5",
    )
    .bind(&s.wechat)
    .bind(&s.wechat_qr)
    .bind(&s.phone)
    .bind(&s.hours)
    .bind(&s.wecom_url)
    .execute(&mut *tx)
    .await?;
    audit(&mut *tx, &admin.username, "support.update", json!(s)).await?;
    tx.commit().await?;
    get_support(State(app)).await
}

// ---- 图片 ----

#[derive(Serialize)]
pub struct Uploaded {
    id: String,
    url: String,
}

/// 请求体就是图片本身。大小限制在路由上设置。
pub async fn upload_image(
    State(app): State<Arc<App>>,
    Extension(admin): Extension<Admin>,
    bytes: Bytes,
) -> Result<(StatusCode, Json<Uploaded>)> {
    let data = bytes.clone();
    let id = tokio::task::spawn_blocking(move || images::check(&data))
        .await
        .map_err(anyhow::Error::from)??;
    let mut tx = app.pool.begin().await?;
    sqlx::query("INSERT INTO images (id, bytes) VALUES ($1, $2) ON CONFLICT DO NOTHING")
        .bind(&id)
        .bind(&bytes[..])
        .execute(&mut *tx)
        .await?;
    audit(
        &mut *tx,
        &admin.username,
        "image.upload",
        json!({ "id": id }),
    )
    .await?;
    tx.commit().await?;
    let url = app.image_url(&id);
    Ok((StatusCode::CREATED, Json(Uploaded { id, url })))
}

// ---- 交流群 ----

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GroupInput {
    name: String,
    #[serde(default)]
    number: Option<String>,
    platforms: Vec<Platform>,
    #[serde(default)]
    sort: i32,
    #[serde(default)]
    qr: Option<QrInput>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct QrInput {
    kind: QrKind,
    /// 上传图片后得到的 id。
    image: String,
    #[serde(default)]
    expires_at: Option<i64>,
}

#[derive(Serialize)]
pub struct GroupView {
    id: i64,
    #[serde(flatten)]
    fields: GroupInput,
    qr_image_url: Option<String>,
    qr_status: Option<QrStatus>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
enum QrStatus {
    Ok,
    /// 2 天内过期。
    Expiring,
    /// 已过期，客户端不再显示。
    Expired,
}

fn qr_status(expires_at: Option<i64>, now: i64) -> QrStatus {
    match expires_at {
        Some(t) if t <= now => QrStatus::Expired,
        Some(t) if t - now <= QR_WARN_SECS => QrStatus::Expiring,
        _ => QrStatus::Ok,
    }
}

impl GroupInput {
    fn check(self) -> Result<GroupInput> {
        let name = text("群名称", Some(self.name), 50)?
            .ok_or_else(|| AppError::invalid("请填写群名称"))?;
        if self.platforms.is_empty() {
            return Err(AppError::invalid("请至少选择一个适用平台"));
        }
        if let Some(qr) = &self.qr {
            if qr.kind == QrKind::Unknown {
                return Err(AppError::invalid("不支持的二维码类型"));
            }
            if qr.kind == QrKind::Group && qr.expires_at.is_none() {
                return Err(AppError::invalid("普通群二维码必须填写过期时间"));
            }
            // 上限是 9999 年，防止超出数据库能保存的范围
            if qr
                .expires_at
                .is_some_and(|t| !(0..253_402_300_800).contains(&t))
            {
                return Err(AppError::invalid("过期时间不正确"));
            }
        }
        Ok(GroupInput {
            name,
            number: text("群号", self.number, 64)?,
            ..self
        })
    }
}

pub async fn list_groups(State(app): State<Arc<App>>) -> Result<Json<Vec<GroupView>>> {
    let now = now();
    let rows = store::groups(&app).await?;
    Ok(Json(
        rows.into_iter()
            .map(|g| {
                let platforms = g.platforms();
                let kind = g.qr_kind();
                GroupView {
                    id: g.id,
                    qr_image_url: g.qr_image.as_ref().map(|id| app.image_url(id)),
                    qr_status: kind.map(|_| qr_status(g.qr_expires_at, now)),
                    fields: GroupInput {
                        name: g.name,
                        number: g.number,
                        platforms,
                        sort: g.sort,
                        qr: kind.zip(g.qr_image).map(|(kind, image)| QrInput {
                            kind,
                            image,
                            expires_at: g.qr_expires_at,
                        }),
                    },
                }
            })
            .collect(),
    ))
}

#[derive(Serialize)]
pub struct Created {
    id: i64,
}

pub async fn create_group(
    State(app): State<Arc<App>>,
    Extension(admin): Extension<Admin>,
    ApiJson(body): ApiJson<GroupInput>,
) -> Result<(StatusCode, Json<Created>)> {
    let g = body.check()?;
    let mut tx = app.pool.begin().await?;
    let id = save_group(&mut tx, None, &g).await?;
    let detail = json!({ "id": id, "group": g });
    audit(&mut *tx, &admin.username, "group.create", detail).await?;
    tx.commit().await?;
    Ok((StatusCode::CREATED, Json(Created { id })))
}

pub async fn update_group(
    State(app): State<Arc<App>>,
    Extension(admin): Extension<Admin>,
    Path(id): Path<i64>,
    ApiJson(body): ApiJson<GroupInput>,
) -> Result<StatusCode> {
    let g = body.check()?;
    let mut tx = app.pool.begin().await?;
    save_group(&mut tx, Some(id), &g).await?;
    let detail = json!({ "id": id, "group": g });
    audit(&mut *tx, &admin.username, "group.update", detail).await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

/// `id` 为 `None` 时新增，否则整体替换。
async fn save_group(
    tx: &mut sqlx::PgTransaction<'_>,
    id: Option<i64>,
    g: &GroupInput,
) -> Result<i64> {
    let sql = match id {
        None => {
            "INSERT INTO community_groups
               (name, number, platforms, sort, qr_kind, qr_image, qr_expires_at)
             VALUES ($1, $2, $3, $4, $5, $6, to_timestamp($7)) RETURNING id"
        }
        Some(_) => {
            "UPDATE community_groups SET name = $1, number = $2, platforms = $3, sort = $4,
               qr_kind = $5, qr_image = $6, qr_expires_at = to_timestamp($7)
             WHERE id = $8 RETURNING id"
        }
    };
    let platforms: Vec<&str> = g.platforms.iter().map(|p| p.as_str()).collect();
    let qr = g.qr.as_ref();
    let mut query = sqlx::query_scalar(sql)
        .bind(&g.name)
        .bind(&g.number)
        .bind(platforms)
        .bind(g.sort)
        .bind(qr.map(|q| tag(&q.kind)))
        .bind(qr.map(|q| &q.image))
        .bind(qr.and_then(|q| q.expires_at).map(|t| t as f64));
    if let Some(id) = id {
        query = query.bind(id);
    }
    query
        .fetch_optional(&mut **tx)
        .await?
        .ok_or_else(AppError::not_found)
}

pub async fn delete_group(
    State(app): State<Arc<App>>,
    Extension(admin): Extension<Admin>,
    Path(id): Path<i64>,
) -> Result<StatusCode> {
    let mut tx = app.pool.begin().await?;
    let name: String =
        sqlx::query_scalar("DELETE FROM community_groups WHERE id = $1 RETURNING name")
            .bind(id)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or_else(AppError::not_found)?;
    let detail = json!({ "id": id, "name": name });
    audit(&mut *tx, &admin.username, "group.delete", detail).await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

// ---- 工具展示 ----

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ToolInput {
    id: String,
    enabled: bool,
    featured: bool,
    /// 覆盖清单里的分类。
    #[serde(default)]
    category: Option<Category>,
}

#[derive(Serialize)]
pub struct ToolView {
    #[serde(flatten)]
    fields: ToolInput,
    /// 清单里的名称和分类。清单里没有这个工具时为空。
    name: Option<String>,
    catalog_category: Option<String>,
}

/// 清单里的全部工具加上各自的展示设置，按展示顺序排列。
pub async fn list_tools(State(app): State<Arc<App>>) -> Result<Json<Vec<ToolView>>> {
    let catalog = app.catalog.get().await;
    let in_catalog = catalog.as_ref().map_or(&[][..], |c| &c.info.tools);
    let mut tools: Vec<ToolView> = store::tool_displays(&app)
        .await?
        .into_iter()
        .map(|t| {
            let known = in_catalog.iter().find(|c| c.id == t.id);
            ToolView {
                name: known.map(|c| c.name.clone()),
                catalog_category: known.map(|c| c.category.clone()),
                fields: ToolInput {
                    id: t.id,
                    enabled: t.enabled,
                    featured: t.featured,
                    category: t.category,
                },
            }
        })
        .collect();
    let configured: HashSet<String> = tools.iter().map(|t| t.fields.id.clone()).collect();
    let rest = in_catalog.iter().filter(|c| !configured.contains(&c.id));
    tools.extend(rest.map(|c| ToolView {
        name: Some(c.name.clone()),
        catalog_category: Some(c.category.clone()),
        fields: ToolInput {
            id: c.id.clone(),
            enabled: true,
            featured: false,
            category: None,
        },
    }));
    Ok(Json(tools))
}

/// 整体替换，列表的顺序就是展示顺序。
pub async fn put_tools(
    State(app): State<Arc<App>>,
    Extension(admin): Extension<Admin>,
    ApiJson(tools): ApiJson<Vec<ToolInput>>,
) -> Result<StatusCode> {
    let mut seen = HashSet::new();
    for t in &tools {
        check_tool_id(&t.id)?;
        if !seen.insert(&t.id) {
            return Err(AppError::invalid(format!("工具 {} 重复了", t.id)));
        }
    }
    let mut tx = app.pool.begin().await?;
    sqlx::query("DELETE FROM tool_display")
        .execute(&mut *tx)
        .await?;
    for (sort, t) in (0i32..).zip(&tools) {
        sqlx::query("INSERT INTO tool_display VALUES ($1, $2, $3, $4, $5)")
            .bind(&t.id)
            .bind(t.enabled)
            .bind(sort)
            .bind(t.featured)
            .bind(t.category.as_ref().map(tag))
            .execute(&mut *tx)
            .await?;
    }
    audit(&mut *tx, &admin.username, "tools.update", json!(tools)).await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

// ---- 首页提醒 ----

#[derive(Serialize)]
pub struct Overview {
    reminders: Vec<Reminder>,
    catalog: Option<catalog::Info>,
}

#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
enum Reminder {
    GroupQrExpiring { name: String, expires_at: i64 },
    GroupQrExpired { name: String, expires_at: i64 },
    CatalogMissing,
    CatalogExpiring { expires_at: i64 },
    CatalogExpired { expires_at: i64 },
}

pub async fn overview(State(app): State<Arc<App>>) -> Result<Json<Overview>> {
    let now = now();
    let mut reminders = Vec::new();
    let catalog = app.catalog.get().await.map(|c| c.info.clone());
    match catalog.as_ref().map(|c| c.expires_at) {
        None => reminders.push(Reminder::CatalogMissing),
        Some(expires_at) if expires_at <= now => {
            reminders.push(Reminder::CatalogExpired { expires_at })
        }
        Some(expires_at) if expires_at - now <= CATALOG_WARN_SECS => {
            reminders.push(Reminder::CatalogExpiring { expires_at })
        }
        Some(_) => {}
    }
    for g in store::groups(&app).await? {
        let Some(expires_at) = g.qr_expires_at.filter(|_| g.qr_image.is_some()) else {
            continue;
        };
        let name = g.name;
        match qr_status(Some(expires_at), now) {
            QrStatus::Expired => reminders.push(Reminder::GroupQrExpired { name, expires_at }),
            QrStatus::Expiring => reminders.push(Reminder::GroupQrExpiring { name, expires_at }),
            QrStatus::Ok => {}
        }
    }
    Ok(Json(Overview { reminders, catalog }))
}

// ---- 统计 ----

#[derive(Deserialize)]
pub struct StatsQuery {
    #[serde(default = "thirty")]
    days: i32,
    #[serde(default = "install")]
    action: EventAction,
}
fn thirty() -> i32 {
    30
}
fn install() -> EventAction {
    EventAction::Install
}

#[derive(Serialize)]
pub struct Stats {
    total: Counts,
    /// 按次数从多到少。
    tools: Vec<ToolStats>,
    /// 失败原因，最多 10 条。
    failures: Vec<Failure>,
    /// 每天的次数，没有数据的日期不返回。
    daily: Vec<Daily>,
}

/// 成功率 = 成功 / (成功 + 失败)，用户取消的不算。由界面计算。
#[derive(Serialize, FromRow)]
struct Counts {
    success: i64,
    failure: i64,
    cancelled: i64,
}

#[derive(Serialize, FromRow)]
struct ToolStats {
    tool_id: String,
    #[sqlx(flatten)]
    #[serde(flatten)]
    counts: Counts,
}

#[derive(Serialize, FromRow)]
struct Daily {
    day: String,
    #[sqlx(flatten)]
    #[serde(flatten)]
    counts: Counts,
}

#[derive(Serialize, FromRow)]
struct Failure {
    tool_id: String,
    error_kind: String,
    platform: String,
    count: i64,
}

/// 拼出统计语句：`$1` 是天数（含今天），`$2` 是动作。
macro_rules! stats_sql {
    ($columns:literal, $tail:literal) => {
        concat!(
            "SELECT ",
            $columns,
            " coalesce(sum(count) FILTER (WHERE result = 'success'), 0)::bigint AS success,
              coalesce(sum(count) FILTER (WHERE result = 'failure'), 0)::bigint AS failure,
              coalesce(sum(count) FILTER (WHERE result = 'cancelled'), 0)::bigint AS cancelled
             FROM install_stats
             WHERE day > (now() AT TIME ZONE 'Asia/Shanghai')::date - $1 AND action = $2 ",
            $tail
        )
    };
}

pub async fn stats(
    State(app): State<Arc<App>>,
    Query(q): Query<StatsQuery>,
) -> Result<Json<Stats>> {
    let days = q.days.clamp(1, 365);
    let action = tag(&q.action);
    let total = sqlx::query_as(stats_sql!("", ""))
        .bind(days)
        .bind(&action)
        .fetch_one(&app.pool)
        .await?;
    let tools = sqlx::query_as(stats_sql!(
        "tool_id,",
        "GROUP BY tool_id ORDER BY sum(count) DESC, tool_id"
    ))
    .bind(days)
    .bind(&action)
    .fetch_all(&app.pool)
    .await?;
    let daily = sqlx::query_as(stats_sql!("day::text AS day,", "GROUP BY 1 ORDER BY 1"))
        .bind(days)
        .bind(&action)
        .fetch_all(&app.pool)
        .await?;
    let failures = sqlx::query_as(
        "SELECT tool_id, error_kind, platform, sum(count)::bigint AS count FROM install_stats
         WHERE day > (now() AT TIME ZONE 'Asia/Shanghai')::date - $1 AND action = $2
           AND result = 'failure'
         GROUP BY 1, 2, 3 ORDER BY 4 DESC, 1, 2, 3 LIMIT 10",
    )
    .bind(days)
    .bind(&action)
    .fetch_all(&app.pool)
    .await?;
    Ok(Json(Stats {
        total,
        tools,
        failures,
        daily,
    }))
}

// ---- 操作日志 ----

#[derive(Deserialize)]
pub struct AuditQuery {
    /// 返回比这个 id 更早的记录，用来翻页。
    before: Option<i64>,
}

#[derive(Serialize, FromRow)]
pub struct AuditEntry {
    id: i64,
    at: i64,
    actor: String,
    action: String,
    detail: Value,
}

/// 从新到旧，每次最多 50 条。
pub async fn audit_log(
    State(app): State<Arc<App>>,
    Query(q): Query<AuditQuery>,
) -> Result<Json<Vec<AuditEntry>>> {
    Ok(Json(
        sqlx::query_as(
            "SELECT id, extract(epoch FROM at)::bigint AS at, actor, action, detail
             FROM audit_log WHERE $1::bigint IS NULL OR id < $1 ORDER BY id DESC LIMIT 50",
        )
        .bind(q.before)
        .fetch_all(&app.pool)
        .await?,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn qr_warning_starts_two_days_before() {
        assert_eq!(qr_status(None, 0), QrStatus::Ok);
        assert_eq!(qr_status(Some(QR_WARN_SECS + 1), 0), QrStatus::Ok);
        assert_eq!(qr_status(Some(QR_WARN_SECS), 0), QrStatus::Expiring);
        assert_eq!(qr_status(Some(1), 0), QrStatus::Expiring);
        assert_eq!(qr_status(Some(0), 0), QrStatus::Expired);
    }

    #[test]
    fn text_is_trimmed_and_limited() {
        assert_eq!(text("x", Some("  a ".into()), 1).unwrap().unwrap(), "a");
        assert_eq!(text("x", Some("  ".into()), 1).unwrap(), None);
        assert!(text("x", Some("ab".into()), 1).is_err());
        assert!(text("x", Some("a\nb".into()), 9).is_err());
    }
}
