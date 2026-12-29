use alas_native::Alas;
use anyhow::{Result, ensure};
use gyre::{Action, Instance, Settings, Snapshot};
use std::{borrow::Cow, sync::Arc, time::Duration};
use tokio::{
    sync::{Notify, watch},
    time::{sleep, timeout},
};

pub struct Hub {
    pub latest: watch::Sender<Published>,
    pub stopped: watch::Receiver<()>,
    pub keys_changed: watch::Sender<()>,
    settings: Settings,
    follow_config: bool,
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
    pub fn new(stopped: watch::Receiver<()>, settings: Settings, follow_config: bool) -> Arc<Self> {
        Arc::new(Self {
            stopped,
            settings,
            follow_config,
            keys_changed: watch::Sender::new(()),
            latest: watch::Sender::new(Published::connecting()),
            refresh: Notify::new(),
        })
    }

    /// 在鉴权和推送时复核磁盘上的令牌，避免轮询间隔内继续使用已撤销的凭据。
    pub fn current(&self) -> Result<Cow<'_, Settings>> {
        ensure!(self.stopped.has_changed().is_ok(), "网关已经停止");
        if !self.follow_config {
            return Ok(Cow::Borrowed(&self.settings));
        }
        let saved = Settings::load()?;
        ensure!(
            saved.listen_addr() == self.settings.listen_addr(),
            "监听地址已变更"
        );
        Ok(Cow::Owned(saved))
    }

    /// 地址变更由独立进程重新绑定。只更新令牌时保留其他凭据的订阅。
    pub async fn monitor(&self) -> Result<()> {
        let mut cfg = self.settings.clone();
        loop {
            self.latest.send_replace(Published::connecting());
            let source = Arc::new(Source {
                api: Alas::new(&cfg.webui_url, &cfg.password)?,
                settings: cfg.clone(),
            });
            let scan = self.poll(source);
            tokio::pin!(scan);
            if !self.follow_config {
                scan.await;
                return Ok(());
            }
            loop {
                tokio::select! {
                    _ = &mut scan => return Ok(()),
                    _ = sleep(Duration::from_secs(1)) => {
                        let next = Settings::load()?;
                        if next.listen_addr() != cfg.listen_addr() {
                            return Ok(());
                        }
                        if next.token != cfg.token || next.readonly_token != cfg.readonly_token {
                            self.keys_changed.send_replace(());
                        }
                        if next.webui_url != cfg.webui_url || next.password != cfg.password {
                            cfg = next;
                            break;
                        }
                        cfg = next;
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
                result = timeout(Duration::from_secs(10), source.api.scan()) => {
                    let snapshot = match result {
                        Ok(Ok(instances)) => Snapshot { instances, ..Default::default() },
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
        token: &str,
    ) -> Result<Instance> {
        let source = current
            .source
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("尚未连接 ALAS"))?;
        let saved = self.current()?;
        ensure!(
            saved.webui_url == source.settings.webui_url
                && saved.password == source.settings.password
                && saved.token == token,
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
