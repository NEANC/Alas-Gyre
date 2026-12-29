mod protocol;
use anyhow::{Result, bail, ensure};
use futures_util::{SinkExt, StreamExt, stream};
use protocol::{ASIDE, Frame, HEADER, RUNNING, SWITCH};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{net::Ipv4Addr, sync::Arc, time::Duration};
use tokio::{
    net::{TcpSocket, TcpStream, lookup_host},
    sync::Mutex,
    time::timeout,
};
use tokio_tungstenite::{
    MaybeTlsStream, WebSocketStream, client_async_tls_with_config,
    tungstenite::{self, Message, client::IntoClientRequest, protocol::WebSocketConfig},
};
use url::Url;

/// 只尝试 IPv4 结果，保留原始域名供握手和 TLS 校验。本机探测绑定源地址，防止把密钥发向其他主机。
pub async fn connect_ipv4(
    request: tungstenite::handshake::client::Request,
    config: Option<WebSocketConfig>,
    local_ip: Ipv4Addr,
) -> Result<WebSocketStream<MaybeTlsStream<TcpStream>>, tungstenite::Error> {
    let uri = request.uri().clone();
    let host = uri.host().ok_or(tungstenite::error::UrlError::NoHostName)?;
    let port = uri
        .port_u16()
        .unwrap_or(if uri.scheme_str() == Some("wss") {
            443
        } else {
            80
        });
    let mut last = std::io::ErrorKind::AddrNotAvailable.into();
    for addr in lookup_host((host, port))
        .await?
        .filter(|addr| addr.is_ipv4())
    {
        let socket = TcpSocket::new_v4()?;
        if !local_ip.is_unspecified() {
            socket.bind((local_ip, 0).into())?;
        }
        match socket.connect(addr).await {
            Ok(stream) => {
                return client_async_tls_with_config(request, stream, config, None)
                    .await
                    .map(|(ws, _)| ws);
            }
            Err(err) => last = err,
        }
    }
    Err(tungstenite::Error::Io(last))
}

#[derive(Clone)]
pub struct Alas {
    endpoint: String,
    origin: String,
    password: String,
    writer: Arc<Mutex<()>>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Instance {
    pub name: String,
    pub status: Status,
    pub task: Option<String>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Idle,
    Running,
    Error,
    Updating,
    Unknown,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Action {
    Start,
    Stop,
    Restart,
}

struct Session<'a> {
    ws: WebSocketStream<MaybeTlsStream<TcpStream>>,
    password: Option<&'a str>,
    selected: Option<String>,
}

impl Alas {
    /// 校验 WebUI 根地址并固定新会话的入口。
    pub fn new(base: &str, password: &str) -> Result<Self> {
        let url = Url::parse(base).map_err(|_| anyhow::anyhow!("ALAS 地址无效"))?;
        ensure!(
            matches!(url.scheme(), "http" | "https")
                && url.has_host()
                && !matches!(url.host(), Some(url::Host::Ipv6(_)))
                && url.port() != Some(0)
                && url.path() == "/"
                && url.username().is_empty()
                && url.password().is_none()
                && url.query().is_none()
                && url.fragment().is_none(),
            "请填写 ALAS WebUI 根地址"
        );
        let origin = url.origin().ascii_serialization();
        let endpoint = format!("ws{}/?app=index&session=NEW", &origin[4..]);
        Ok(Self {
            endpoint,
            origin,
            password: password.into(),
            writer: Arc::default(),
        })
    }

    /// 复用目录会话读取首个实例，其余实例只能使用各自会话中的按钮。
    pub async fn scan(&self) -> Result<Vec<Instance>> {
        let mut session = self.open().await?;
        let entries = session.catalog().await?;
        let mut first = Some(session);
        let reads = entries.into_iter().map(|(name, id)| {
            let current = first.take();
            async move {
                let result = match current {
                    Some(session) => session.status(&name, &id).await,
                    None => self.status(&name).await,
                };
                result.unwrap_or(Instance {
                    name,
                    status: Status::Unknown,
                    task: None,
                })
            }
        });
        Ok(stream::iter(reads).buffered(3).collect().await)
    }

    /// 进入目标实例并等待调度器和任务信息。
    pub async fn status(&self, name: &str) -> Result<Instance> {
        let (session, id) = self.lookup(name).await?;
        session.status(name, &id).await
    }

    /// 每次控制使用独立会话，串行执行同一客户端的写操作。
    pub async fn control(&self, name: &str, action: Action) -> Result<Instance> {
        let _guard = self
            .writer
            .try_lock()
            .map_err(|_| anyhow::anyhow!("ALAS 正在执行其他操作"))?;
        let (mut session, id) = self.lookup(name).await?;
        session.select(name, &id).await?;
        let (mut instance, mut callback) = session.snapshot(false).await?;
        let steps = match (instance.status, action) {
            (Status::Error, Action::Stop) => return Ok(instance),
            (Status::Error, _) => &[Status::Running][..],
            (_, Action::Start) => &[Status::Running],
            (_, Action::Stop) => &[Status::Idle],
            (_, Action::Restart) => &[Status::Idle, Status::Running],
        };
        ensure!(callback.is_some(), "当前 ALAS 状态无法控制");
        for &target in steps {
            if instance.status == target {
                continue;
            }
            let id = callback
                .as_deref()
                .ok_or_else(|| anyhow::anyhow!("当前 ALAS 状态无法控制"))?;
            session.send("callback", id, json!(0)).await?;
            (instance, callback) = session
                .snapshot(false)
                .await
                .map_err(|_| anyhow::anyhow!("ALAS 控制结果未确认"))?;
            ensure!(instance.status == target, "ALAS 未达到目标状态");
        }
        Ok(instance)
    }

    /// 建立限制帧大小的原生 WebSocket 连接。
    async fn open(&self) -> Result<Session<'_>> {
        let mut request = self
            .endpoint
            .as_str()
            .into_client_request()
            .map_err(|_| anyhow::anyhow!("ALAS 地址无效"))?;
        request.headers_mut().insert(
            "Origin",
            self.origin
                .parse()
                .map_err(|_| anyhow::anyhow!("ALAS 地址无效"))?,
        );
        let config = WebSocketConfig::default().max_message_size(Some(8 << 20));
        let ws = timeout(
            Duration::from_secs(5),
            connect_ipv4(request, Some(config), Ipv4Addr::UNSPECIFIED),
        )
        .await
        .map_err(|_| anyhow::anyhow!("ALAS 连接超时"))?
        .map_err(|_| anyhow::anyhow!("ALAS 连接失败"))?;
        Ok(Session {
            ws,
            password: Some(&self.password),
            selected: None,
        })
    }

    /// 回调 ID 只在发布它的会话内有效。
    async fn lookup(&self, name: &str) -> Result<(Session<'_>, String)> {
        let mut session = self.open().await?;
        let (_, callback) = session
            .catalog()
            .await?
            .into_iter()
            .find(|(label, _)| label == name)
            .ok_or_else(|| anyhow::anyhow!("找不到 ALAS 实例"))?;
        Ok((session, callback))
    }
}

impl Session<'_> {
    /// 在已经读取过目录的会话中查询实例状态。
    async fn status(mut self, name: &str, id: &str) -> Result<Instance> {
        self.select(name, id).await?;
        Ok(self.snapshot(true).await?.0)
    }

    /// 点击本次连接的侧栏按钮，等待同名选择确认。
    async fn select(&mut self, name: &str, callback: &str) -> Result<()> {
        self.send("callback", callback, json!(0)).await?;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(8);
        while self.selected.is_none() {
            let frame = self.next(deadline).await?;
            if frame.command == "run_script"
                && frame.spec.code == "localStorage.setItem(key, value)"
                && !frame.spec.eval
                && frame.spec.args.key == "aside"
            {
                ensure!(frame.spec.args.value == name, "ALAS 实例选择不匹配");
                self.selected = Some(name.into());
            }
        }
        Ok(())
    }

    /// 发送当前会话内的 PyWebIO 事件。
    async fn send(&mut self, event: &str, id: &str, data: Value) -> Result<()> {
        ensure!(!id.is_empty(), "ALAS 事件标识缺失");
        let payload = json!({"event": event, "task_id": id, "data": data});
        self.ws
            .send(Message::text(payload.to_string()))
            .await
            .map_err(|_| anyhow::anyhow!("ALAS 事件发送失败"))
    }

    /// 仅模拟已知浏览器返回值，其他脚本返回空值。
    async fn next(&mut self, deadline: tokio::time::Instant) -> Result<Frame> {
        loop {
            let message = tokio::time::timeout_at(deadline, self.ws.next())
                .await
                .map_err(|_| anyhow::anyhow!("等待 ALAS 状态超时"))?
                .and_then(Result::ok)
                .ok_or_else(|| anyhow::anyhow!("ALAS 连接已断开"))?;
            let text = match message {
                Message::Text(text) => text,
                Message::Close(_) => bail!("ALAS 会话已关闭"),
                _ => continue,
            };
            let frame: Frame =
                serde_json::from_str(&text).map_err(|_| anyhow::anyhow!("ALAS 消息格式无效"))?;
            let spec = &frame.spec;
            match frame.command.as_str() {
                "close_session" => bail!("ALAS 会话已关闭"),
                "input_group" => bail!("ALAS 需要登录或密码错误"),
                "run_script" if spec.eval => {
                    let data = match spec.code.as_str() {
                        "localStorage.getItem(key)" if spec.args.key == "password" => {
                            json!(
                                self.password
                                    .take()
                                    .ok_or_else(|| anyhow::anyhow!("ALAS 登录请求异常"))?
                            )
                        }
                        "document.visibilityState" if self.selected.is_some() => json!("visible"),
                        "document.visibilityState" => json!("hidden"),
                        _ => Value::Null,
                    };
                    self.send(
                        "js_yield",
                        frame.task_id.as_deref().unwrap_or_default(),
                        data,
                    )
                    .await?;
                }
                "run_script"
                    if spec.code == "localStorage.setItem(key, value)"
                        && spec.args.key == "aside" =>
                {
                    if let Some(name) = &self.selected {
                        ensure!(spec.args.value == name.as_str(), "ALAS 实例已切换");
                    }
                }
                _ => {}
            }
            return Ok(frame);
        }
    }

    /// 在管理按钮和可见性检查完成后读取完整目录。
    async fn catalog(&mut self) -> Result<Vec<(String, String)>> {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(8);
        let mut entries = Vec::new();
        let mut ready = false;
        loop {
            let frame = self.next(deadline).await?;
            let spec = &frame.spec;
            if frame.command == "output" {
                if let Some((name, callback)) = spec.instance() {
                    self.password = None;
                    ensure!(
                        !entries.iter().any(|(label, _)| label == name),
                        "ALAS 实例名称重复"
                    );
                    entries.push((name.to_owned(), callback.to_owned()));
                } else if spec.scope == ASIDE
                    && let Some((widget, _)) = spec.button()
                    && widget.style.contains("--aside-AddAlas--")
                {
                    ready = true;
                    self.password = None;
                }
            }
            if ready
                && frame.command == "run_script"
                && spec.eval
                && spec.code == "document.visibilityState"
            {
                return Ok(entries);
            }
        }
    }

    /// 每次回调后重新收集按钮和状态标记，避免沿用旧的停止确认。
    async fn snapshot(&mut self, read_task: bool) -> Result<(Instance, Option<String>)> {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(8);
        let mut header = None;
        let mut switch = None;
        let mut task = None;
        let mut task_ready = false;
        loop {
            let frame = self.next(deadline).await?;
            let spec = &frame.spec;
            match (frame.command.as_str(), spec.scope.as_str()) {
                ("output", HEADER) => header = spec.header(),
                ("output", SWITCH) => {
                    switch = Some(match spec.scheduler_button() {
                        Some((widget, button)) => {
                            let state = match button.color.as_str() {
                                "on" => Status::Idle,
                                "off" => Status::Running,
                                _ => Status::Unknown,
                            };
                            (state, widget.callback_id.clone())
                        }
                        None => (Status::Unknown, String::new()),
                    });
                }
                ("output_ctl", _) if spec.container == RUNNING => {
                    if let Some(name) = spec.set_scope.strip_prefix("pywebio-scope-overview-task_")
                        && !name.is_empty()
                        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
                    {
                        task = Some(name.to_owned());
                        task_ready = true;
                    }
                }
                ("output_ctl", _) if spec.set_scope == "pywebio-scope-pending_tasks" => {
                    task_ready = true
                }
                ("output", RUNNING) if spec.style.contains("--overview-notask-text--") => {
                    task_ready = true
                }
                _ => {}
            }
            if let (Some(status), Some((button, callback))) = (header, &switch) {
                if matches!(status, Status::Idle | Status::Running) && status != *button {
                    continue;
                }
                if status == Status::Running && read_task && !task_ready {
                    continue;
                }
                let instance = Instance {
                    name: self.selected.clone().unwrap_or_default(),
                    status,
                    task: if status == Status::Running {
                        task
                    } else {
                        None
                    },
                };
                let callback = match (status, *button) {
                    (Status::Idle | Status::Error, Status::Idle)
                    | (Status::Running, Status::Running) => Some(callback.clone()),
                    _ => None,
                };
                return Ok((instance, callback));
            }
        }
    }
}

#[cfg(test)]
mod tests;
