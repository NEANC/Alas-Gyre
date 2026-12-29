//! 本地 JSON-RPC 网关。WS 和 HTTP 复用同一个快照及控制入口。
mod monitor;

use anyhow::{Context, Result};
use axum::{
    Extension, Json, Router,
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
use gyre::{Action, Settings, Snapshot};
use monitor::Hub;
use serde_json::{Value, json};
use std::{
    net::{Ipv4Addr, SocketAddrV4, TcpListener},
    sync::Arc,
};
use tokio::sync::watch;

type Shared = Arc<Hub>;

/// 内置服务固定在回环，只有独立进程读取本机监听设置。
pub struct Gateway {
    listener: TcpListener,
    follow_config: bool,
}

impl Gateway {
    /// 端口为零时由系统为桌面选择空闲端口。
    pub fn bind(port: u16) -> Result<Self> {
        Self::listen(SocketAddrV4::new(Ipv4Addr::LOCALHOST, port), false)
    }

    /// 桌面内置服务跟随共享令牌，但始终只在本机回环上使用临时端口。
    pub fn embedded() -> Result<Self> {
        Self::listen(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0), true)
    }

    /// 手动编辑的配置同样必须通过监听确认与令牌校验。
    pub fn standalone(cfg: &Settings) -> Result<Self> {
        cfg.validate()?;
        Self::listen(cfg.listen_addr(), true)
    }

    /// 只创建 IPv4 监听套接字。
    fn listen(addr: SocketAddrV4, follow_config: bool) -> Result<Self> {
        let listener = TcpListener::bind(addr).with_context(|| format!("无法监听网关 {addr}"))?;
        listener.set_nonblocking(true)?;
        Ok(Self {
            listener,
            follow_config,
        })
    }

    /// 返回实际监听的端口，供客户端连接。
    pub fn port(&self) -> Result<u16> {
        Ok(self.listener.local_addr()?.port())
    }

    /// 服务结束时通知已升级的 WebSocket，防止继续使用旧网关。
    pub async fn serve(self, cfg: Settings) -> Result<()> {
        let listener = tokio::net::TcpListener::from_std(self.listener)?;
        let (_lifetime, stopped) = watch::channel(());
        let hub = Hub::new(stopped, cfg, self.follow_config);
        let app = Router::new()
            .route("/rpc", post(http))
            .route("/ws", get(upgrade))
            .layer(DefaultBodyLimit::max(16 * 1024))
            .layer(middleware::from_fn_with_state(hub.clone(), authenticate))
            .with_state(hub.clone());
        tokio::select! {
            result = axum::serve(listener, app) => Ok(result?),
            result = hub.monitor() => result,
        }
    }
}

#[derive(Clone)]
struct Access {
    token: String,
    read_only: bool,
}

impl Access {
    /// 已建立的连接必须始终使用同一权限下仍然有效的令牌。
    fn valid(&self, hub: &Hub) -> bool {
        hub.current().is_ok_and(|cfg| {
            if self.read_only {
                self.token == cfg.readonly_token
            } else {
                self.token == cfg.token
            }
        })
    }

    /// 权限只属于当前连接，不写入共享快照。
    fn snapshot(&self, snapshot: &Snapshot) -> Value {
        let mut value = json!(snapshot);
        if self.read_only {
            value["read_only"] = true.into();
        }
        value
    }
}

/// 在读取请求体或接受 WebSocket 握手之前校验唯一的授权头。
async fn authenticate(State(hub): State<Shared>, mut req: Request, next: Next) -> Response {
    let mut values = req.headers().get_all(AUTHORIZATION).iter();
    let Some(token) = values
        .next()
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.strip_prefix("Bearer "))
        .filter(|s| !s.is_empty())
    else {
        return StatusCode::UNAUTHORIZED.into_response();
    };
    if values.next().is_some() {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let Ok(cfg) = hub.current() else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let read_only = token == cfg.readonly_token;
    if !read_only && token != cfg.token {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let access = Access {
        token: token.to_owned(),
        read_only,
    };
    req.extensions_mut().insert(access);
    next.run(req).await
}

/// HTTP 客户端与 WebSocket 客户端发送相同的 JSON 消息。
async fn http(
    State(hub): State<Shared>,
    Extension(access): Extension<Access>,
    body: Bytes,
) -> Result<Json<Value>, StatusCode> {
    // 读取正文期间令牌可能被其他窗口撤销。
    if !access.valid(&hub) {
        return Err(StatusCode::UNAUTHORIZED);
    }
    Ok(Json(dispatch(&hub, &body, &access, None).await))
}

/// 在握手中确定连接权限，并限制每条消息的长度。
async fn upgrade(
    State(hub): State<Shared>,
    Extension(access): Extension<Access>,
    ws: WebSocketUpgrade,
) -> Response {
    ws.max_message_size(16 * 1024)
        .on_upgrade(move |socket| session(hub, socket, access))
}

struct Subscription {
    active: bool,
    updates: watch::Receiver<monitor::Published>,
}

/// 仅显式订阅后推送，撤销令牌时关闭对应的长连接。
async fn session(hub: Shared, mut socket: WebSocket, access: Access) {
    let mut stopped = hub.stopped.clone();
    let mut keys = hub.keys_changed.subscribe();
    let mut subscription = Subscription {
        active: false,
        updates: hub.latest.subscribe(),
    };
    loop {
        let value = tokio::select! {
            _ = stopped.changed() => break,
            _ = keys.changed() => {
                if !access.valid(&hub) { break; }
                continue;
            },
            message = socket.recv() => {
                match message {
                    Some(Ok(Message::Text(text))) => {
                        if !access.valid(&hub) { break; }
                        dispatch(&hub, text.as_bytes(), &access, Some(&mut subscription)).await
                    }
                    Some(Ok(Message::Ping(_) | Message::Pong(_))) => continue,
                    _ => break,
                }
            }
            changed = subscription.updates.changed(), if subscription.active => {
                if changed.is_err() || !access.valid(&hub) {
                    break;
                }
                let snapshot = access.snapshot(&subscription.updates.borrow_and_update().snapshot);
                json!({"jsonrpc":"2.0", "method":"instances.changed", "params":snapshot})
            }
        };
        if socket.send(Message::text(value.to_string())).await.is_err() {
            break;
        }
    }
}

/// 校验单个有 ID 的请求，所有操作只在这里分派一次。
async fn dispatch(
    hub: &Hub,
    body: &[u8],
    access: &Access,
    subscription: Option<&mut Subscription>,
) -> Value {
    let Ok(request) = serde_json::from_slice::<Value>(body) else {
        return error(&Value::Null, -32700, "无效的 JSON");
    };
    let id = &request["id"];
    if hub.stopped.has_changed().is_err() {
        return error(id, -32001, "网关已经停止");
    }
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
        "instances.list" => access.snapshot(&hub.latest.borrow().snapshot),
        "instances.subscribe" | "instances.unsubscribe" => {
            let Some(sub) = subscription else {
                return error(id, -32601, "仅 WebSocket 支持订阅");
            };
            sub.active = method == "instances.subscribe";
            if sub.active {
                access.snapshot(&sub.updates.borrow_and_update().snapshot)
            } else {
                json!({"subscribed":false})
            }
        }
        "instances.status" | "instances.start" | "instances.stop" | "instances.restart" => {
            if access.read_only && method != "instances.status" {
                return error(id, -32003, "只读令牌不能控制实例");
            }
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
                match hub.control(&state, name, action, &access.token).await {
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

#[cfg(test)]
mod tests {
    use super::*;

    /// 模拟已通过请求头检查、读取正文期间凭据被撤销的 HTTP 查询。
    #[tokio::test]
    async fn request_body_must_still_be_authorized() {
        let (_lifetime, stopped) = watch::channel(());
        let hub = Hub::new(stopped, Settings::default(), false);
        let old = Access {
            token: gyre::new_token(),
            read_only: true,
        };
        let response = http(
            State(hub),
            Extension(old),
            Bytes::from_static(br#"{"jsonrpc":"2.0","id":7,"method":"instances.list"}"#),
        )
        .await
        .into_response();
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    }
}
