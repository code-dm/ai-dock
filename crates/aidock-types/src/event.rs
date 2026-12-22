//! 匿名安装统计（`POST /api/v1/events`）。
//!
//! 只有下面这些字段，不包含用户、设备或 IP 信息。服务端收到其他字段会直接拒绝。

use serde::{Deserialize, Serialize};

use crate::recipe::Platform;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InstallEvent {
    /// 工具 id，与清单一致。
    pub tool_id: String,
    pub action: EventAction,
    pub result: EventResult,
    /// 失败原因的类别。`result` 为 `failure` 时必填，其他情况不能填。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_kind: Option<EventErrorKind>,
    pub platform: Platform,
    /// AIDock 版本号，例如 `0.1.0`。
    pub app_version: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum EventAction {
    Install,
    Update,
    Uninstall,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum EventResult {
    Success,
    Failure,
    Cancelled,
}

/// 失败类别。前几项与 `aidock-core` 的 `ErrorKind` 名称一致。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum EventErrorKind {
    /// 应用正在运行。
    Running,
    Network,
    Space,
    /// 另一个安装正在进行。
    Busy,
    /// 厂商签名校验不通过。
    Signature,
    /// 系统版本或平台不支持。
    Unsupported,
    Other,
}
