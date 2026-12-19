//! Shadowsocks 2022 入站（TCP）。协议在 tunnel-proto 的 `ss` 里，这里只做准入、记录和转发。

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use pulse_api::report::{Network, Outcome};
use tokio::io::{AsyncRead, AsyncWrite};
use tunnel_proto::ss::{self, Accepted, Server};

use crate::nic::{self, MeteredTcp, Owner};
use crate::outbound::DialError;
use crate::relay::{Meter, relay};
use crate::state::Shared;
use crate::users::Account;

/// 一个 SS 入站：方法、服务端 PSK，以及用户 PSK → 账号。
pub(crate) type SsInbound = Server<Arc<Account>>;

/// 握手最多等这么久。
const HANDSHAKE: Duration = Duration::from_secs(30);

/// `owner` 是客户端这条连接的网卡计量归属，认证出用户后定下来。
pub(crate) async fn serve_tcp<S>(conn: S, source: SocketAddr, inbound: Arc<SsInbound>, shared: Arc<Shared>, owner: &Owner)
where
    S: AsyncRead + AsyncWrite + Unpin + Send,
{
    let Accepted { user: account, target, stream } = match inbound.accept(conn, HANDSHAKE).await {
        Ok(a) => a,
        Err(conn) => return ss::linger(conn).await,
    };
    nic::assign(owner, &account.counters.nic);
    let lease = match account.admit(source.ip()) {
        Ok(l) => l,
        Err(e) => {
            shared.access.record(&account, Network::Tcp, source, target.to_string(), None, Outcome::Rejected(e.to_string()));
            return;
        }
    };
    match shared.egress.connect(&target).await {
        Ok((remote, addr)) => {
            shared.access.record(&account, Network::Tcp, source, target.to_string(), Some(addr.ip()), Outcome::Ok);
            let remote = MeteredTcp::new(remote, nic::owned(&account.counters.nic), &shared.nic);
            relay(stream, remote, Meter::User(&lease), shared.idle(), lease.ended()).await;
        }
        Err(e) => {
            let outcome = match e {
                DialError::Blocked => Outcome::Blocked,
                e => Outcome::Failed(e.to_string()),
            };
            shared.access.record(&account, Network::Tcp, source, target.to_string(), None, outcome);
        }
    }
}
