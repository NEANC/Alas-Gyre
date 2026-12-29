use anyhow::Result;
use gyre::Settings;
use gyre_gateway::Gateway;
use std::io::Read;

/// 保留旧版桌面管道退出方式，独立运行时监听 Ctrl+C。
async fn shutdown() {
    if std::env::args().nth(1).as_deref() == Some("--desktop") {
        let (tx, rx) = tokio::sync::oneshot::channel();
        std::thread::spawn(move || {
            let _ = std::io::stdin().read(&mut [0]);
            let _ = tx.send(());
        });
        let _ = rx.await;
    } else {
        let _ = tokio::signal::ctrl_c().await;
    }
}

/// 独立进程只负责加载配置、启动服务和处理退出信号。
#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    let cfg = Settings::load()?;
    let server = Gateway::bind(cfg.gateway_port)?;
    if std::env::args().nth(1).is_none() {
        println!(
            "Alas-Gyre  127.0.0.1:{}  /ws  /rpc\n配置文件  {}",
            server.port()?,
            gyre::config_path()?.display()
        );
    }
    tokio::select! {
        result = server.serve(cfg) => result,
        _ = shutdown() => Ok(()),
    }
}
