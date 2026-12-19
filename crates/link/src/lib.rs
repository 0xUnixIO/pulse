//! 面板与节点之间长连接的底层，两端共用：
//!
//! - [`tls`]：双向 TLS 配置。信任面板的节点 CA；节点出示注册时签发的证书，面板据证书的 CN 认节点。
//! - [`frame`]：按 [`pulse_api::wire`] 的格式读写消息。

pub mod frame;
pub mod tls;

#[derive(Debug, thiserror::Error)]
pub enum LinkError {
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Frame(#[from] pulse_api::wire::FrameError),
}
