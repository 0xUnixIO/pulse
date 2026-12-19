//! 面板与节点共用的数据定义：节点配置、上报内容、两者之间的长连接消息。
//!
//! 只有类型和编解码，不含 I/O，面板、节点和以后的客户端都能直接依赖。

pub mod config;
pub mod report;
pub mod wire;
