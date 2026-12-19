//! pulse-panel：面板程序。不带参数时启动；`version` 只打印版本；`plan`、`certs` 是运维命令。

use std::process::ExitCode;

use pulse_panel::config::Config;
use pulse_panel::state::AppState;
use tokio_util::sync::CancellationToken;

/// 静态编译用的 musl 自带分配器对 64 KB 这样的大块每次都向系统现要现还，转发时每次读都要分配缓冲，
/// 开销很大；小块又一直攒着，高峰过后内存降不下来。jemalloc 复用释放的内存，后台线程再把空了
/// 一阵的部分还给系统。
#[global_allocator]
static ALLOC: tikv_jemallocator::Jemalloc = tikv_jemallocator::Jemalloc;

fn main() -> ExitCode {
    let cmd = std::env::args().nth(1);
    match cmd.as_deref() {
        None => {}
        Some("version" | "--version" | "-V") => {
            println!("{}", env!("CARGO_PKG_VERSION"));
            return ExitCode::SUCCESS;
        }
        Some("plan" | "certs") => {}
        Some(_) => {
            eprintln!("用法: pulse-panel [version | plan | certs]");
            eprintln!("  不带参数   启动面板");
            eprintln!("  plan       列出每个节点会收到的配置（只读，不改库）");
            eprintln!("  certs      申请缺少或快到期的证书后退出");
            return ExitCode::FAILURE;
        }
    }
    tracing_subscriber::fmt().with_env_filter(tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into())).with_ansi(false).init();
    let rt = match tokio::runtime::Builder::new_multi_thread().enable_all().build() {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("无法启动运行时: {e}");
            return ExitCode::FAILURE;
        }
    };
    let job = async {
        match cmd.as_deref() {
            Some("plan") => plan().await,
            Some("certs") => certs().await,
            _ => run().await,
        }
    };
    match rt.block_on(job) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            tracing::error!("{e}");
            ExitCode::FAILURE
        }
    }
}

async fn run() -> Result<(), String> {
    let config = Config::from_env()?;
    let db = open(&config).await?;
    let listener = tokio::net::TcpListener::bind(config.listen).await.map_err(|e| format!("监听 {}: {e}", config.listen))?;
    tracing::info!(addr = %config.listen, version = env!("CARGO_PKG_VERSION"), "面板启动");
    let ca = pulse_panel::ca::NodeCa::load_or_create(&config.node_ca_cert, &config.node_ca_key);
    let state = AppState::new(db, config);
    match ca.and_then(|ca| state.hub.init(ca)) {
        Ok(()) => {}
        // 没有 CA 节点连不上，但网页、订阅、商店照常
        Err(e) => tracing::error!("节点通道未启用: {e}"),
    }
    let app = pulse_panel::http::router(state.clone());
    let stop = CancellationToken::new();
    pulse_panel::jobs::start(&state, &stop);
    pulse_panel::hub::start(&state, &stop);
    let nodes = pulse_panel::hub::handler(&state);
    let server = tokio::spawn(pulse_panel::server::serve(listener, app, nodes, stop.clone()));
    if let Some(addr) = state.config.metrics_listen {
        tokio::spawn(pulse_panel::metrics::serve(addr, state.clone(), stop.clone()));
    }
    shutdown_signal().await;
    tracing::info!("面板退出");
    stop.cancel();
    let _ = server.await;
    Ok(())
}

/// 连库并执行未跑过的迁移。
async fn open(config: &Config) -> Result<sqlx::PgPool, String> {
    let db = pulse_panel::db::connect(&config.database_url).await.map_err(|e| format!("连不上数据库: {e}"))?;
    pulse_panel::db::migrate(&db).await?;
    Ok(db)
}

/// 只读：不升级表结构，只查。
async fn plan() -> Result<(), String> {
    let config = Config::from_env()?;
    let db = pulse_panel::db::connect(&config.database_url).await.map_err(|e| format!("连不上数据库: {e}"))?;
    let snap = pulse_panel::nodecfg::Snapshot::load(&db, config.listen.port()).await.map_err(|e| e.to_string())?;
    print!("{}", pulse_panel::plan::render(&snap));
    Ok(())
}

async fn certs() -> Result<(), String> {
    let config = Config::from_env()?;
    let db = open(&config).await?;
    let state = AppState::new(db, config);
    let issued = pulse_panel::jobs::certs::run(&state, None).await?;
    let snap = pulse_panel::nodecfg::Snapshot::load(&state.db, state.config.listen.port()).await.map_err(|e| e.to_string())?;
    let missing: Vec<String> = pulse_panel::jobs::certs::needed_names(&snap).into_iter().filter(|n| !snap.certs.contains_key(n)).collect();
    println!("新签发 {} 个: {}", issued.len(), issued.join(", "));
    if missing.is_empty() {
        println!("所有需要的证书都已就绪");
        Ok(())
    } else {
        Err(format!("仍缺 {} 个证书: {}（看上面的日志；失败的域名按 1、2、4… 小时退避，可稍后重跑）", missing.len(), missing.join(", ")))
    }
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
