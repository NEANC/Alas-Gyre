//! 用隔离配置启动真实网关和假 WebUI，不连接用户的 ALAS。
use axum::{
    Router,
    extract::ws::{Message, WebSocket, WebSocketUpgrade},
    routing::get,
};
use futures_util::{SinkExt, StreamExt};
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
use tokio_tungstenite::{
    connect_async,
    tungstenite::{Error, client::IntoClientRequest},
};

type Socket =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

/// 通过真实握手传递令牌，不复用桌面客户端的订阅逻辑。
async fn open(base: &str, token: &str) -> Socket {
    let mut req = format!("ws://{base}/ws").into_client_request().unwrap();
    req.headers_mut()
        .insert("authorization", format!("Bearer {token}").parse().unwrap());
    connect_async(req).await.unwrap().0
}

/// 读取一条响应或通知，避免订阅失败时一直等待。
async fn receive(socket: &mut Socket) -> Value {
    let value = timeout(Duration::from_secs(2), socket.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    serde_json::from_str(value.to_text().unwrap()).unwrap()
}

/// 每次调用都要求关联到发出的请求，额外通知会使测试失败。
async fn rpc(socket: &mut Socket, method: &str) -> Value {
    let body = json!({"jsonrpc":"2.0","id":9,"method":method,"params":{"name":"demo"}});
    socket
        .send(tokio_tungstenite::tungstenite::Message::text(
            body.to_string(),
        ))
        .await
        .unwrap();
    let reply = receive(socket).await;
    assert_eq!(reply["id"], 9, "{reply}");
    reply
}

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
    let mut reader = open(&base, &cfg.readonly_token).await;
    let mut one_shot = open(&base, &cfg.token).await;
    let mut canceled = open(&base, &cfg.readonly_token).await;
    assert_eq!(
        rpc(&mut one_shot, "instances.list").await["result"]["instances"][0]["status"],
        "idle"
    );
    assert_eq!(
        rpc(&mut canceled, "instances.subscribe").await["result"]["read_only"],
        true
    );
    assert_eq!(
        rpc(&mut canceled, "instances.unsubscribe").await["result"]["subscribed"],
        false
    );
    for method in [
        "system.health",
        "instances.list",
        "instances.status",
        "instances.start",
        "instances.stop",
        "instances.restart",
    ] {
        let ws_reply = rpc(&mut reader, method).await;
        let http_reply: Value = post()
            .bearer_auth(&cfg.readonly_token)
            .json(&json!({"jsonrpc":"2.0","id":9,"method":method,"params":{"name":"demo"}}))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(ws_reply, http_reply);
        if matches!(
            method,
            "instances.start" | "instances.stop" | "instances.restart"
        ) {
            assert_eq!(ws_reply["error"]["code"], -32003);
        } else {
            assert!(ws_reply.get("result").is_some(), "{ws_reply}");
        }
    }
    let unsupported: Value = post()
        .bearer_auth(&cfg.token)
        .json(&json!({"jsonrpc":"2.0","id":8,"method":"instances.subscribe"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(unsupported["error"]["code"], -32601);
    assert_eq!(sessions.load(Ordering::Relaxed), 1);
    assert_eq!(
        rpc(&mut reader, "instances.subscribe").await["result"]["instances"][0]["name"],
        "demo"
    );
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
    let push = receive(&mut reader).await;
    assert_eq!(push["method"], "instances.changed");
    assert_eq!(push["params"]["read_only"], true);
    for socket in [&mut one_shot, &mut canceled] {
        assert!(
            timeout(Duration::from_millis(120), socket.next())
                .await
                .is_err()
        );
    }
    cfg.webui_url = format!("http://{base}");
    std::fs::write(&path, serde_json::to_vec(&cfg).unwrap()).unwrap();
    timeout(Duration::from_secs(6), async {
        while updates.recv().await.unwrap().1.error.is_none() {}
    })
    .await
    .unwrap();
    assert!(client.health().await.is_err());
    let old_read = Client::local(cfg.gateway_port, &cfg.readonly_token);
    cfg.readonly_token = gyre::new_token();
    std::fs::write(&path, serde_json::to_vec(&cfg).unwrap()).unwrap();
    assert!(old_read.probe().await.is_err());
    Client::local(cfg.gateway_port, &cfg.readonly_token)
        .probe()
        .await
        .unwrap();
    timeout(Duration::from_secs(3), async {
        while let Some(Ok(msg)) = reader.next().await {
            if msg.is_close() {
                break;
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(
        rpc(&mut one_shot, "system.health").await["result"]["online"],
        false
    );
    cfg.token = gyre::new_token();
    std::fs::write(&path, serde_json::to_vec(&cfg).unwrap()).unwrap();
    assert!(client.probe().await.is_err());
    Client::new(&cfg).probe().await.unwrap();
    cfg.gateway_bind = "127.0.0.2".parse().unwrap();
    cfg.gateway_port = TcpListener::bind((cfg.gateway_bind, 0))
        .await
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    std::fs::write(&path, serde_json::to_vec(&cfg).unwrap()).unwrap();
    timeout(Duration::from_secs(4), async {
        while Client::new(&cfg).probe_local().await.is_err() {
            assert!(child.try_wait().unwrap().is_none());
            sleep(Duration::from_millis(80)).await;
        }
    })
    .await
    .unwrap();
    assert!(tokio::net::TcpStream::connect(&base).await.is_err());
    drop(child.stdin.take());
    assert!(
        timeout(Duration::from_secs(4), child.wait())
            .await
            .unwrap()
            .unwrap()
            .success()
    );
}
