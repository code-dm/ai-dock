//! AIDock 自身的版本：发布/下线、灰度比例、强制更新。
//!
//! 安装包和更新签名都由 CI 生成。客户端用内置公钥校验更新包，后台只决定给谁推送哪个版本。

use std::collections::BTreeMap;
use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::{Extension, Json};
use semver::Version;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use sqlx::FromRow;
use sqlx::types::Json as Jsonb;

use crate::auth::Admin;
use crate::error::{ApiJson, AppError, Result};
use crate::{App, audit};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Package {
    pub url: String,
    /// Tauri 更新签名（`.sig` 文件的内容）。
    pub signature: String,
}

type Platforms = BTreeMap<String, Package>;

/// 平台名称与 `latest.json` 一致。
const PLATFORMS: [&str; 4] = [
    "darwin-aarch64",
    "darwin-x86_64",
    "windows-x86_64",
    "windows-aarch64",
];

#[derive(Debug, Clone, FromRow, Serialize)]
pub struct Release {
    pub id: i64,
    pub version: String,
    pub notes: String,
    pub platforms: Jsonb<Platforms>,
    pub published: bool,
    pub rollout_percent: i32,
    pub mandatory: bool,
    pub created_at: i64,
    /// 第一次发布的时间，RFC 3339 格式。
    pub published_at: Option<String>,
}

/// 查询 [`Release`] 所需的列。
macro_rules! select_release {
    ($tail:literal) => {
        concat!(
            "SELECT id, version, notes, platforms, published, rollout_percent, mandatory,
               extract(epoch FROM created_at)::bigint AS created_at,
               to_char(published_at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"') AS published_at
             FROM releases ",
            $tail
        )
    };
}

/// Tauri updater 的"动态"返回格式，另外多一个 `mandatory`（客户端从 `raw_json` 读取）。
#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct Update {
    pub version: String,
    pub url: String,
    pub signature: String,
    pub notes: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pub_date: Option<String>,
    pub mandatory: bool,
}

pub async fn published(app: &App) -> Result<Vec<Release>> {
    Ok(sqlx::query_as(select_release!("WHERE published"))
        .fetch_all(&app.pool)
        .await?)
}

/// 选出应该推送的版本：对这个客户端可见的、比当前版本新的、最高的一个。
pub fn select(
    published: &[Release],
    platform: &str,
    current: &Version,
    bucket: Option<u8>,
) -> Option<Update> {
    let visible: Vec<(Version, &Release, &Package)> = published
        .iter()
        .filter_map(|r| {
            let version = Version::parse(&r.version).ok()?;
            let package = r.platforms.get(platform)?;
            (version > *current && in_rollout(&r.version, bucket, r.rollout_percent))
                .then_some((version, r, package))
        })
        .collect();
    // 跳过的版本里有强制更新时，更新到最新版也是强制的
    let mandatory = visible.iter().any(|(_, r, _)| r.mandatory);
    let (_, release, package) = visible.into_iter().max_by(|a, b| a.0.cmp(&b.0))?;
    Some(Update {
        version: release.version.clone(),
        url: package.url.clone(),
        signature: package.signature.clone(),
        notes: release.notes.clone(),
        pub_date: release.published_at.clone(),
        mandatory,
    })
}

/// 客户端自己随机选一个 0-99 的整数，保存下来每次都带上；100 个人里就有一个相同，不能用来识别用户。
///
/// - 同一个客户端对同一个版本的结果不变；调高比例时，已经能看到的不会变成看不到。
/// - 按版本号错开，避免每次都是同一批人先更新。
/// - 没有带 `bucket` 的请求只能看到全量发布的版本。
fn in_rollout(version: &str, bucket: Option<u8>, percent: i32) -> bool {
    if percent >= 100 {
        return true;
    }
    let Some(bucket) = bucket else {
        return false;
    };
    let h = Sha256::digest(version);
    let offset = i32::from(u16::from_be_bytes([h[0], h[1]]));
    (i32::from(bucket) + offset) % 100 < percent
}

pub async fn list(State(app): State<Arc<App>>) -> Result<Json<Vec<Release>>> {
    let mut all: Vec<Release> = sqlx::query_as(select_release!(""))
        .fetch_all(&app.pool)
        .await?;
    all.sort_by_key(|r| std::cmp::Reverse(Version::parse(&r.version).ok()));
    Ok(Json(all))
}

/// 格式与 CI 生成的 `latest.json` 相同，后台可以直接粘贴它的内容。
#[derive(Deserialize)]
pub struct NewRelease {
    version: String,
    #[serde(default)]
    notes: String,
    platforms: Platforms,
}

impl NewRelease {
    fn check(&self) -> Result<()> {
        let version =
            Version::parse(&self.version).map_err(|_| AppError::invalid("版本号应形如 1.2.3"))?;
        if !version.build.is_empty() || self.version.len() > 32 {
            return Err(AppError::invalid("版本号应形如 1.2.3"));
        }
        if self.notes.chars().count() > 5000 {
            return Err(AppError::invalid("更新说明最多 5000 个字"));
        }
        if self.platforms.is_empty() {
            return Err(AppError::invalid("至少要有一个平台的更新包"));
        }
        for (name, p) in &self.platforms {
            if !PLATFORMS.contains(&name.as_str()) {
                return Err(AppError::invalid(format!("不支持的平台 {name}")));
            }
            if !p.url.starts_with("https://") || p.url.len() > 1000 {
                return Err(AppError::invalid(format!(
                    "{name} 的下载地址必须以 https:// 开头"
                )));
            }
            if p.signature.trim().is_empty() || p.signature.len() > 2000 {
                return Err(AppError::invalid(format!("{name} 缺少更新签名")));
            }
        }
        Ok(())
    }
}

/// 登记一个版本。登记后还没有发布，客户端看不到。
pub async fn create(
    State(app): State<Arc<App>>,
    Extension(admin): Extension<Admin>,
    ApiJson(body): ApiJson<NewRelease>,
) -> Result<(StatusCode, Json<Release>)> {
    body.check()?;
    let mut tx = app.pool.begin().await?;
    let id: i64 = sqlx::query_scalar(
        "INSERT INTO releases (version, notes, platforms) VALUES ($1, $2, $3) RETURNING id",
    )
    .bind(&body.version)
    .bind(body.notes.trim())
    .bind(Jsonb(&body.platforms))
    .fetch_one(&mut *tx)
    .await?;
    let detail = json!({ "version": body.version });
    audit(&mut *tx, &admin.username, "release.create", detail).await?;
    let release = sqlx::query_as(select_release!("WHERE id = $1"))
        .bind(id)
        .fetch_one(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok((StatusCode::CREATED, Json(release)))
}

/// 只修改填写了的项。版本号和安装包登记后不能改，填错了就删除重新登记。
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Patch {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    published: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    rollout_percent: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    mandatory: Option<bool>,
}

pub async fn update(
    State(app): State<Arc<App>>,
    Extension(admin): Extension<Admin>,
    Path(id): Path<i64>,
    ApiJson(patch): ApiJson<Patch>,
) -> Result<Json<Release>> {
    if patch
        .rollout_percent
        .is_some_and(|p| !(0..=100).contains(&p))
    {
        return Err(AppError::invalid("灰度比例应为 0 到 100"));
    }
    let mut tx = app.pool.begin().await?;
    sqlx::query(
        "UPDATE releases SET
           published = coalesce($2, published),
           rollout_percent = coalesce($3, rollout_percent),
           mandatory = coalesce($4, mandatory),
           published_at = CASE WHEN $2 THEN coalesce(published_at, now()) ELSE published_at END
         WHERE id = $1",
    )
    .bind(id)
    .bind(patch.published)
    .bind(patch.rollout_percent)
    .bind(patch.mandatory)
    .execute(&mut *tx)
    .await?;
    let release: Release = sqlx::query_as(select_release!("WHERE id = $1"))
        .bind(id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(AppError::not_found)?;
    let detail = json!({ "version": release.version, "changes": patch });
    audit(&mut *tx, &admin.username, "release.update", detail).await?;
    tx.commit().await?;
    Ok(Json(release))
}

pub async fn delete(
    State(app): State<Arc<App>>,
    Extension(admin): Extension<Admin>,
    Path(id): Path<i64>,
) -> Result<StatusCode> {
    let mut tx = app.pool.begin().await?;
    let (version, published): (String, bool) =
        sqlx::query_as("SELECT version, published FROM releases WHERE id = $1 FOR UPDATE")
            .bind(id)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or_else(AppError::not_found)?;
    if published {
        return Err(AppError::new(
            StatusCode::CONFLICT,
            "published",
            "请先下线，再删除",
        ));
    }
    sqlx::query("DELETE FROM releases WHERE id = $1")
        .bind(id)
        .execute(&mut *tx)
        .await?;
    let detail = json!({ "version": version });
    audit(&mut *tx, &admin.username, "release.delete", detail).await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn release(version: &str, percent: i32, mandatory: bool) -> Release {
        let package = Package {
            url: format!("https://example.com/{version}"),
            signature: "sig".into(),
        };
        Release {
            id: 0,
            version: version.into(),
            notes: String::new(),
            platforms: Jsonb([("windows-x86_64".to_string(), package)].into()),
            published: true,
            rollout_percent: percent,
            mandatory,
            created_at: 0,
            published_at: None,
        }
    }

    fn pick(all: &[Release], current: &str, bucket: Option<u8>) -> Option<(String, bool)> {
        let current = Version::parse(current).unwrap();
        select(all, "windows-x86_64", &current, bucket).map(|u| (u.version, u.mandatory))
    }

    #[test]
    fn picks_highest_newer_version() {
        let all = [
            release("0.9.0", 100, false),
            release("0.10.0", 100, false),
            release("0.10.1-beta.1", 0, false),
        ];
        assert_eq!(pick(&all, "0.8.0", None), Some(("0.10.0".into(), false)));
        assert_eq!(pick(&all, "0.10.0", Some(0)), None);
        assert_eq!(pick(&all, "1.0.0", Some(0)), None);
        assert!(select(&all, "darwin-aarch64", &Version::new(0, 1, 0), None).is_none());
    }

    #[test]
    fn rollout_is_exact_stable_and_grows() {
        for version in ["1.0.0", "1.0.1", "2.3.4"] {
            let hit = |p| -> Vec<u8> {
                (0..100)
                    .filter(|b| in_rollout(version, Some(*b), p))
                    .collect()
            };
            assert_eq!(hit(0).len(), 0);
            assert_eq!(hit(10).len(), 10);
            assert_eq!(hit(100).len(), 100);
            assert!(hit(10).iter().all(|b| hit(30).contains(b)));
        }
        // 不同版本先更新的是不同的人（个别版本可能碰巧相同）
        let first: std::collections::HashSet<_> = (0..20)
            .map(|n| (0..100).find(|b| in_rollout(&format!("1.{n}.0"), Some(*b), 1)))
            .collect();
        assert!(first.len() > 10, "{first:?}");
        // 没有带 bucket
        assert!(!in_rollout("1.0.0", None, 99));
        assert!(in_rollout("1.0.0", None, 100));
    }

    #[test]
    fn users_outside_rollout_get_the_previous_version() {
        let all = [release("1.1.0", 100, false), release("1.2.0", 10, true)];
        let mut got = [0, 0];
        for b in 0..100 {
            match pick(&all, "1.0.0", Some(b)).unwrap() {
                (v, true) if v == "1.2.0" => got[0] += 1,
                (v, false) if v == "1.1.0" => got[1] += 1,
                other => panic!("{other:?}"),
            }
        }
        assert_eq!(got, [10, 90]);
    }

    #[test]
    fn skipping_over_a_mandatory_version_stays_mandatory() {
        let all = [release("1.1.0", 100, true), release("1.2.0", 100, false)];
        assert_eq!(pick(&all, "1.0.0", None), Some(("1.2.0".into(), true)));
        assert_eq!(pick(&all, "1.1.0", None), Some(("1.2.0".into(), false)));
    }
}
