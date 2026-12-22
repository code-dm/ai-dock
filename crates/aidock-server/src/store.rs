//! 客服、交流群、工具展示的读取，公开接口和管理接口共用。

use aidock_types::{CommunityGroup, GroupQr, Platform, QrKind, Support, ToolDisplay};
use serde::de::DeserializeOwned;
use sqlx::FromRow;

use crate::App;
use crate::error::{AppError, Result};

#[derive(FromRow)]
pub struct SupportRow {
    pub wechat: Option<String>,
    pub wechat_qr: Option<String>,
    pub phone: Option<String>,
    pub hours: Option<String>,
    pub wecom_url: Option<String>,
}

pub async fn support(app: &App) -> Result<SupportRow> {
    Ok(
        sqlx::query_as("SELECT wechat, wechat_qr, phone, hours, wecom_url FROM support")
            .fetch_one(&app.pool)
            .await?,
    )
}

pub async fn public_support(app: &App) -> Result<Support> {
    let s = support(app).await?;
    Ok(Support {
        wechat: s.wechat,
        wechat_qr_url: s.wechat_qr.map(|id| app.image_url(&id)),
        phone: s.phone,
        hours: s.hours,
        wecom_url: s.wecom_url,
    })
}

#[derive(FromRow)]
pub struct GroupRow {
    pub id: i64,
    pub name: String,
    pub number: Option<String>,
    platforms: Vec<String>,
    pub sort: i32,
    qr_kind: Option<String>,
    pub qr_image: Option<String>,
    pub qr_expires_at: Option<i64>,
}

impl GroupRow {
    pub fn platforms(&self) -> Vec<Platform> {
        self.platforms.iter().filter_map(|p| parse(p)).collect()
    }
    pub fn qr_kind(&self) -> Option<QrKind> {
        parse(self.qr_kind.as_ref()?)
    }
}

/// 把数据库里的文本转成枚举，取值与 JSON 接口一致。
fn parse<T: DeserializeOwned>(s: &str) -> Option<T> {
    serde_json::from_value(s.into()).ok()
}

pub async fn groups(app: &App) -> Result<Vec<GroupRow>> {
    Ok(sqlx::query_as(
        "SELECT id, name, number, platforms, sort, qr_kind, qr_image,
           extract(epoch FROM qr_expires_at)::bigint AS qr_expires_at
         FROM community_groups ORDER BY sort, id",
    )
    .fetch_all(&app.pool)
    .await?)
}

pub async fn public_groups(app: &App) -> Result<Vec<CommunityGroup>> {
    let rows = groups(app).await?;
    Ok(rows
        .into_iter()
        .map(|g| CommunityGroup {
            platforms: g.platforms(),
            qr: g
                .qr_kind()
                .zip(g.qr_image.as_ref())
                .map(|(kind, id)| GroupQr {
                    kind,
                    image_url: app.image_url(id),
                    expires_at: g.qr_expires_at,
                }),
            name: g.name,
            number: g.number,
            sort: g.sort,
        })
        .collect())
}

pub async fn tool_displays(app: &App) -> Result<Vec<ToolDisplay>> {
    let rows: Vec<(String, bool, i32, bool, Option<String>)> = sqlx::query_as(
        "SELECT tool_id, enabled, sort, featured, category FROM tool_display ORDER BY sort, tool_id",
    )
    .fetch_all(&app.pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(id, enabled, sort, featured, category)| ToolDisplay {
            id,
            enabled,
            sort,
            featured,
            category: category.and_then(|c| parse(&c)),
        })
        .collect())
}

pub fn check_tool_id(id: &str) -> Result<()> {
    let ok = (1..=64).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
    if ok {
        Ok(())
    } else {
        Err(AppError::invalid("工具 id 只能包含小写字母、数字和连字符"))
    }
}
