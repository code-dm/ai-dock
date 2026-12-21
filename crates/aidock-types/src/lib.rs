//! 客户端、命令行和服务端共用的数据类型。

pub mod catalog;
pub mod recipe;

pub use catalog::{CATALOG_SCHEMA, Catalog, SignedCatalog};
pub use recipe::*;
