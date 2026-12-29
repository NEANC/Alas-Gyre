use super::Message;
use anyhow::{Context, Result};
use gyre::{Client, Settings};
use gyre_gateway::Gateway;
use iced::{Task, futures::stream, task};
use std::time::Duration;
use tokio::time::{sleep, timeout};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Route {
    Custom,
    Local,
    Embedded,
}

impl Route {
    /// 在面板上区分实际提供实例的网关。
    pub fn label(self) -> &'static str {
        match self {
            Self::Custom => "自定义网关",
            Self::Local => "本机独立网关",
            Self::Embedded => "内置网关",
        }
    }
}

/// 新配置和启动时立即检测，每轮结束后再安排下一轮，避免探测重叠。
pub fn check(settings: Settings, generation: u64, delay: bool) -> Task<Message> {
    Task::future(async move {
        if delay {
            sleep(Duration::from_secs(4)).await;
            if Settings::load().is_ok_and(|latest| latest != settings) {
                return Message::ExternalSettings(generation);
            }
        }
        let (route, warning) = detect(&settings).await;
        Message::Detected(generation, route, warning)
    })
}

/// 只检测配置的地址和本机独立端口，不访问其他主机。
async fn detect(cfg: &Settings) -> (Route, Option<String>) {
    let mut warning = None;
    if let Ok(Some(custom)) = Client::custom(cfg) {
        warning = Some(
            match timeout(Duration::from_secs(3), custom.probe()).await {
                Ok(Ok(())) => return (Route::Custom, None),
                Ok(Err(e)) => format!("自定义网关不可用，{e}"),
                Err(_) => "自定义网关连接超时".into(),
            },
        );
    }
    let local = Client::new(cfg);
    let route = match timeout(Duration::from_millis(600), local.probe_local()).await {
        Ok(Ok(())) => Route::Local,
        _ => Route::Embedded,
    };
    (route, warning)
}

pub struct Connection {
    pub route: Route,
    pub client: Client,
    pub embedded_port: Option<u16>,
    _lifetime: task::Handle,
}

impl Connection {
    /// 订阅与内置服务绑定到同一生命周期，切换时只停止桌面自己持有的任务。
    pub fn open(cfg: &Settings, route: Route, generation: u64) -> Result<(Self, Task<Message>)> {
        let mut serve = Task::none();
        let mut embedded_port = None;
        let client = match route {
            Route::Custom => Client::custom(cfg)?.context("未配置独立网关地址")?,
            Route::Local => Client::new(cfg),
            Route::Embedded => {
                let gateway = Gateway::embedded()?;
                let port = gateway.port()?;
                embedded_port = Some(port);
                serve = Task::perform(gateway.serve(cfg.clone()), move |result| {
                    let reason = result
                        .err()
                        .map(|error| error.to_string())
                        .unwrap_or_default();
                    Message::GatewayStopped(generation, reason)
                });
                Client::local(port, &cfg.token)
            }
        };
        let subscriber = client.clone();
        let updates = stream::unfold(None, move |receiver| {
            let subscriber = subscriber.clone();
            async move {
                let mut rx = receiver.unwrap_or_else(|| subscriber.watch());
                let value = rx.recv().await?;
                Some((value, Some(rx)))
            }
        });
        let watch = Task::run(updates, move |(transport, snapshot)| {
            Message::Snapshot(generation, transport, snapshot)
        });
        let (task, handle) = Task::batch([serve, watch]).abortable();
        Ok((
            Self {
                route,
                client,
                embedded_port,
                _lifetime: handle.abort_on_drop(),
            },
            task,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 独立网关先后上线时优先手动目标，停止后依次回到本机和内置服务。
    #[tokio::test]
    async fn standalone_priority_and_takeover() {
        let local = Gateway::bind(0).unwrap();
        let custom = Gateway::bind(0).unwrap();
        let cfg = Settings {
            gateway_port: local.port().unwrap(),
            gateway_url: format!("ws://127.0.0.1:{}/ws", custom.port().unwrap()),
            gateway_token: "custom-token".into(),
            webui_url: "http://127.0.0.1:1".into(),
            ..Default::default()
        };
        let local_task = tokio::spawn(local.serve(cfg.clone()));
        let custom_task = tokio::spawn(custom.serve(Settings {
            token: cfg.gateway_token.clone(),
            ..cfg.clone()
        }));
        assert_eq!(detect(&cfg).await.0, Route::Custom);
        let mut wrong = cfg.clone();
        wrong.gateway_token = "wrong".into();
        let (route, error) = detect(&wrong).await;
        assert_eq!(route, Route::Local);
        assert!(error.unwrap().contains("鉴权"));
        custom_task.abort();
        local_task.abort();
        let _ = tokio::join!(custom_task, local_task);
        let auto = Settings {
            gateway_url: String::new(),
            ..cfg
        };
        assert_eq!(detect(&auto).await.0, Route::Embedded);
        let late = Gateway::bind(auto.gateway_port).unwrap();
        let task = tokio::spawn(late.serve(auto.clone()));
        assert_eq!(detect(&auto).await.0, Route::Local);
        task.abort();
    }
}
