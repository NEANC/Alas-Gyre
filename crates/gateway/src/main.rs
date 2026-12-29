//! 本地 JSON-RPC 网关。WS 和 HTTP 复用同一个快照及控制入口。
mod monitor;

use anyhow::{Context, Result};
use axum::{
    Json, Router,
    body::Bytes,
    extract::{
        DefaultBodyLimit, Request, State,
        ws::{Message, WebSocket, WebSocketUpgrade},
    },
    http::{StatusCode, header::AUTHORIZATION},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use gyre::{Action, Settings};
use monitor::Hub;
use serde_json::{Value, json};
use std::{io::Read, sync::Arc};
use tokio::net::TcpListener;

type Shared = Arc<Hub>;

/// 桌面端持有管道写端，即使意外退出也会自动关闭子进程。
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

/// 仅在 IPv4 回环地址提供服务，拒绝无凭据的升级和 HTTP 请求。
#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    let cfg = Settings::load()?;
    let listener = TcpListener::bind(("127.0.0.1", cfg.gateway_port))
        .await
        .context("无法监听本地网关端口")?;
    let auth = format!("Bearer {}", cfg.token);
    let hub = Hub::new();
    let app = Router::new()
        .route("/rpc", post(http))
        .route("/ws", get(upgrade))
        .layer(DefaultBodyLimit::max(16 * 1024))
        .layer(middleware::from_fn_with_state(auth, authenticate))
        .with_state(hub.clone());
    if std::env::args().nth(1).is_none() {
        println!(
            "Alas-Gyre  127.0.0.1:{}  /ws  /rpc\n配置文件  {}",
            cfg.gateway_port,
            gyre::config_path()?.display()
        );
    }
    tokio::select! {
        result = axum::serve(listener, app) => result?,
        result = hub.monitor(cfg) => result?,
        _ = shutdown() => {}
    }
    Ok(())
}

/// 在读取请求体或接受 WebSocket 握手之前校验唯一的授权头。
async fn authenticate(State(auth): State<String>, req: Request, next: Next) -> Response {
    let mut values = req.headers().get_all(AUTHORIZATION).iter();
    if values.next().map(|v| v.as_bytes()) != Some(auth.as_bytes()) || values.next().is_some() {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    next.run(req).await
}

/// HTTP 客户端与 WebSocket 客户端发送相同的 JSON 消息。
async fn http(State(hub): State<Shared>, body: Bytes) -> Json<Value> {
    Json(dispatch(&hub, &body).await)
}

/// 限制来自本机的消息长度。
async fn upgrade(State(hub): State<Shared>, ws: WebSocketUpgrade) -> Response {
    ws.max_message_size(16 * 1024)
        .on_upgrade(move |socket| session(hub, socket))
}

/// 请求列表后才推送，控制连接不会被异步通知抢先响应。
async fn session(hub: Shared, mut socket: WebSocket) {
    let mut updates = hub.latest.subscribe();
    let mut subscribed = false;
    loop {
        let value = tokio::select! {
            message = socket.recv() => {
                match message {
                    Some(Ok(Message::Text(text))) => {
                        let result = dispatch(&hub, text.as_bytes()).await;
                        if result["result"].get("instances").is_some() {
                            subscribed = true;
                        }
                        result
                    }
                    Some(Ok(Message::Ping(_) | Message::Pong(_))) => continue,
                    _ => break,
                }
            }
            changed = updates.changed(), if subscribed => {
                if changed.is_err() {
                    break;
                }
                json!({"jsonrpc":"2.0", "method":"instances.changed", "params":updates.borrow_and_update().snapshot})
            }
        };
        if socket.send(Message::text(value.to_string())).await.is_err() {
            break;
        }
    }
}

/// 校验单个有 ID 的请求，所有操作只在这里分派一次。
async fn dispatch(hub: &Hub, body: &[u8]) -> Value {
    let Ok(request) = serde_json::from_slice::<Value>(body) else {
        return error(&Value::Null, -32700, "无效的 JSON");
    };
    let id = &request["id"];
    let Some(method) = request["method"]
        .as_str()
        .filter(|_| request["jsonrpc"] == "2.0" && (id.is_u64() || id.is_i64() || id.is_string()))
    else {
        return error(&Value::Null, -32600, "请求需要方法名和请求 ID");
    };
    let params = &request["params"];
    if !params.is_null() && !params.is_object() {
        return error(id, -32602, "参数必须为对象");
    }
    let result = match method {
        "system.health" => {
            let current = hub.latest.borrow();
            json!({"online":current.snapshot.error.is_none(),"error":current.snapshot.error})
        }
        "instances.list" => json!(hub.latest.borrow().snapshot),
        "instances.status" | "instances.start" | "instances.stop" | "instances.restart" => {
            let Some(name) = params["name"]
                .as_str()
                .filter(|name| !name.trim().is_empty())
            else {
                return error(id, -32602, "缺少实例名称");
            };
            let state = hub.latest.borrow().clone();
            if let Some(reason) = &state.snapshot.error {
                return error(id, -32001, reason);
            }
            let Some(instance) = state
                .snapshot
                .instances
                .iter()
                .find(|item| item.name == name)
            else {
                return error(id, -32004, "未找到实例");
            };
            let action = match method {
                "instances.start" => Some(Action::Start),
                "instances.stop" => Some(Action::Stop),
                "instances.restart" => Some(Action::Restart),
                _ => None,
            };
            if let Some(action) = action {
                match hub.control(&state, name, action).await {
                    Ok(updated) => json!(updated),
                    Err(e) => return error(id, -32002, &e.to_string()),
                }
            } else {
                json!(instance)
            }
        }
        _ => return error(id, -32601, "未知方法"),
    };
    json!({"jsonrpc":"2.0","id":id,"result":result})
}

/// 保留客户端提供的请求 ID，方便并发请求关联响应。
fn error(id: &Value, code: i32, message: &str) -> Value {
    json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":message}})
}
