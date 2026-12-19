//! 各模块共用的表和 JSON 格式。JSON 字段名、省略规则与 Go 面板的结构体标签一致，前端不用改。
//!
//! 线上库是从 SQLite 迁来的，很多列没有 NOT NULL，查询统一用 COALESCE 兜底。

pub mod inbound;
pub mod node;
pub mod settings;
pub mod user;

pub use inbound::{Host, Inbound};
pub use node::Node;
pub use user::{User, UserInbound};

pub(crate) fn is_false(b: &bool) -> bool {
    !*b
}

pub(crate) fn is_zero_i32(n: &i32) -> bool {
    *n == 0
}
