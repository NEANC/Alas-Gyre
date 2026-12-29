//! 用隔离配置启动真实网关和假 WebUI，不连接用户的 ALAS。
use axum::{
    Router,
    extract::ws::{Message, WebSocket, WebSocketUpgrade},
    routing::get,
};
use gyre::{Client, Settings, Status, Transport};
use serde_json::{Value, json};
use std::{
    process::Stdio,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::{
    net::TcpListener,
    process::Command,
    time::{sleep, timeout},
};
use tokio_tungstenite::{connect_async, tungstenite::Error};

/// 内置服务只用临时回环端口，停止后已订阅的客户端也要断开。
#[tokio::test]
async fn embedded_lifetime() {
    let cfg = Settings {
        webui_url: "http://127.0.0.1:1".into(),
        ..Default::default()
    };
    let server = gyre_gateway::Gateway::bind(0).unwrap();
    let port = server.port().unwrap();
    let client = Client::new(&Settings {
        gateway_port: port,
        ..cfg.clone()
    });
    let task = tokio::spawn(server.serve(cfg));
    let mut updates = client.watch();
    let (transport, _) = timeout(Duration::from_millis(800), updates.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(transport, Transport::WebSocket);
    task.abort();
    assert!(task.await.unwrap_err().is_cancelled());
    assert!(
        tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .is_err()
    );
    timeout(Duration::from_secs(5), async {
        while updates.recv().await.unwrap().0 != Transport::Offline {}
    })
    .await
    .unwrap();
}

/// 只接受当前连接下的实例切换和一次启动。
async fn webui(mut socket: WebSocket) {
    let frames = [
        json!({"command":"output","spec":{"type":"buttons","scope":"#pywebio-scope-alas-instance-0","callback_id":"select","buttons":[{"value":0,"color":"aside","label":"demo"}]}}),
        json!({"command":"output","spec":{"type":"buttons","scope":"#pywebio-scope-aside","style":"--aside-AddAlas--","callback_id":"new","buttons":[{"value":0,"color":"aside"}]}}),
        json!({"command":"run_script","task_id":"doc","spec":{"eval":true,"code":"document.visibilityState"}}),
    ];
    for frame in frames {
        socket.send(Message::text(frame.to_string())).await.unwrap();
    }
    while let Some(Ok(Message::Text(message))) = socket.recv().await {
        let event: Value = serde_json::from_str(&message).unwrap();
        if event["event"] != "callback" {
            continue;
        }
        let (shape, color) = match event["task_id"].as_str() {
            Some("select") => {
                let frame = json!({"command":"run_script","spec":{"code":"localStorage.setItem(key, value)","args":{"key":"aside","value":"demo"}}});
                socket.send(Message::text(frame.to_string())).await.unwrap();
                ("secondary", "on")
            }
            Some("on") => ("success", "off"),
            _ => panic!("意外的控制回调"),
        };
        for frame in [
            json!({"command":"output","spec":{"scope":"#pywebio-scope-header_status","content":format!("spinner-border text-{shape}")}}),
            json!({"command":"output","spec":{"scope":"#pywebio-scope-scheduler_btn","type":"buttons","callback_id":color,"buttons":[{"value":0,"color":color}]}}),
        ] {
            socket.send(Message::text(frame.to_string())).await.unwrap();
        }
    }
}

/// 检查两种接口的认证、共享状态、操作结果、切换目标和桌面退出联动。
#[tokio::test]
async fn gateway_roundtrip() {
    let source = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("settings.json");
    let mut cfg = Settings {
        webui_url: format!("http://{}", source.local_addr().unwrap()),
        gateway_port: TcpListener::bind("127.0.0.1:0")
            .await
            .unwrap()
            .local_addr()
            .unwrap()
            .port(),
        ..Default::default()
    };
    let sessions = Arc::new(AtomicUsize::new(0));
    let counter = sessions.clone();
    tokio::spawn(async move {
        let router = Router::new().route(
            "/",
            get(move |ws: WebSocketUpgrade| {
                counter.fetch_add(1, Ordering::Relaxed);
                async move { ws.on_upgrade(webui) }
            }),
        );
        axum::serve(source, router).await.unwrap();
    });
    std::fs::write(&path, serde_json::to_vec(&cfg).unwrap()).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_gyre-gateway"))
        .arg("--desktop")
        .env("GYRE_CONFIG", &path)
        .stdin(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let base = format!("127.0.0.1:{}", cfg.gateway_port);
    for _ in 0..100 {
        assert!(child.try_wait().unwrap().is_none(), "网关提前退出");
        if tokio::net::TcpStream::connect(&base).await.is_ok() {
            break;
        }
        sleep(Duration::from_millis(40)).await;
    }
    let http = reqwest::Client::builder().no_proxy().build().unwrap();
    let post = || http.post(format!("http://{base}/rpc"));
    assert_eq!(post().json(&json!({})).send().await.unwrap().status(), 401);
    assert!(
        matches!(connect_async(format!("ws://{base}/ws")).await,Err(Error::Http(r)) if r.status()==401)
    );
    let client = Client::new(&cfg);
    let mut updates = client.watch();
    timeout(Duration::from_secs(8), async {
        loop {
            let (transport, snapshot) = updates.recv().await.unwrap();
            assert_eq!(transport, Transport::WebSocket);
            if snapshot.error.is_none() {
                assert_eq!(snapshot.instances[0].status, Status::Idle);
                break;
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(
        sessions.load(Ordering::Relaxed),
        1,
        "首次发现应复用原生会话"
    );
    client.probe_local().await.unwrap();
    assert!(
        Client::local(cfg.gateway_port, "wrong-token")
            .probe_local()
            .await
            .is_err()
    );
    client.health().await.unwrap();
    for (method, expected) in [("instances.status", "idle"), ("instances.start", "running")] {
        let reply: Value = post()
            .bearer_auth(&cfg.token)
            .json(&json!({"jsonrpc":"2.0","id":5,"method":method,"params":{"name":"demo"}}))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(reply["id"], 5);
        assert_eq!(reply["result"]["status"], expected, "{reply}");
    }
    let (_, snapshot) = timeout(Duration::from_secs(2), updates.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(snapshot.instances[0].status, Status::Running);
    cfg.webui_url = format!("http://{base}");
    std::fs::write(path, serde_json::to_vec(&cfg).unwrap()).unwrap();
    timeout(Duration::from_secs(6), async {
        while updates.recv().await.unwrap().1.error.is_none() {}
    })
    .await
    .unwrap();
    assert!(client.health().await.is_err());
    drop(child.stdin.take());
    assert!(
        timeout(Duration::from_secs(4), child.wait())
            .await
            .unwrap()
            .unwrap()
            .success()
    );
}
