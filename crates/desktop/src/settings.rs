//! 本机独立网关和远端客户端配置共用一份草稿，仅保存时应用。
use anyhow::{Context, Result, ensure};
use gyre::Settings;
use std::net::{Ipv4Addr, SocketAddrV4};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Page {
    General,
    Gateway,
    Confirm(SocketAddrV4),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    ReadOnly,
    ReadWrite,
}

impl Key {
    /// 复制和显示始终使用当前草稿的同一份凭据。
    pub fn value(self, cfg: &Settings) -> &str {
        match self {
            Self::ReadOnly => &cfg.readonly_token,
            Self::ReadWrite => &cfg.token,
        }
    }

    /// 权限名称同时用于令牌行和重置提示。
    pub fn label(self) -> &'static str {
        match self {
            Self::ReadOnly => "只读令牌",
            Self::ReadWrite => "读写令牌",
        }
    }
}

pub struct Draft {
    pub settings: Settings,
    pub page: Page,
    pub address: String,
    pub port: String,
    pub visible: Option<Key>,
    pub hint: Option<String>,
}

impl Draft {
    /// 地址和端口先用文本保存，允许用户逐字编辑。
    pub fn new(settings: &Settings) -> Self {
        Self {
            settings: settings.clone(),
            page: Page::General,
            address: settings.gateway_bind.to_string(),
            port: settings.gateway_port.to_string(),
            visible: None,
            hint: None,
        }
    }

    /// 离开页面清除明文显示和临时提示。
    pub fn select(&mut self, page: Page) {
        self.page = page;
        self.visible = None;
        self.hint = None;
    }

    /// 一次只显示一种令牌。
    pub fn reveal(&mut self, key: Key) {
        self.visible = (self.visible != Some(key)).then_some(key);
    }

    /// 暂存新令牌，取消时旧令牌继续有效。
    pub fn reset(&mut self, key: Key) {
        match key {
            Key::ReadOnly => self.settings.readonly_token = gyre::new_token(),
            Key::ReadWrite => self.settings.token = gyre::new_token(),
        }
        self.visible = None;
        self.hint = Some(format!("{}已重置，保存后旧令牌失效", key.label()));
    }

    /// 只接收完整 IPv4 字面量和十进制端口，不解析主机名。
    fn endpoint(&self) -> Result<SocketAddrV4> {
        let ip = self
            .address
            .trim()
            .parse::<Ipv4Addr>()
            .context("请输入完整的 IPv4 地址，不支持 IPv6 或主机名")?;
        let port = self
            .port
            .trim()
            .parse::<u16>()
            .context("端口范围为 1 到 65535")?;
        ensure!(port > 0, "端口范围为 1 到 65535");
        Ok(SocketAddrV4::new(ip, port))
    }

    /// 通配地址不能作为连接目标，复制时提供可用的本机入口。
    pub fn urls(&self) -> Option<[String; 2]> {
        let mut target = self.endpoint().ok()?;
        if target.ip().is_unspecified() {
            target.set_ip(Ipv4Addr::LOCALHOST);
        }
        Some([format!("ws://{target}/ws"), format!("http://{target}/rpc")])
    }

    /// 二次确认只授权当时展示的地址和端口，返回修改或校验失败不会写盘。
    pub fn prepare(&mut self, confirmed: bool) -> Result<Option<Settings>> {
        let addr = self.endpoint()?;
        let mut cfg = self.settings.clone();
        cfg.gateway_bind = *addr.ip();
        cfg.gateway_port = addr.port();
        cfg.confirmed_bind = cfg.confirmed_bind.filter(|old| *old == addr);
        if cfg.needs_confirmation() {
            if !confirmed || self.page != Page::Confirm(addr) {
                self.select(Page::Confirm(addr));
                return Ok(None);
            }
            cfg.confirmed_bind = Some(addr);
        }
        cfg.webui_url = cfg.webui_url.trim().to_owned();
        cfg.gateway_url = cfg.gateway_url.trim().to_owned();
        cfg.gateway_token = cfg.gateway_token.trim().to_owned();
        if cfg.gateway_url.is_empty() {
            cfg.gateway_token.clear();
        }
        cfg.validate()?;
        Ok(Some(cfg))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 确认仅适用于当前地址与端口。返回后不得保留之前的授权。
    #[test]
    fn confirmation_is_scoped_to_endpoint() {
        let mut draft = Draft::new(&Settings::default());
        for addr in ["127.0.0.1", "192.168.0.5", "10.0.0.3", "172.16.0.1"] {
            draft.address = addr.into();
            assert!(draft.prepare(false).unwrap().is_some());
        }
        for addr in ["0.0.0.0", "100.64.2.3", "192.160.1.2"] {
            draft.address = addr.into();
            assert!(draft.prepare(false).unwrap().is_none());
            assert_eq!(draft.page, Page::Confirm(draft.endpoint().unwrap()));
            draft.select(Page::Gateway);
            assert!(draft.prepare(true).unwrap().is_none());
            draft.port = (draft.endpoint().unwrap().port() + 1).to_string();
            assert!(draft.prepare(true).unwrap().is_none());
            let saved = draft.prepare(true).unwrap().unwrap();
            assert_eq!(saved.confirmed_bind, Some(saved.listen_addr()));
            assert!(Draft::new(&saved).prepare(false).unwrap().is_some());
        }
    }

    /// 只接受纯 IPv4 和非零端口，通配监听时为本机显示回环入口。
    #[test]
    fn ipv4_endpoints_only() {
        let mut draft = Draft::new(&Settings::default());
        for address in [
            "",
            "::",
            "::1",
            "fd00::1",
            "fe80::1",
            "::ffff:10.0.0.1",
            "localhost",
            "127.1",
        ] {
            draft.address = address.into();
            assert!(draft.prepare(false).is_err());
        }
        draft.address = "0.0.0.0".into();
        assert_eq!(
            draft.urls().unwrap(),
            ["ws://127.0.0.1:27667/ws", "http://127.0.0.1:27667/rpc"]
        );
        for port in ["", "-1", "0", "65536", "300.5"] {
            draft.port = port.into();
            assert!(draft.prepare(false).is_err());
            assert!(draft.urls().is_none());
        }
    }

    /// 重置不影响已保存的值或另一种令牌，退出当前页面后重新隐藏。
    #[test]
    fn reset_is_staged() {
        let original = Settings::default();
        for key in [Key::ReadOnly, Key::ReadWrite] {
            let mut draft = Draft::new(&original);
            draft.reset(key);
            let other = if key == Key::ReadOnly {
                Key::ReadWrite
            } else {
                Key::ReadOnly
            };
            assert_eq!(other.value(&draft.settings), other.value(&original));
            assert_ne!(key.value(&draft.settings), key.value(&original));
            assert_eq!(
                key.value(&Draft::new(&original).settings),
                key.value(&original)
            );
            draft.reveal(key);
            assert_eq!(draft.visible, Some(key));
            draft.select(Page::General);
            assert!(draft.visible.is_none());
            assert!(draft.prepare(false).unwrap().is_some());
        }
    }
}
