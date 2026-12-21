//! AIDock 安装引擎。
//!
//! 已有：环境探测、清单校验、清单集合的签名与验签、`~/.aidock/bin` 与用户 PATH 管理。
//! 下载、厂商签名校验、各平台执行器、安装检测在 M2 实现。

pub mod catalog;
pub mod env;
pub mod paths;
pub mod recipe;

pub use aidock_types as types;
