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

/// 监听地址变更后先释放旧端口，再按已确认的配置重新监听。
async fn run() -> Result<()> {
    loop {
        let cfg = Settings::load()?;
        let server = Gateway::standalone(&cfg)?;
        if std::env::args().nth(1).is_none() {
            println!(
                "Alas-Gyre  {}  /ws  /rpc\n配置文件  {}",
                cfg.listen_addr(),
                gyre::config_path()?.display()
            );
        }
        server.serve(cfg).await?;
    }
}

/// 重载监听器时保留同一退出信号。
#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    tokio::select! {
        result = run() => result,
        _ = shutdown() => Ok(()),
    }
}
