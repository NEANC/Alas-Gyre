//! 桌面和网关使用相同的连接设置和状态格式。
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    env, fs,
    io::ErrorKind,
    net::{Ipv4Addr, SocketAddrV4},
    path::{Path, PathBuf},
};
use tempfile::NamedTempFile;

pub use alas_native::{Action, Instance, Status};
mod client;
pub use client::{Client, Transport};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Snapshot {
    pub instances: Vec<Instance>,
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub read_only: bool,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct Settings {
    pub webui_url: String,
    pub password: String,
    pub token: String,
    #[serde(default)]
    pub readonly_token: String,
    #[serde(default = "loopback")]
    pub gateway_bind: Ipv4Addr,
    pub gateway_port: u16,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confirmed_bind: Option<SocketAddrV4>,
    #[serde(default)]
    pub gateway_url: String,
    #[serde(default)]
    pub gateway_token: String,
    pub autostart: bool,
    pub close_to_tray: bool,
    pub always_on_top: bool,
}

/// 旧配置只能在本机回环上监听。
fn loopback() -> Ipv4Addr {
    Ipv4Addr::LOCALHOST
}

/// 两种权限独立生成凭据，沿用现有令牌格式。
pub fn new_token() -> String {
    format!("{:032x}", rand::random::<u128>())
}

impl Default for Settings {
    /// 新安装使用独立的网关密钥，和 ALAS 原生密码分开。
    fn default() -> Self {
        Self {
            webui_url: "http://127.0.0.1:22267".into(),
            password: String::new(),
            token: new_token(),
            readonly_token: new_token(),
            gateway_bind: loopback(),
            gateway_port: 27667,
            confirmed_bind: None,
            gateway_url: String::new(),
            gateway_token: String::new(),
            autostart: false,
            close_to_tray: true,
            always_on_top: false,
        }
    }
}

impl Settings {
    /// 独立进程使用的 IPv4 监听端点。
    pub fn listen_addr(&self) -> SocketAddrV4 {
        SocketAddrV4::new(self.gateway_bind, self.gateway_port)
    }

    /// 通配地址只用于绑定，本机检测与连接使用回环。
    pub fn local_addr(&self) -> SocketAddrV4 {
        let mut addr = self.listen_addr();
        if addr.ip().is_unspecified() {
            addr.set_ip(loopback());
        }
        addr
    }

    /// 只有回环和 RFC 1918 私网可以省略二次确认。
    pub fn needs_confirmation(&self) -> bool {
        !self.gateway_bind.is_loopback()
            && !self.gateway_bind.is_private()
            && self.confirmed_bind != Some(self.listen_addr())
    }

    /// 将独立网关的 WS 或 HTTP 地址归一为 HTTP 根地址，本机令牌只用于回环目标。
    fn gateway_endpoint(&self) -> Result<Option<(String, &str)>> {
        if self.gateway_url.is_empty() {
            return Ok(None);
        }
        let mut url = reqwest::Url::parse(&self.gateway_url)
            .map_err(|_| anyhow::anyhow!("独立网关地址无效"))?;
        ensure!(
            matches!(url.scheme(), "http" | "https" | "ws" | "wss")
                && url.host_str().is_some_and(|host| !host.starts_with('['))
                && url.port() != Some(0)
                && matches!(url.path(), "/" | "/ws" | "/rpc")
                && url.username().is_empty()
                && url.password().is_none()
                && url.query().is_none()
                && url.fragment().is_none(),
            "请填写独立网关根地址或 /ws、/rpc 入口"
        );
        let scheme = if matches!(url.scheme(), "https" | "wss") {
            "https"
        } else {
            "http"
        };
        url.set_scheme(scheme)
            .map_err(|_| anyhow::anyhow!("独立网关协议无效"))?;
        let token = if self.gateway_token.is_empty() {
            ensure!(
                matches!(url.host_str(), Some("127.0.0.1" | "localhost")),
                "远端独立网关需要单独填写令牌"
            );
            &self.token
        } else {
            ensure!(
                self.gateway_token.bytes().all(|b| b.is_ascii_graphic()),
                "独立网关令牌格式无效"
            );
            &self.gateway_token
        };
        Ok(Some((url.origin().ascii_serialization(), token)))
    }

    /// 只允许原生 WebUI 地址，认证信息单独保存。
    pub fn validate(&self) -> Result<()> {
        alas_native::Alas::new(&self.webui_url, "")?;
        self.gateway_endpoint()?;
        ensure!(self.gateway_port != 0, "网关端口无效");
        ensure!(
            !self.needs_confirmation(),
            "请在客户端确认独立网关监听地址和端口"
        );
        ensure!(
            self.readonly_token != self.token
                && [&self.token, &self.readonly_token]
                    .into_iter()
                    .all(|token| token.len() >= 32 && token.bytes().all(|b| b.is_ascii_hexdigit())),
            "控制令牌和只读令牌必须有效且不同"
        );
        Ok(())
    }

    /// 两个可执行程序只在首次启动时生成共享密钥。
    pub fn load() -> Result<Self> {
        Self::load_at(&config_path()?)
    }

    /// 并发启动时保留先生成的文件，绝不以默认值覆盖损坏的配置。
    fn load_at(path: &Path) -> Result<Self> {
        if !path.try_exists()? {
            let initial = Self::default();
            match initial.prepare(path)?.persist_noclobber(path) {
                Ok(_) => return Ok(initial),
                Err(e) if e.error.kind() == ErrorKind::AlreadyExists => (),
                Err(e) => return Err(e.error.into()),
            }
        }
        let _lock = Self::config_lock(path)?;
        let mut saved = Self::read_at(path)?;
        if saved.readonly_token.is_empty() {
            saved.readonly_token = new_token();
            saved.prepare(path)?.persist(path)?;
        }
        saved.validate()?;
        Ok(saved)
    }

    /// 仅解析，不在持有写锁时递归触发升级。
    fn read_at(path: &Path) -> Result<Self> {
        let data = fs::read(path).with_context(|| format!("无法读取 {}", path.display()))?;
        serde_json::from_slice(&data)
            .context("配置格式无效，请检查网关 IPv4 地址和端口，原文件已保留")
    }

    /// Windows 替换文件时不能和读取交叠，读写在同一固定文件上串行。
    fn config_lock(path: &Path) -> Result<fs::File> {
        let file = fs::File::options()
            .write(true)
            .create(true)
            .truncate(false)
            .open(path.with_added_extension("lock"))?;
        file.lock()?;
        Ok(file)
    }

    /// 在同一目录写入临时文件，网关不会读到写了一半的配置。
    fn prepare(&self, path: &Path) -> Result<NamedTempFile> {
        self.validate()?;
        let dir = path.parent().context("无效的设置路径")?;
        fs::create_dir_all(dir)?;
        let mut file = NamedTempFile::new_in(dir)?;
        serde_json::to_writer_pretty(&mut file, self)?;
        file.as_file().sync_all()?;
        Ok(file)
    }

    /// 保存前传入编辑时的配置版本。
    pub fn save(&self, previous: &Self) -> Result<()> {
        self.save_at(&config_path()?, previous)
    }

    /// 校验成功后再原子替换配置。
    fn save_at(&self, path: &Path, previous: &Self) -> Result<()> {
        let _lock = Self::config_lock(path)?;
        ensure!(
            Self::read_at(path)? == *previous,
            "其他窗口已修改配置，请取消并重新打开设置"
        );
        self.prepare(path)?.persist(path)?;
        Ok(())
    }
}

/// 将桌面和网关配置保存在用户目录，允许指定独立的配置文件。
pub fn config_path() -> Result<PathBuf> {
    if let Some(path) = env::var_os("GYRE_CONFIG") {
        return Ok(env::current_dir()?.join(path));
    }
    #[cfg(windows)]
    let dir = PathBuf::from(env::var_os("APPDATA").context("缺少 APPDATA")?);
    #[cfg(not(windows))]
    let dir = env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| env::var_os("HOME").map(|p| PathBuf::from(p).join(".config")))
        .context("缺少用户配置目录")?;
    Ok(dir.join("Alas-Gyre").join("settings.json"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 只允许标准回环和私网免提示，其他地址必须确认到具体端口。
    #[test]
    fn listen_policy() {
        let mut cfg = Settings::default();
        for ip in [
            "127.0.0.1",
            "127.255.255.254",
            "10.0.0.1",
            "10.255.255.255",
            "172.16.0.0",
            "172.31.255.255",
            "192.168.0.1",
        ] {
            cfg.gateway_bind = ip.parse().unwrap();
            assert!(cfg.validate().is_ok(), "{ip}");
        }
        for ip in [
            "0.0.0.0",
            "172.15.255.255",
            "172.32.0.0",
            "192.160.0.1",
            "100.64.0.1",
            "100.128.1.1",
            "203.0.113.2",
            "169.254.0.1",
        ] {
            cfg.gateway_bind = ip.parse().unwrap();
            assert!(cfg.validate().is_err(), "{ip}");
            cfg.confirmed_bind = Some(cfg.listen_addr());
            assert!(cfg.validate().is_ok());
            cfg.gateway_port += 1;
            assert!(cfg.validate().is_err());
        }
        cfg.gateway_bind = Ipv4Addr::UNSPECIFIED;
        assert_eq!(cfg.local_addr().ip(), &Ipv4Addr::LOCALHOST);
        cfg.gateway_bind = "10.1.2.3".parse().unwrap();
        assert_eq!(cfg.local_addr(), cfg.listen_addr());
    }

    /// 手改配置也不能传入 IPv6，域名保持可用。
    #[test]
    fn reject_ipv6() {
        for ip in [
            "::",
            "::1",
            "fd00::1",
            "fe80::1",
            "::ffff:127.0.0.1",
            "2001:db8::2",
        ] {
            let mut cfg = Settings::default();
            let mut file = serde_json::to_value(&cfg).unwrap();
            file["gateway_bind"] = ip.into();
            assert!(serde_json::from_value::<Settings>(file).is_err(), "{ip}");
            cfg.gateway_url = format!("ws://[{ip}]:27667/ws");
            cfg.gateway_token = cfg.token.clone();
            assert!(cfg.validate().is_err(), "{ip}");
            cfg.gateway_url.clear();
            cfg.webui_url = format!("http://[{ip}]");
            assert!(cfg.validate().is_err(), "{ip}");
        }
    }

    /// 旧文件补齐只读令牌一次，控制令牌保留；两类凭据不能相同。
    #[test]
    fn upgrades_legacy_tokens_once() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let mut legacy = serde_json::to_value(Settings::default()).unwrap();
        legacy.as_object_mut().unwrap().remove("readonly_token");
        legacy.as_object_mut().unwrap().remove("gateway_bind");
        fs::write(&path, legacy.to_string()).unwrap();
        let mut cfg = Settings::load_at(&path).unwrap();
        assert_eq!(cfg.gateway_bind, Ipv4Addr::LOCALHOST);
        assert_eq!(cfg.token, legacy["token"]);
        assert_eq!(cfg.readonly_token.len(), 32);
        assert_eq!(
            cfg.readonly_token,
            Settings::load_at(&path).unwrap().readonly_token
        );
        cfg.readonly_token = cfg.token.clone();
        assert!(cfg.validate().is_err());
    }

    /// 桌面与网关同时升级同一份旧文件时只能签发一个只读令牌。
    #[test]
    fn concurrent_migration_uses_one_key() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let mut legacy = serde_json::to_value(Settings::default()).unwrap();
        legacy.as_object_mut().unwrap().remove("readonly_token");
        fs::write(&path, legacy.to_string()).unwrap();
        let barrier = std::sync::Barrier::new(6);
        std::thread::scope(|scope| {
            let readers: Vec<_> = (0..6)
                .map(|_| {
                    scope.spawn(|| {
                        barrier.wait();
                        Settings::load_at(&path).unwrap().readonly_token
                    })
                })
                .collect();
            let keys: Vec<_> = readers.into_iter().map(|r| r.join().unwrap()).collect();
            let saved = Settings::load_at(&path).unwrap();
            assert!(keys.iter().all(|key| key == &saved.readonly_token));
        });
    }

    /// 旧窗口保存常规选项时不能复活已经撤销的令牌。
    #[test]
    fn stale_writer_cannot_restore_revoked_token() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let initial = Settings::load_at(&path).unwrap();
        let mut other = initial.clone();
        other.token = new_token();
        other.save_at(&path, &initial).unwrap();
        let mut stale = initial.clone();
        stale.always_on_top = true;
        assert!(stale.save_at(&path, &initial).is_err());
        assert!(Settings::load_at(&path).unwrap() == other);
    }

    /// 旧版设置默认自动检测本机，手动地址不能借用本地密钥访问远端。
    #[test]
    fn custom_gateway_is_optional_and_keeps_credentials_separate() {
        let mut old = serde_json::to_value(Settings::default()).unwrap();
        old.as_object_mut().unwrap().remove("gateway_url");
        old.as_object_mut().unwrap().remove("gateway_token");
        let mut cfg: Settings = serde_json::from_value(old).unwrap();
        assert!(cfg.gateway_endpoint().unwrap().is_none());
        cfg.gateway_url = "wss://gw.example.org:8443/ws".into();
        assert!(cfg.validate().is_err());
        cfg.gateway_token = "remote-secret".into();
        assert_eq!(
            cfg.gateway_endpoint().unwrap(),
            Some(("https://gw.example.org:8443".into(), "remote-secret"))
        );
        for url in [
            "file:///x",
            "http://user:p@host",
            "https://host:0",
            "http://host/?q=1",
            "ws://host/ws#token",
            "http://host/other",
        ] {
            cfg.gateway_url = url.into();
            assert!(cfg.validate().is_err(), "{url}");
        }
        cfg.gateway_url = "http://127.0.0.1:30123".into();
        cfg.gateway_token.clear();
        assert_eq!(cfg.gateway_endpoint().unwrap().unwrap().1, cfg.token);
    }

    #[test]
    /// 两个程序先后加载应复用同一令牌，损坏的文件不应被覆盖。
    fn shared_file_and_corrupt_settings() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("user").join("settings.json");
        let first = Settings::load_at(&path).unwrap();
        assert_eq!(first.token.len(), 32);
        assert_eq!(Settings::load_at(&path).unwrap().token, first.token);
        std::fs::write(&path, "{").unwrap();
        assert!(Settings::load_at(&path).is_err());
        assert_eq!(std::fs::read_to_string(path).unwrap(), "{");
    }

    #[test]
    /// 外部程序地址、内嵌凭据、不可用端口和空令牌都不能写入。
    fn validates_webui_and_local_credentials() {
        for url in [
            "file:///tmp",
            "http://host/app",
            "http://host:0",
            "http://u:p@host",
            "http://host/?password=x",
            "https://host/#fragment",
        ] {
            assert!(
                Settings {
                    webui_url: url.into(),
                    ..Default::default()
                }
                .validate()
                .is_err()
            );
        }
        assert!(
            Settings {
                gateway_port: 0,
                ..Default::default()
            }
            .validate()
            .is_err()
        );
        assert!(
            Settings {
                token: String::new(),
                ..Default::default()
            }
            .validate()
            .is_err()
        );
    }
}
