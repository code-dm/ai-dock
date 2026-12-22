//! 后台下发的公开配置：客服信息、交流群、工具展示。
//!
//! 与已签名的清单（[`crate::Catalog`]）不同，这里的内容没有签名，只能影响展示，
//! 不能决定下载什么、怎么安装。
//!
//! 兼容约定：旧客户端会收到新服务端的数据，所以这里不使用 `deny_unknown_fields`，
//! 缺少的字段取默认值，不认识的枚举值也不会报错。

use serde::{Deserialize, Deserializer, Serialize};

use crate::recipe::{Category, Platform};

/// `GET /api/v1/config` 的返回内容。
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct PublicConfig {
    pub support: Support,
    /// 已按展示顺序排好。
    pub groups: Vec<CommunityGroup>,
    /// 已按展示顺序排好。没有列出的工具按默认方式展示：启用、不推荐、排在最后。
    pub tools: Vec<ToolDisplay>,
}

/// 客服信息。没有填写的项不返回，客户端不显示。
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Support {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wechat: Option<String>,
    /// 微信二维码图片地址。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wechat_qr_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub phone: Option<String>,
    /// 工作时间，例如"工作日 9:00-18:00"。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hours: Option<String>,
    /// 企业微信客服链接（https）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wecom_url: Option<String>,
}

/// 一个交流群。
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct CommunityGroup {
    pub name: String,
    /// 群号。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub number: Option<String>,
    /// 在哪些平台上显示。服务端总是完整列出，不认识的平台会被忽略。
    #[serde(deserialize_with = "known_only")]
    pub platforms: Vec<Platform>,
    pub sort: i32,
    /// 群二维码。没有上传或已过期时不返回，客户端改为显示群号或客服入口。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub qr: Option<GroupQr>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupQr {
    pub kind: QrKind,
    pub image_url: String,
    /// 过期时间（Unix 秒）。普通群二维码一定有。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<i64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum QrKind {
    /// 企业微信活码（推荐，长期有效）。
    Wecom,
    /// 个人号二维码，由客服拉人进群。
    Personal,
    /// 普通群二维码，只有 7 天有效期，必须填写过期时间。
    Group,
    /// 以后新增的类型，旧客户端按普通图片显示。
    #[serde(other)]
    Unknown,
}

impl GroupQr {
    /// 是否已过期。普通群二维码没有过期时间时，也当作已过期。
    pub fn expired(&self, now: i64) -> bool {
        match self.expires_at {
            Some(t) => now >= t,
            None => self.kind == QrKind::Group,
        }
    }
}

impl PublicConfig {
    /// 去掉已过期的群二维码。服务端返回前会调用；客户端使用本地缓存的配置时也要调用。
    pub fn hide_expired_qr(&mut self, now: i64) {
        for g in &mut self.groups {
            if g.qr.as_ref().is_some_and(|q| q.expired(now)) {
                g.qr = None;
            }
        }
    }
}

/// 一个工具的展示方式，和已签名的清单分开存放。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolDisplay {
    /// 工具 id，与清单一致。
    pub id: String,
    #[serde(default = "yes")]
    pub enabled: bool,
    #[serde(default)]
    pub sort: i32,
    /// 是否放在推荐位。
    #[serde(default)]
    pub featured: bool,
    /// 覆盖清单里的分类；没有或不认识时沿用清单里的。
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "known_or_none"
    )]
    pub category: Option<Category>,
}

fn yes() -> bool {
    true
}

/// 能识别就返回值，不能识别的内容保留为 `Other`，不报错。
#[derive(Deserialize)]
#[serde(untagged)]
enum Lenient<T> {
    Known(T),
    Other(serde::de::IgnoredAny),
}

impl<T> Lenient<T> {
    fn known(self) -> Option<T> {
        match self {
            Lenient::Known(v) => Some(v),
            Lenient::Other(_) => None,
        }
    }
}

fn known_only<'de, D: Deserializer<'de>, T: Deserialize<'de>>(d: D) -> Result<Vec<T>, D::Error> {
    let items = Vec::<Lenient<T>>::deserialize(d)?;
    Ok(items.into_iter().filter_map(Lenient::known).collect())
}

fn known_or_none<'de, D: Deserializer<'de>, T: Deserialize<'de>>(
    d: D,
) -> Result<Option<T>, D::Error> {
    Ok(Option::<Lenient<T>>::deserialize(d)?.and_then(Lenient::known))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_client_accepts_new_server_data() {
        let json = r#"{
            "banner": {"text": "以后新增的字段"},
            "support": {"wechat": "example", "email": "new@example.com"},
            "groups": [{
                "name": "一群", "platforms": ["windows", "harmony"], "color": "red",
                "qr": {"kind": "hologram", "image_url": "https://example.com/a.png", "size": 3}
            }],
            "tools": [
                {"id": "chatgpt", "category": "video", "badge": "热门"},
                {"id": "codex", "enabled": false, "category": "coding"},
                {"id": "kimi", "category": null}
            ]
        }"#;
        let c: PublicConfig = serde_json::from_str(json).unwrap();
        assert_eq!(c.support.wechat.as_deref(), Some("example"));
        assert_eq!(c.groups[0].platforms, [Platform::Windows]);
        assert_eq!(c.groups[0].qr.as_ref().unwrap().kind, QrKind::Unknown);
        assert!(c.tools[0].enabled);
        assert_eq!(c.tools[0].category, None);
        assert!(!c.tools[1].enabled);
        assert_eq!(c.tools[1].category, Some(Category::Coding));
        assert_eq!(c.tools[2].category, None);

        assert_eq!(
            serde_json::from_str::<PublicConfig>("{}").unwrap(),
            PublicConfig::default()
        );
    }

    #[test]
    fn expired_qr_is_hidden_but_group_stays() {
        let qr = |kind, expires_at| {
            Some(GroupQr {
                kind,
                image_url: "https://example.com/a.png".into(),
                expires_at,
            })
        };
        let group = |qr| CommunityGroup {
            name: "群".into(),
            qr,
            ..Default::default()
        };
        let mut c = PublicConfig {
            groups: vec![
                group(qr(QrKind::Group, Some(100))),
                group(qr(QrKind::Group, Some(101))),
                group(qr(QrKind::Group, None)),
                group(qr(QrKind::Wecom, None)),
            ],
            ..Default::default()
        };
        c.hide_expired_qr(100);
        let shown: Vec<bool> = c.groups.iter().map(|g| g.qr.is_some()).collect();
        assert_eq!(shown, [false, true, false, true]);
    }
}
