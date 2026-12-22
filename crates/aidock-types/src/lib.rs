//! 客户端、命令行和服务端共用的数据类型。

pub mod catalog;
pub mod config;
pub mod event;
pub mod recipe;

pub use catalog::{CATALOG_SCHEMA, Catalog, SignedCatalog};
pub use config::{CommunityGroup, GroupQr, PublicConfig, QrKind, Support, ToolDisplay};
pub use event::{EventAction, EventErrorKind, EventResult, InstallEvent};
pub use recipe::*;
