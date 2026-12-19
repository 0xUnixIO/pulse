//! 节点上报给面板的数据。计数器都是进程启动以来的累计值，增量由面板计算。

use std::net::{IpAddr, SocketAddr};

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Usage {
    /// 数据面启动时间，Unix 毫秒。变化说明计数器从零重新开始。
    pub started_at: u64,
    /// 当前生效配置的版本号。
    pub revision: u64,
    pub accounts: Vec<AccountUsage>,
    pub listeners: Vec<ListenerUsage>,
    /// 当前打开的入站连接数。
    pub connections: u64,
    /// 因来不及读取而丢掉的访问记录条数。
    pub dropped_access_records: u64,
    /// 下面的网卡字节是否真的测了（只有 Linux 能测）。为 false 时都是 0。
    #[serde(default)]
    pub nic_measured: bool,
    /// 中转线路（原样转发）在本机网卡上的字节，按中转入站标签。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lines: Vec<LineUsage>,
    /// 不属于任何用户或线路的连接（探测、认证失败、反代面板等）在网卡上的字节。
    #[serde(default)]
    pub other_nic: NicBytes,
}

/// 网卡上实际收发的字节：代理的数据加上 TCP/IP 包头、重传、握手和客户端一侧的加密封装。
/// 按每条连接从内核读出（TCP 用 `TCP_INFO`，UDP 按包长加包头），累计值。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NicBytes {
    /// 网卡收到的字节。
    pub rx: u64,
    /// 网卡发出的字节。
    pub tx: u64,
}

/// 一条中转线路在本机网卡上的字节。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LineUsage {
    /// 中转入站标签，与落地上这些用户的账号入站相同。
    pub tag: String,
    pub nic: NicBytes,
}

/// 一个用户在一个入站上的用量。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountUsage {
    pub user: String,
    pub inbound: String,
    /// 客户端发往目标的字节数。
    pub up: u64,
    /// 目标发回客户端的字节数。
    pub down: u64,
    /// 当前打开的代理连接数。
    pub connections: u32,
    /// 当前在用的来源地址。
    pub sources: Vec<IpAddr>,
    /// 这个用户的连接在本机网卡上的字节（客户端一侧和目标一侧都算）。
    #[serde(default)]
    pub nic: NicBytes,
}

/// 按监听端口统计，中转线路靠它计量（中转看不到用户）。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListenerUsage {
    pub tag: String,
    /// 原样转发（中转、透传）的字节数；AnyTLS、Shadowsocks 的流量记在用户名下。
    pub up: u64,
    pub down: u64,
    /// 这个端口上当前打开的连接数，含还没认证完的。
    pub connections: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Network {
    Tcp,
    Udp,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "result", content = "reason", rename_all = "snake_case")]
pub enum Outcome {
    Ok,
    /// 目标是节点本机、内网等不允许访问的地址。
    Blocked,
    /// 解析或连接失败。
    Failed(String),
    /// 超出用户限制被拒。
    Rejected(String),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccessRecord {
    /// 单调递增，读取方用它续读。
    pub seq: u64,
    /// Unix 毫秒。
    pub time: u64,
    pub inbound: String,
    pub user: String,
    pub network: Network,
    /// 真实客户端地址（经中转时取 PROXY 头里的地址）。
    pub source: SocketAddr,
    /// 客户端请求的目标，`host:port`。
    pub destination: String,
    /// 实际连接的地址。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote: Option<IpAddr>,
    #[serde(flatten)]
    pub outcome: Outcome,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccessBatch {
    pub records: Vec<AccessRecord>,
    /// 下次从这里续读。
    pub next: u64,
    /// 请求的起点之后、本批之前被覆盖掉的条数。
    pub missed: u64,
}
