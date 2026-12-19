//! 处理面板的请求。每个请求一个任务；会话断开或面板取消时停止。

use std::sync::Arc;
use std::time::Duration;

use pulse_api::wire::{Answer, Call, Item, NodeMessage, Reply, Request, StreamItem};
use tokio::sync::broadcast::error::RecvError;
use tokio_util::sync::CancellationToken;

use crate::agent::{Outbox, Requests};
use crate::node::Node;
use crate::update;

pub async fn handle(node: Arc<Node>, req: Request, out: Outbox, cancel: CancellationToken, requests: Requests) {
    let id = req.id;
    let exit_after = matches!(req.call, Call::Update(_));
    let result = tokio::select! {
        r = dispatch(&node, id, req.call, &out, &cancel) => r,
        _ = cancel.cancelled() => Err("cancelled".into()),
    };
    let ok = result.is_ok();
    if let Err(e) = &result {
        tracing::warn!(request = id, "请求失败: {e}");
    }
    let _ = out.send(&NodeMessage::Reply(Reply { id, result })).await;
    requests.lock().remove(&id);
    if exit_after && ok {
        // 让答复先发出去，再退出由 systemd 拉起新版本。
        tokio::time::sleep(Duration::from_millis(500)).await;
        node.request_exit(0);
    }
}

async fn dispatch(node: &Arc<Node>, id: u64, call: Call, out: &Outbox, cancel: &CancellationToken) -> Result<Answer, String> {
    match call {
        Call::Apply(cfg) => {
            let node = node.clone();
            // 绑定端口、解析证书是同步操作，放到阻塞线程里做。
            tokio::task::spawn_blocking(move || node.apply(&cfg)).await.map_err(|e| e.to_string())?.map(Answer::Applied)
        }
        Call::Status => Ok(Answer::Status(Box::new(node.status()))),
        Call::Usage => Ok(Answer::Usage(node.usage_report())),
        Call::Kick { users } => {
            let users = node.core.kick(&users);
            if !users.is_empty() {
                tracing::info!(?users, "已断开用户的连接");
            }
            Ok(Answer::Kicked { users })
        }
        Call::Logs { lines, follow } => logs(node, id, lines as usize, follow, out, cancel).await,
        Call::Update(req) => update::install(&req).await.map(|()| Answer::Done),
        Call::RenewIdentity => node.identity.renew(&node.settings.node_id).map(|csr| Answer::Csr { csr }),
        Call::InstallIdentity { chain } => node.identity.install(&node.settings, &chain).map(|()| Answer::Done).inspect(|_| {
            tracing::info!("新的身份证书已保存，下次连面板起使用");
        }),
    }
}

/// 先发最近的日志；`follow` 时继续推送新日志，直到面板取消。
async fn logs(node: &Node, id: u64, lines: usize, follow: bool, out: &Outbox, cancel: &CancellationToken) -> Result<Answer, String> {
    let mut rx = node.logs.subscribe();
    let send = |line: String| async move { out.send(&NodeMessage::Item(Item { id, item: StreamItem::Log { line } })).await.map_err(|e| e.to_string()) };
    for line in node.logs.recent(lines) {
        send(line).await?;
    }
    if !follow {
        return Ok(Answer::Done);
    }
    loop {
        tokio::select! {
            _ = cancel.cancelled() => return Ok(Answer::Done),
            line = rx.recv() => match line {
                Ok(line) => send(line).await?,
                Err(RecvError::Lagged(n)) => send(format!("…… 跳过了 {n} 行 ……")).await?,
                Err(RecvError::Closed) => return Ok(Answer::Done),
            },
        }
    }
}
