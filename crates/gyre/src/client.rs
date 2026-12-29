use crate::{Action, Instance, Settings, Snapshot};
use anyhow::{Result, anyhow, bail, ensure};
use futures_util::{SinkExt, StreamExt};
use reqwest::header::{AUTHORIZATION, HeaderValue};
use serde_json::{Value, json};
use std::{
    net::Ipv4Addr,
    sync::atomic::{AtomicU64, Ordering},
    time::Duration,
};
use tokio::{
    net::TcpStream,
    sync::mpsc,
    time::{sleep, timeout},
};
use tokio_tungstenite::{
    MaybeTlsStream, WebSocketStream,
    tungstenite::{Error, Message, client::IntoClientRequest},
};

type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;
const TIMEOUT: Duration = Duration::from_secs(12);
static NEXT_ID: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Transport {
    WebSocket,
    Http,
    Offline,
}

#[derive(Clone)]
pub struct Client {
    origin: String,
    local_ip: Ipv4Addr,
    auth: Option<HeaderValue>,
    http: reqwest::Client,
}

impl Client {
    /// 连接同一配置文件指定的本机独立网关。
    pub fn new(settings: &Settings) -> Self {
        let addr = settings.local_addr();
        Self::from_origin(format!("http://{addr}"), &settings.token, *addr.ip())
    }

    /// 本地端口也可以是系统分配给内置网关的临时端口。
    pub fn local(port: u16, token: &str) -> Self {
        Self::from_origin(
            format!("http://127.0.0.1:{port}"),
            token,
            Ipv4Addr::LOCALHOST,
        )
    }

    /// 使用独立于 WebUI 的地址和令牌连接用户配置的网关。
    pub fn custom(settings: &Settings) -> Result<Option<Self>> {
        Ok(settings
            .gateway_endpoint()?
            .map(|(origin, token)| Self::from_origin(origin, token, Ipv4Addr::UNSPECIFIED)))
    }

    /// 关闭代理、重定向和 HTTP 自动重试，避免泄露凭据或重复写入。
    fn from_origin(origin: String, token: &str, local_ip: Ipv4Addr) -> Self {
        let auth = HeaderValue::from_str(&format!("Bearer {token}"))
            .ok()
            .map(|mut value| {
                value.set_sensitive(true);
                value
            });
        let http = reqwest::Client::builder()
            .local_address(std::net::IpAddr::V4(local_ip))
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .timeout(TIMEOUT)
            .build()
            .expect("无法创建 HTTP 客户端");
        Self {
            origin,
            local_ip,
            auth,
            http,
        }
    }

    /// 订阅状态，接收端关闭时立即取消连接和重试。
    pub fn watch(&self) -> mpsc::Receiver<(Transport, Snapshot)> {
        let (tx, rx) = mpsc::channel(8);
        let client = self.clone();
        tokio::spawn(async move {
            tokio::select! {
                _ = tx.closed() => {}
                _ = async {
                    loop {
                        if let Err(error) = client.updates(&tx).await {
                            let offline = Snapshot {
                                error: Some(error.to_string()),
                                ..Default::default()
                            };
                            let _ = tx.send((Transport::Offline, offline)).await;
                        }
                        sleep(Duration::from_secs(3)).await;
                    }
                } => {}
            }
        });
        rx
    }

    /// 读取首个快照和后续推送，断线时立即通过 HTTP 刷新。
    async fn updates(&self, tx: &mpsc::Sender<(Transport, Snapshot)>) -> Result<()> {
        let subscribe = request("instances.subscribe", json!({}));
        let (socket, result) = self.call(&subscribe).await?;
        if let Some(mut socket) = socket {
            self.publish(tx, Transport::WebSocket, result).await?;
            while let Some(text) = timeout(TIMEOUT, receive(&mut socket)).await.ok().flatten() {
                let mut message: Value =
                    serde_json::from_str(&text).map_err(|_| anyhow!("网关推送无效"))?;
                ensure!(
                    message["jsonrpc"] == "2.0" && message["method"] == "instances.changed",
                    "网关推送无效"
                );
                self.publish(tx, Transport::WebSocket, message["params"].take())
                    .await?;
            }
            let result = self.http(&subscribe).await?;
            self.publish(tx, Transport::Http, result).await
        } else {
            self.publish(tx, Transport::Http, result).await
        }
    }

    /// 保留上游离线状态，并清理错误中的网关令牌。
    async fn publish(
        &self,
        tx: &mpsc::Sender<(Transport, Snapshot)>,
        transport: Transport,
        value: Value,
    ) -> Result<()> {
        let mut snapshot: Snapshot =
            serde_json::from_value(value).map_err(|_| anyhow!("网关快照无效"))?;
        if let Some(error) = &mut snapshot.error {
            *error = self.redact(error);
        }
        tx.send((transport, snapshot))
            .await
            .map_err(|_| anyhow!("状态接收已关闭"))
    }

    /// 控制指定实例，校验网关回读的目标。
    pub async fn control(&self, name: &str, action: Action) -> Result<Instance> {
        let method = match action {
            Action::Start => "instances.start",
            Action::Stop => "instances.stop",
            Action::Restart => "instances.restart",
        };
        let (_, result) = self.call(&request(method, json!({"name": name}))).await?;
        let instance: Instance =
            serde_json::from_value(result).map_err(|_| anyhow!("控制结果无效"))?;
        ensure!(instance.name == name, "控制结果与目标不符");
        Ok(instance)
    }

    /// 自动检测先以匿名请求确认端口要求鉴权，再使用本机令牌验证网关。
    pub async fn probe_local(&self) -> Result<()> {
        let response = self
            .http
            .post(format!("{}/rpc", self.origin))
            .send()
            .await
            .map_err(|_| anyhow!("未检测到本机网关"))?;
        ensure!(
            response.status() == reqwest::StatusCode::UNAUTHORIZED,
            "本机端口未提供网关鉴权"
        );
        self.probe().await
    }

    /// 只验证网关身份。上游 ALAS 离线时仍应使用已经认证的独立网关。
    pub async fn probe(&self) -> Result<()> {
        self.health_result().await.map(|_| ())
    }

    /// 要求有明确的上游在线标记，拒绝其他服务的响应。
    async fn health_result(&self) -> Result<Value> {
        let (_, result) = self.call(&request("system.health", json!({}))).await?;
        ensure!(result["online"].is_boolean(), "网关健康响应无效");
        Ok(result)
    }

    /// 检查网关和上游是否可用。
    pub async fn health(&self) -> Result<()> {
        let result = self.health_result().await?;
        if result["online"] != true {
            bail!(
                "{}",
                self.redact(result["error"].as_str().unwrap_or("上游离线"))
            );
        }
        Ok(())
    }

    /// 握手失败时可回退 HTTP，开始写入后仅允许重试读取。
    async fn call(&self, request: &Value) -> Result<(Option<Socket>, Value)> {
        let auth = self.auth.as_ref().ok_or_else(|| anyhow!("网关令牌无效"))?;
        let mut upgrade = format!("ws{}/ws", &self.origin[4..])
            .into_client_request()
            .map_err(|_| anyhow!("网关地址无效"))?;
        upgrade.headers_mut().insert(AUTHORIZATION, auth.clone());
        match timeout(
            Duration::from_secs(2),
            alas_native::connect_ipv4(upgrade, None, self.local_ip),
        )
        .await
        {
            Ok(Ok(mut socket)) => {
                let reply = timeout(TIMEOUT, async {
                    socket
                        .send(Message::Text(request.to_string().into()))
                        .await
                        .ok()?;
                    receive(&mut socket).await
                })
                .await
                .ok()
                .flatten();
                if let Some(text) = reply {
                    let response: Value =
                        serde_json::from_str(&text).map_err(|_| anyhow!("网关响应无效"))?;
                    // 旧网关没有显式订阅方法，仍可用列表接口轮询。
                    if request["method"] == "instances.subscribe"
                        && response["id"] == request["id"]
                        && response["error"]["code"] == -32601
                    {
                        return Ok((None, self.http(request).await?));
                    }
                    return Ok((Some(socket), self.result(request, response)?));
                }
                if !matches!(
                    request["method"].as_str(),
                    Some("instances.subscribe" | "system.health")
                ) {
                    bail!("控制结果未知，请刷新状态");
                }
            }
            Ok(Err(Error::Http(response))) if matches!(response.status().as_u16(), 401 | 403) => {
                bail!("网关鉴权失败");
            }
            _ => {}
        }
        Ok((None, self.http(request).await?))
    }

    /// HTTP 没有订阅通道，改为单次读取，其余请求保持原样。
    async fn http(&self, rpc: &Value) -> Result<Value> {
        let list;
        let request = if rpc["method"] == "instances.subscribe" {
            list = request("instances.list", json!({}));
            &list
        } else {
            rpc
        };
        let auth = self.auth.as_ref().ok_or_else(|| anyhow!("网关令牌无效"))?;
        let response = self
            .http
            .post(format!("{}/rpc", self.origin))
            .header(AUTHORIZATION, auth.clone())
            .json(request)
            .send()
            .await
            .map_err(|_| anyhow!("网关请求失败"))?;
        if matches!(response.status().as_u16(), 401 | 403) {
            bail!("网关鉴权失败");
        }
        ensure!(response.status().is_success(), "网关请求失败");
        let value = response.json().await.map_err(|_| anyhow!("网关响应无效"))?;
        self.result(request, value)
    }

    /// 两种传输均要求版本和请求 ID 匹配，业务错误直接返回。
    fn result(&self, request: &Value, mut response: Value) -> Result<Value> {
        ensure!(
            response["jsonrpc"] == "2.0" && response["id"] == request["id"],
            "网关响应不匹配"
        );
        if let Some(error) = response.get("error") {
            bail!(
                "{}",
                self.redact(error["message"].as_str().unwrap_or("网关操作失败"))
            );
        }
        ensure!(response.get("result").is_some(), "网关响应无效");
        Ok(response["result"].take())
    }

    /// 避免网关错误原样回显凭据。
    fn redact(&self, message: &str) -> String {
        let token = self
            .auth
            .as_ref()
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.strip_prefix("Bearer "));
        match token {
            Some(token) if !token.is_empty() => message.replace(token, "[已隐藏]"),
            _ => message.to_owned(),
        }
    }
}

/// 为每次调用分配数字 ID。
fn request(method: &str, params: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": NEXT_ID.fetch_add(1, Ordering::Relaxed), "method": method, "params": params})
}

/// 跳过心跳，直到收到文本消息或连接关闭。
async fn receive(socket: &mut Socket) -> Option<String> {
    while let Some(Ok(message)) = socket.next().await {
        match message {
            Message::Text(text) => return Some(text.to_string()),
            Message::Close(_) => break,
            _ => {}
        }
    }
    None
}
