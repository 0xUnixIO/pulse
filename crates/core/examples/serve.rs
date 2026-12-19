//! 本地调试用：按 JSON 配置启动数据面。
//!
//! serve <config.json> [<cert.pem> <key.pem> <证书域名>] [--allow-private]
//! 给了证书文件时把它加进配置的 `certificates`。配置文件修改时间变化时自动重新应用。

use std::time::{Duration, SystemTime};

use pulse_api::config::{Certificate, NodeConfig};
use pulse_core::{Core, CoreOptions, EgressOptions};

/// 静态编译用的 musl 自带分配器对 64 KB 这样的大块每次都向系统现要现还，转发时每次读都要分配缓冲，
/// 开销很大；小块又一直攒着，高峰过后内存降不下来。jemalloc 复用释放的内存，后台线程再把空了
/// 一阵的部分还给系统。
#[global_allocator]
static ALLOC: tikv_jemallocator::Jemalloc = tikv_jemallocator::Jemalloc;

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt().with_env_filter(tracing_subscriber::EnvFilter::from_default_env()).init();
    let args: Vec<String> = std::env::args().filter(|a| a != "--allow-private").collect();
    let block_private = !std::env::args().any(|a| a == "--allow-private");
    if args.len() != 2 && args.len() != 5 {
        eprintln!("usage: serve <config.json> [<cert.pem> <key.pem> <cert-name>] [--allow-private]");
        std::process::exit(2);
    }
    let extra = (args.len() == 5).then(|| Certificate {
        names: vec![args[4].clone()],
        chain: std::fs::read_to_string(&args[2]).expect("证书文件"),
        key: std::fs::read_to_string(&args[3]).expect("私钥文件"),
    });
    let core = Core::new(CoreOptions { egress: EgressOptions { block_private, ..Default::default() }, ..Default::default() });
    let mut seen: Option<SystemTime> = None;
    let print_nic = std::env::var_os("SERVE_PRINT_NIC").is_some();
    let mut ticks = 0u32;
    loop {
        ticks += 1;
        // 每 5 秒打印一次网卡计量的累计值，核对计量用。
        if print_nic && ticks.is_multiple_of(10) {
            let u = core.usage();
            let (urx, utx) = u.accounts.iter().fold((0, 0), |(r, t), a| (r + a.nic.rx, t + a.nic.tx));
            let payload: u64 = u.accounts.iter().map(|a| a.up + a.down).sum();
            println!("nic user_rx={urx} user_tx={utx} other_rx={} other_tx={} payload={payload}", u.other_nic.rx, u.other_nic.tx);
        }
        let modified = std::fs::metadata(&args[1]).and_then(|m| m.modified()).ok();
        if modified != seen {
            seen = modified;
            let mut cfg: NodeConfig = serde_json::from_slice(&std::fs::read(&args[1]).unwrap()).expect("配置 JSON");
            cfg.certificates.extend(extra.clone());
            match core.apply(&cfg) {
                Ok(r) => println!("applied revision {} warnings {:?}", r.revision, r.warnings),
                Err(e) => println!("apply failed: {e}"),
            }
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
}
