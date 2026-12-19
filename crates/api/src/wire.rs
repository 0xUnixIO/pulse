//! 面板与节点之间的长连接。
//!
//! 节点主动连面板的公开端口，面板按首字节分流：TLS 握手来自节点，明文 HTTP 是 Cloudflare 回源。
//! 双向 TLS，节点出示注册时面板签发的证书，面板以证书确定节点身份，消息里的自述只作参考。
//!
//! 连上后双方随时可以发消息，每条是 4 字节大端长度加一段 JSON。节点先发 [`Hello`]，
//! 面板看到配置版本不是最新就下发 [`Call::Apply`]。之后：
//!
//! - 用量：节点定期发累计值 [`UsageReport`]，面板用上一次的累计值算增量。
//!   重复、迟到的报告和断线重连都不会多算或漏算，只有进程崩溃前最后一个周期会丢。
//! - 访问记录：节点一次发一批 [`AccessBatch`]，面板写库后回 [`PanelMessage::AccessAck`]，
//!   节点才发下一批；断线后从最后确认的位置续发。
//! - 请求：面板发 [`Request`]，节点回同一 `id` 的 [`Reply`]；跟随日志、路由追踪这类请求
//!   先发若干 [`Item`] 再回 `Reply`，面板可以随时 [`PanelMessage::Cancel`]。
//! - 保活：面板定期 `Ping`，节点回 `Pong`；任一方向长时间收不到消息就断开重连。

use std::time::Duration;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::config::NodeConfig;
use crate::report::{AccessBatch, Usage};

/// 协议版本。不兼容的改动才加一；加字段、加消息不用改。
pub const PROTOCOL: u32 = 1;

/// 单条消息上限。最大的是带证书的完整配置，几万用户时约几 MB。
pub const MAX_FRAME: usize = 64 << 20;

/// 面板发 Ping 的间隔。
pub const PING_INTERVAL: Duration = Duration::from_secs(15);

/// 这么久收不到对方任何消息就认为连接已死。
pub const DEAD_AFTER: Duration = Duration::from_secs(45);

/// 节点主动上报用量的间隔。
pub const USAGE_INTERVAL: Duration = Duration::from_secs(30);

/// 节点发给面板的消息。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum NodeMessage {
    Hello(Hello),
    Usage(UsageReport),
    Access(AccessBatch),
    Reply(Reply),
    Item(Item),
    Pong { nonce: u64 },
}

/// 面板发给节点的消息。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum PanelMessage {
    Request(Request),
    /// 取消一个还没答复的请求。节点不再发它的 `Item`，仍会回一个 `Reply`。
    Cancel {
        id: u64,
    },
    /// 访问记录已写入到 `next` 之前，可以发下一批。
    AccessAck {
        next: u64,
    },
    Ping {
        nonce: u64,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hello {
    pub protocol: u32,
    /// 节点程序版本。
    pub version: String,
    /// 节点进程启动时间，Unix 毫秒。
    pub started_at: u64,
    /// 当前生效的配置版本，0 表示还没有配置。
    pub revision: u64,
    pub hostname: String,
    /// 如 `x86_64-linux`，自升级时选对应的程序。
    pub target: String,
}

/// 累计用量。`started_at` 与上一份相同时，面板只接受 `seq` 更大的报告。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct UsageReport {
    pub seq: u64,
    #[serde(flatten)]
    pub usage: Usage,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Request {
    pub id: u64,
    #[serde(flatten)]
    pub call: Call,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "call", rename_all = "snake_case")]
pub enum Call {
    /// 整体替换配置，答复 [`Answer::Applied`]。失败时节点继续用原配置。
    Apply(Box<NodeConfig>),
    /// 答复 [`Answer::Status`]。
    Status,
    /// 立即上报一次用量，答复 [`Answer::Usage`]。
    Usage,
    /// 断开这些用户的全部连接，答复 [`Answer::Kicked`]。
    Kick { users: Vec<String> },
    /// 最近的程序日志；`follow` 时继续以 [`StreamItem::Log`] 推送新日志直到取消。
    Logs { lines: u32, follow: bool },
    /// 下载新版本、校验后替换自身并重启。答复 [`Answer::Done`] 后进程退出，由 systemd 拉起。
    Update(UpdateRequest),
    /// 节点生成新的身份密钥，答复 [`Answer::Csr`]。私钥留在节点上，等 `InstallIdentity`。
    RenewIdentity,
    /// 换上面板签发的新身份证书（与 `RenewIdentity` 生成的私钥配对），下次连面板起使用。
    InstallIdentity { chain: String },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Reply {
    pub id: u64,
    #[serde(with = "reply_result")]
    pub result: Result<Answer, String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "answer", rename_all = "snake_case")]
pub enum Answer {
    Done,
    Applied(ApplyReport),
    Status(Box<Status>),
    Usage(UsageReport),
    Kicked {
        /// 当时确有连接、已被断开的用户。
        users: Vec<String>,
    },
    /// PEM 格式的证书签名请求。
    Csr {
        csr: String,
    },
}

/// 流式请求的中间结果。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Item {
    pub id: u64,
    #[serde(flatten)]
    pub item: StreamItem,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "item", rename_all = "snake_case")]
pub enum StreamItem {
    Log { line: String },
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApplyReport {
    pub revision: u64,
    /// 没有阻止生效、但需要人看的问题，如某个用户的凭据重复被跳过。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Status {
    pub version: String,
    /// Unix 毫秒。
    pub started_at: u64,
    pub revision: u64,
    /// 上一次下发配置的结果；生效的仍是 `revision`。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_apply_error: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
    pub connections: u64,
    pub listeners: Vec<ListenerStatus>,
    pub certificates: Vec<CertificateStatus>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListenerStatus {
    pub tag: String,
    pub port: u16,
    /// 这个端口上当前打开的连接数。
    pub connections: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CertificateStatus {
    pub names: Vec<String>,
    /// 叶子证书 DER 的 SHA-256，十六进制。面板据此确认节点用的是哪一张。
    pub sha256: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateRequest {
    pub version: String,
    pub url: String,
    /// 程序文件的 SHA-256，十六进制。
    pub sha256: String,
}

/// 编码一条消息：4 字节大端长度加 JSON。
pub fn encode<T: Serialize>(msg: &T) -> Result<Vec<u8>, FrameError> {
    let mut buf = vec![0; 4];
    serde_json::to_writer(&mut buf, msg).map_err(FrameError::Json)?;
    let len = buf.len() - 4;
    if len > MAX_FRAME {
        return Err(FrameError::TooLarge(len));
    }
    buf[..4].copy_from_slice(&(len as u32).to_be_bytes());
    Ok(buf)
}

/// 从长度头得到消息体长度。
pub fn frame_len(header: [u8; 4]) -> Result<usize, FrameError> {
    let len = u32::from_be_bytes(header) as usize;
    if len > MAX_FRAME {
        return Err(FrameError::TooLarge(len));
    }
    Ok(len)
}

pub fn decode<T: DeserializeOwned>(body: &[u8]) -> Result<T, FrameError> {
    serde_json::from_slice(body).map_err(FrameError::Json)
}

#[derive(Debug, thiserror::Error)]
pub enum FrameError {
    #[error("消息长度 {0} 超过上限")]
    TooLarge(usize),
    #[error("消息格式错误: {0}")]
    Json(serde_json::Error),
}

/// `Result<Answer, String>` 编成 `{"ok": {...}}` 或 `{"error": "..."}`。
mod reply_result {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    use super::Answer;

    #[derive(Serialize, Deserialize)]
    #[serde(rename_all = "snake_case")]
    enum Repr<T> {
        Ok(T),
        Error(String),
    }

    pub fn serialize<S: Serializer>(v: &Result<Answer, String>, s: S) -> Result<S::Ok, S::Error> {
        match v {
            Ok(a) => Repr::Ok(a),
            Err(e) => Repr::Error(e.clone()),
        }
        .serialize(s)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Result<Answer, String>, D::Error> {
        Ok(match Repr::<Answer>::deserialize(d)? {
            Repr::Ok(a) => Ok(a),
            Repr::Error(e) => Err(e),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn round_trip<T: Serialize + DeserializeOwned + PartialEq + std::fmt::Debug>(msg: &T) -> serde_json::Value {
        let frame = encode(msg).unwrap();
        let len = frame_len(frame[..4].try_into().unwrap()).unwrap();
        assert_eq!(len, frame.len() - 4);
        let back: T = decode(&frame[4..]).unwrap();
        assert_eq!(&back, msg);
        serde_json::from_slice(&frame[4..]).unwrap()
    }

    #[test]
    fn messages_have_stable_shapes() {
        let j = round_trip(&NodeMessage::Hello(Hello {
            protocol: PROTOCOL,
            version: "1.0.0".into(),
            started_at: 1,
            revision: 0,
            hostname: "n".into(),
            target: "x86_64-linux".into(),
        }));
        assert_eq!(j["type"], "hello");

        let j = round_trip(&PanelMessage::Request(Request { id: 9, call: Call::Kick { users: vec!["a".into()] } }));
        assert_eq!((j["type"].as_str(), j["id"].as_u64(), j["call"].as_str()), (Some("request"), Some(9), Some("kick")));

        let j = round_trip(&PanelMessage::Request(Request { id: 1, call: Call::Apply(Box::default()) }));
        assert_eq!(j["call"], "apply");
        assert_eq!(j["revision"], 0);

        let j = round_trip(&NodeMessage::Reply(Reply { id: 1, result: Ok(Answer::Kicked { users: vec![] }) }));
        assert_eq!(j["result"]["ok"]["answer"], "kicked");
        let j = round_trip(&NodeMessage::Reply(Reply { id: 2, result: Err("端口被占用".into()) }));
        assert_eq!(j["result"]["error"], "端口被占用");

        let j = round_trip(&NodeMessage::Item(Item { id: 3, item: StreamItem::Log { line: "x".into() } }));
        assert_eq!((j["item"].as_str(), j["line"].as_str()), (Some("log"), Some("x")));

        let j = round_trip(&NodeMessage::Usage(UsageReport { seq: 4, usage: Usage { started_at: 5, ..Default::default() } }));
        assert_eq!((j["seq"].as_u64(), j["started_at"].as_u64()), (Some(4), Some(5)));
    }

    #[test]
    fn oversized_frames_are_refused() {
        assert!(matches!(frame_len(((MAX_FRAME + 1) as u32).to_be_bytes()), Err(FrameError::TooLarge(_))));
    }
}
