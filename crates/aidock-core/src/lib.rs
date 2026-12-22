//! AIDock 安装引擎。
//!
//! * 清单：解析与校验（[`recipe`]）、签名与验签（[`catalog`]）、内置清单（[`builtin`]）、在线更新（[`online`]）。
//! * 下载与解压：[`download`]（多镜像、断点续传、SHA-256）、[`archive`]。
//! * 安装：[`engine`] 负责编排；[`runtime`] 管理私有 Node，[`git`] 管理私有 Git（Windows），[`npm`] 安装 npm 包并生成命令；
//!   [`macapp`] 校验并安装 macOS 的 dmg / zip / pkg，[`msix`] 和 [`winapp`] 负责 Windows 的 MSIX 与 exe / msi。
//! * 使用：[`launch`] 打开装好的工具，[`doctor`] 诊断环境，[`disk`] 检查空间。
//! * 后台：[`remote`] 获取客服、交流群等配置，上报用户同意过的匿名统计。
//! * 状态：[`detect`] 检测是否已安装，[`command`] 查找命令行工具，[`state`] 记录安装信息，[`paths`] 管理 `~/.aidock/bin` 与 PATH。
//!
//! 尚未实现（M2 后续）：从微软商店接口下载、官方脚本与网页快捷方式。

pub mod archive;
pub mod builtin;
pub mod catalog;
pub mod command;
pub mod detect;
pub mod disk;
pub mod doctor;
pub mod download;
pub mod engine;
pub mod env;
pub mod git;
pub mod launch;
pub mod macapp;
pub mod msix;
pub mod msstore;
pub mod npm;
pub mod online;
pub mod paths;
pub mod powershell;
pub mod recipe;
pub mod remote;
pub mod runtime;
pub mod state;
pub mod winapp;

pub use aidock_types as types;
