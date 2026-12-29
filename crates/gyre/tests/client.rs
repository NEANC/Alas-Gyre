use axum::{
    Json, Router,
    extract::ws::{Message, WebSocket, WebSocketUpgrade},
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
    routing::{get, post},
};
use gyre::{Action, Client, Settings, Status, Transport};
use serde_json::{Value, json};
use std::{
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::{net::TcpListener, time::timeout};

/// 仅监听临时回环端口，测试结束时随运行时关闭。
async fn serve(router: Router) -> Client {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let settings = Settings {
        gateway_port: listener.local_addr().unwrap().port(),
        token: "test-secret".into(),
        ..Default::default()
    };
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    Client::new(&settings)
}

/// 自定义网关使用自己的凭据，WS 握手失败时通过 HTTP 确认网关身份。
#[tokio::test]
async fn detect_custom_gateway_while_alas_is_offline() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let cfg = Settings {
        gateway_url: format!("ws://{}/ws", listener.local_addr().unwrap()),
        gateway_token: "test-secret".into(),
        ..Default::default()
    };
    let router = Router::new().route(
        "/rpc",
        post(
            |headers: HeaderMap, Json(request): Json<Value>| async move {
                check(&headers, &request);
                assert_eq!(request["method"], "system.health");
                Json(reply(&request, json!({"online":false,"error":"ALAS 离线"})))
            },
        ),
    );
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let client = Client::custom(&cfg).unwrap().unwrap();
    client.probe().await.unwrap();
    assert!(client.health().await.is_err());
}

/// 本机端口被无关服务占用时，自动检测不得向该服务发送本地令牌。
#[tokio::test]
async fn local_detection_rejects_unrelated_servers() {
    let client = serve(Router::new().fallback(|headers: HeaderMap| async move {
        assert!(!headers.contains_key("authorization"));
        StatusCode::OK
    }))
    .await;
    assert!(client.probe_local().await.is_err());
}

/// 需要有效的健康响应，不能将成功握手或格式不正确的响应算作独立网关。
#[tokio::test]
async fn probe_rejects_invalid_health_response() {
    let client = serve(Router::new().route(
        "/rpc",
        post(|Json(request): Json<Value>| async move {
            Json(reply(&request, json!({"online":"true"})))
        }),
    ))
    .await;
    assert!(client.probe().await.is_err());
}

/// 核对两种传输的认证和请求格式。
fn check(headers: &HeaderMap, request: &Value) {
    assert_eq!(headers["authorization"], "Bearer test-secret");
    assert_eq!(request["jsonrpc"], "2.0");
    assert!(request["id"].is_u64());
}

/// 读取一次请求并验证其方法。
async fn read(socket: &mut WebSocket, headers: &HeaderMap, method: &str) -> Value {
    let message = socket.recv().await.unwrap().unwrap();
    let request: Value = serde_json::from_str(message.to_text().unwrap()).unwrap();
    check(headers, &request);
    assert_eq!(request["method"], method);
    request
}

/// 发送 JSON-RPC 消息。
async fn send(socket: &mut WebSocket, message: Value) {
    socket
        .send(Message::Text(message.to_string().into()))
        .await
        .unwrap();
}

/// 构造与请求 ID 匹配的响应。
fn reply(request: &Value, result: Value) -> Value {
    json!({"jsonrpc":"2.0","id":request["id"],"result":result})
}

/// 等待下一次状态变化，避免测试在服务端异常时无限等待。
async fn next_update(
    updates: &mut tokio::sync::mpsc::Receiver<(Transport, gyre::Snapshot)>,
) -> (Transport, gyre::Snapshot) {
    timeout(Duration::from_secs(8), updates.recv())
        .await
        .unwrap()
        .unwrap()
}

/// 首次握手失败后读取 HTTP 快照，恢复连接后接收推送。
#[tokio::test]
async fn watch_recovers_websocket_and_stops_on_drop() {
    let attempts = Arc::new(AtomicUsize::new(0));
    let (closed, mut wait_closed) = tokio::sync::mpsc::channel(1);
    let router = Router::new()
        .route("/rpc", post(|headers: HeaderMap, Json(request): Json<Value>| async move {
            check(&headers, &request);
            assert_eq!(request["method"], "instances.list");
            Json(reply(&request, json!({"instances":[],"error":"上游离线"})))
        }))
        .route("/ws", get(move |headers: HeaderMap, ws: WebSocketUpgrade| {
            let closed = closed.clone();
            let first = attempts.fetch_add(1, Ordering::SeqCst) == 0;
            async move {
                if first {
                    return StatusCode::SERVICE_UNAVAILABLE.into_response();
                }
                ws.on_upgrade(move |mut socket| async move {
                    let request = read(&mut socket, &headers, "instances.subscribe").await;
                    send(&mut socket, reply(&request, json!({"instances":[],"error":null}))).await;
                    let push = json!({
                        "jsonrpc":"2.0", "method":"instances.changed",
                        "params":{"instances":[{"name":"daily","status":"running","task":null}],"error":null}
                    });
                    send(&mut socket, push).await;
                    let _ = socket.recv().await;
                    closed.send(()).await.unwrap();
                })
            }
        }));
    let mut updates = serve(router).await.watch();
    let (transport, snapshot) = next_update(&mut updates).await;
    assert_eq!(transport, Transport::Http);
    assert_eq!(snapshot.error.as_deref(), Some("上游离线"));
    let (transport, snapshot) = next_update(&mut updates).await;
    assert_eq!(transport, Transport::WebSocket);
    assert_eq!(snapshot.error, None);
    let (_, snapshot) = next_update(&mut updates).await;
    assert_eq!(snapshot.instances[0].status, Status::Running);
    drop(updates);
    timeout(Duration::from_secs(2), wait_closed.recv())
        .await
        .unwrap()
        .unwrap();
}

/// 旧网关只实现列表接口，订阅方法不存在时仍可获取状态。
#[tokio::test]
async fn watch_legacy_gateway() {
    let router = Router::new()
        .route(
            "/ws",
            get(|headers: HeaderMap, ws: WebSocketUpgrade| async move {
                ws.on_upgrade(move |mut socket| async move {
                    let request = read(&mut socket, &headers, "instances.subscribe").await;
                    send(
                        &mut socket,
                        json!({"jsonrpc":"2.0","id":request["id"],"error":{"code":-32601}}),
                    )
                    .await;
                })
            }),
        )
        .route(
            "/rpc",
            post(|Json(request): Json<Value>| async move {
                assert_eq!(request["method"], "instances.list");
                Json(reply(&request, json!({"instances":[],"error":null})))
            }),
        );
    let mut updates = serve(router).await.watch();
    assert_eq!(next_update(&mut updates).await.0, Transport::Http);
}

/// 升级失败时允许通过 HTTP 执行一次控制。
#[tokio::test]
async fn control_falls_back_before_write() {
    let client = serve(Router::new().route(
        "/rpc",
        post(
            |headers: HeaderMap, Json(request): Json<Value>| async move {
                check(&headers, &request);
                assert_eq!(request["method"], "instances.start");
                assert_eq!(request["params"], json!({"name":"daily"}));
                Json(reply(
                    &request,
                    json!({"name":"daily","status":"running","task":null}),
                ))
            },
        ),
    ))
    .await;
    let instance = client.control("daily", Action::Start).await.unwrap();
    assert_eq!(instance.status, Status::Running);
}

/// 断线、业务错误或错误 ID 都不能引发第二次控制。
#[tokio::test]
async fn control_never_replays_after_write() {
    let requests = Arc::new(AtomicUsize::new(0));
    let seen = requests.clone();
    let upgrades = requests.clone();
    let client = serve(
        Router::new()
            .route(
                "/rpc",
                post(move || async move {
                    seen.fetch_add(1, Ordering::SeqCst);
                    StatusCode::BAD_GATEWAY
                }),
            )
            .route(
                "/ws",
                get(move |headers: HeaderMap, ws: WebSocketUpgrade| {
                    let index = upgrades.fetch_add(1, Ordering::SeqCst);
                    async move {
                        ws.on_upgrade(move |mut socket| async move {
                            let request = read(&mut socket, &headers, "instances.restart").await;
                            assert_eq!(request["params"], json!({"name":"daily"}));
                            let response = match index {
                                0 => return,
                                1 => json!({
                                    "jsonrpc":"2.0", "id":request["id"],
                                    "error":{"code":-32000,"message":"test-secret"}
                                }),
                                _ => json!({
                                    "jsonrpc":"2.0", "id":0,
                                    "result":{"name":"daily","status":"idle","task":null}
                                }),
                            };
                            send(&mut socket, response).await;
                        })
                    }
                }),
            ),
    )
    .await;
    for _ in 0..3 {
        let error = client.control("daily", Action::Restart).await.unwrap_err();
        assert!(!format!("{error:?}").contains("test-secret"));
    }
    assert_eq!(requests.load(Ordering::SeqCst), 3);
}

/// 鉴权失败时禁止尝试另一条传输。
#[tokio::test]
async fn unauthorized_does_not_fall_back() {
    let client = serve(
        Router::new()
            .route("/ws", get(|| async { StatusCode::UNAUTHORIZED }))
            .route(
                "/rpc",
                post(|Json(request): Json<Value>| async move {
                    Json(reply(&request, json!({"online":true,"error":null})))
                }),
            ),
    )
    .await;
    assert!(client.health().await.is_err());
}

/// 只读请求断线后允许通过 HTTP 重新读取。
#[tokio::test]
async fn health_recovers_after_disconnect() {
    let client = serve(
        Router::new()
            .route(
                "/ws",
                get(|headers: HeaderMap, ws: WebSocketUpgrade| async move {
                    ws.on_upgrade(move |mut socket| async move {
                        read(&mut socket, &headers, "system.health").await;
                    })
                }),
            )
            .route(
                "/rpc",
                post(
                    |headers: HeaderMap, Json(request): Json<Value>| async move {
                        check(&headers, &request);
                        assert_eq!(request["method"], "system.health");
                        Json(reply(&request, json!({"online":true,"error":null})))
                    },
                ),
            ),
    )
    .await;
    client.health().await.unwrap();
}

/// 禁止重定向到其他端点并重复执行控制。
#[tokio::test]
async fn http_rejects_redirects() {
    let client = serve(
        Router::new()
            .route(
                "/rpc",
                post(|| async { axum::response::Redirect::temporary("/other") }),
            )
            .route(
                "/other",
                post(|Json(request): Json<Value>| async move {
                    Json(reply(
                        &request,
                        json!({"name":"daily","status":"idle","task":null}),
                    ))
                }),
            ),
    )
    .await;
    assert!(client.control("daily", Action::Stop).await.is_err());
}

/// 控制返回的实例必须与请求目标一致。
#[tokio::test]
async fn control_checks_target() {
    let client = serve(Router::new().route(
        "/ws",
        get(|headers: HeaderMap, ws: WebSocketUpgrade| async move {
            ws.on_upgrade(move |mut socket| async move {
                let request = read(&mut socket, &headers, "instances.stop").await;
                send(
                    &mut socket,
                    reply(
                        &request,
                        json!({"name":"daily","status":"idle","task":null}),
                    ),
                )
                .await;
            })
        }),
    ))
    .await;
    assert_eq!(
        client.control("daily", Action::Stop).await.unwrap().status,
        Status::Idle
    );
    assert!(client.control("other", Action::Stop).await.is_err());
}

/// 已建立的 WebSocket 断流后立即刷新，网关不可用时报告离线。
#[tokio::test]
async fn watch_recovers_after_disconnect() {
    let router = Router::new()
        .route(
            "/ws",
            get(|headers: HeaderMap, ws: WebSocketUpgrade| async move {
                ws.on_upgrade(move |mut socket| async move {
                    let request = read(&mut socket, &headers, "instances.subscribe").await;
                    send(
                        &mut socket,
                        reply(&request, json!({"instances":[],"error":null})),
                    )
                    .await;
                })
            }),
        )
        .route(
            "/rpc",
            post(
                |headers: HeaderMap, Json(request): Json<Value>| async move {
                    check(&headers, &request);
                    assert_eq!(request["method"], "instances.list");
                    Json(reply(&request, json!({"instances":[],"error":null})))
                },
            ),
        );
    let mut updates = serve(router).await.watch();
    assert_eq!(next_update(&mut updates).await.0, Transport::WebSocket);
    assert_eq!(next_update(&mut updates).await.0, Transport::Http);
    let mut offline = serve(Router::new()).await.watch();
    let (transport, snapshot) = next_update(&mut offline).await;
    assert_eq!(transport, Transport::Offline);
    assert!(snapshot.error.is_some());
}
