//! pulse-node：节点程序。
//!
//! 不带参数时启动节点：先按本地保存的上一份配置开始服务，再连面板等新配置。
//! 连不上面板不影响已有配置继续服务。

/// 静态编译用的 musl 自带分配器对 64 KB 这样的大块每次都向系统现要现还，转发时每次读都要分配缓冲，
/// 开销很大；小块又一直攒着，高峰过后内存降不下来。jemalloc 复用释放的内存，后台线程再把空了
/// 一阵的部分还给系统。
#[global_allocator]
static ALLOC: tikv_jemallocator::Jemalloc = tikv_jemallocator::Jemalloc;

mod agent;
mod cli;
mod handler;
mod identity;
mod logs;
mod metrics;
mod node;
mod settings;
mod store;
mod update;

use std::process::ExitCode;
use std::sync::Arc;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Some(cmd) = args.first() {
        return cli::run(cmd, &args[1..]);
    }
    let logs = logs::init();
    let rt = match tokio::runtime::Builder::new_multi_thread().enable_all().build() {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("无法启动运行时: {e}");
            return ExitCode::FAILURE;
        }
    };
    rt.block_on(async move {
        let settings = match settings::Settings::from_env() {
            Ok(s) => s,
            Err(e) => {
                tracing::error!("{e}");
                return ExitCode::FAILURE;
            }
        };
        let node = Arc::new(node::Node::new(settings, logs));
        node.restore();
        tracing::info!(version = VERSION, server = %node.settings.panel_addr, "节点启动");
        let agent = tokio::spawn(agent::run(node.clone()));
        if let Some(addr) = node.settings.metrics_addr {
            let isp = Arc::new(metrics::IspLatency::default());
            tokio::spawn(isp.clone().run());
            tokio::spawn(metrics::serve(addr, node.clone(), isp));
        }
        let code = tokio::select! {
            code = node.exit_requested() => code,
            _ = shutdown_signal() => ExitCode::SUCCESS,
        };
        agent.abort();
        node.core.shutdown();
        tracing::info!("节点退出");
        code
    })
}

async fn shutdown_signal() {
    use tokio::signal::unix::{SignalKind, signal};
    let (Ok(mut term), Ok(mut int)) = (signal(SignalKind::terminate()), signal(SignalKind::interrupt())) else {
        std::future::pending::<()>().await;
        return;
    };
    tokio::select! {
        _ = term.recv() => {}
        _ = int.recv() => {}
    }
}
