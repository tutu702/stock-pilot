//! 扶摇(同花顺官方金融数据 API)数据源适配器。
//!
//! 分三层:
//!
//! * `client` —— HTTP 客户端: 认证、信封解包、分页、批量上限、限频节流。
//!   只取原始行, **不做任何单位/代码换算**。
//! * `mapping` —— 纯函数: 时区(北京零点)、单位(股→手)、代码格式、字段双兜。
//!   单测集中在这里。
//! * `provider` —— Provider 实现: 把原始行组装成项目类型, 并缓存全市场快照。
//!
//! 文档: https://fuyao.aicubes.cn/docs

pub mod client;
pub mod mapping;
pub mod provider;

pub use client::{FuyaoClient, FuyaoError, StatementKind, BASE_URL, HISTORICAL_BATCH_LIMIT};
pub use provider::FuyaoProvider;
