use alas_native::Alas;
use anyhow::{Result, ensure};
use futures_util::{StreamExt, stream};
use gyre::{Action, Instance, Settings, Snapshot, Status};
use std::{sync::Arc, time::Duration};
use tokio::{
    sync::{Notify, watch},
    time::{sleep, timeout},
};

pub struct Hub {
    pub latest: watch::Sender<Published>,
    refresh: Notify,
}

/// 将一次发现的实例与产生它的源绑定，切换主机后不可复用旧回调。
#[derive(Clone)]
pub struct Published {
    pub snapshot: Snapshot,
    source: Option<Arc<Source>>,
}

struct Source {
    api: Alas,
    settings: Settings,
}

impl Hub {
    /// 冷启动时没有可操作的实例。
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            latest: watch::Sender::new(Published::connecting()),
            refresh: Notify::new(),
        })
    }

    /// 更改连接设置时取消旧的读取。端口和网关密钥必须在重启后生效。
    pub async fn monitor(&self, mut cfg: Settings) -> Result<()> {
        loop {
            self.latest.send_replace(Published::connecting());
            let source = Arc::new(Source {
                api: Alas::new(&cfg.webui_url, &cfg.password)?,
                settings: cfg.clone(),
            });
            let scan = self.poll(source);
            tokio::pin!(scan);
            loop {
                tokio::select! {
                    _ = &mut scan => return Ok(()),
                    _ = sleep(Duration::from_secs(1)) => {
                        let next = Settings::load()?;
                        ensure!(
                            next.token == cfg.token && next.gateway_port == cfg.gateway_port,
                            "网关设置变更，请重新启动网关"
                        );
                        if next.webui_url != cfg.webui_url || next.password != cfg.password {
                            cfg = next;
                            break;
                        }
                    }
                }
            }
        }
    }

    /// 多个窗口和外部客户端共享一轮读取。写入完成后丢弃已过时的在途扫描。
    async fn poll(&self, source: Arc<Source>) {
        loop {
            tokio::select! {
                biased;
                _ = self.refresh.notified() => {}
                result = timeout(Duration::from_secs(10), source.scan()) => {
                    let snapshot = match result {
                        Ok(Ok(instances)) => Snapshot { instances, error: None },
                        Ok(Err(e)) => Snapshot { error: Some(e.to_string()), ..Default::default() },
                        Err(_) => Snapshot { error: Some("读取 ALAS 状态超时".into()), ..Default::default() },
                    };
                    self.latest.send_replace(Published { snapshot, source: Some(source.clone()) });
                }
            }
            tokio::select! {
                _ = sleep(Duration::from_secs(4)) => {},
                _ = self.refresh.notified() => {},
            }
        }
    }

    /// 对已确认的实例执行一次原生控制，不将旧主机的响应合并到新列表。
    pub async fn control(
        &self,
        current: &Published,
        name: &str,
        action: Action,
    ) -> Result<Instance> {
        let source = current
            .source
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("尚未连接 ALAS"))?;
        let saved = Settings::load()?;
        ensure!(
            saved.webui_url == source.settings.webui_url
                && saved.password == source.settings.password
                && saved.token == source.settings.token,
            "连接设置已变更，请等待刷新"
        );
        let result = source.api.control(name, action).await;
        if let Ok(updated) = &result {
            self.latest.send_if_modified(|state| {
                if state
                    .source
                    .as_ref()
                    .is_some_and(|s| Arc::ptr_eq(s, source))
                    && let Some(item) = state
                        .snapshot
                        .instances
                        .iter_mut()
                        .find(|item| item.name == name)
                {
                    *item = updated.clone();
                    return true;
                }
                false
            });
        }
        self.refresh.notify_one();
        result
    }
}

impl Published {
    /// 切换目标时先禁用旧实例。
    fn connecting() -> Self {
        Self {
            snapshot: Snapshot {
                error: Some("正在连接 ALAS".into()),
                ..Default::default()
            },
            source: None,
        }
    }
}

impl Source {
    /// 限制原生会话并发，单个实例失败时不把其他实例标记为空闲。
    async fn scan(&self) -> Result<Vec<Instance>> {
        let names = self.api.discover().await?;
        Ok(stream::iter(names)
            .map(|name| async move {
                self.api.status(&name).await.unwrap_or(Instance {
                    name,
                    status: Status::Unknown,
                    task: None,
                })
            })
            .buffered(3)
            .collect()
            .await)
    }
}
