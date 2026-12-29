//! 桌面和网关使用相同的连接设置和状态格式。
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    env, fs,
    io::ErrorKind,
    net::TcpStream,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    time::Duration,
};
use tempfile::NamedTempFile;

pub use alas_native::{Action, Instance, Status};
mod client;
pub use client::{Client, Transport};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Snapshot {
    pub instances: Vec<Instance>,
    pub error: Option<String>,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct Settings {
    pub webui_url: String,
    pub password: String,
    pub token: String,
    pub gateway_port: u16,
    #[serde(default)]
    pub gateway_url: String,
    #[serde(default)]
    pub gateway_token: String,
    pub autostart: bool,
    pub close_to_tray: bool,
    pub always_on_top: bool,
}

impl Default for Settings {
    /// 新安装使用独立的网关密钥，和 ALAS 原生密码分开。
    fn default() -> Self {
        Self {
            webui_url: "http://127.0.0.1:22267".into(),
            password: String::new(),
            token: format!("{:032x}", rand::random::<u128>()),
            gateway_port: 27667,
            gateway_url: String::new(),
            gateway_token: String::new(),
            autostart: false,
            close_to_tray: true,
            always_on_top: false,
        }
    }
}

impl Settings {
    /// 将独立网关的 WS 或 HTTP 地址归一为 HTTP 根地址，本机令牌只用于回环目标。
    fn gateway_endpoint(&self) -> Result<Option<(String, &str)>> {
        if self.gateway_url.is_empty() {
            return Ok(None);
        }
        let mut url = reqwest::Url::parse(&self.gateway_url)
            .map_err(|_| anyhow::anyhow!("独立网关地址无效"))?;
        ensure!(
            matches!(url.scheme(), "http" | "https" | "ws" | "wss")
                && url.has_host()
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
                matches!(url.host_str(), Some("127.0.0.1" | "[::1]" | "localhost")),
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
            self.token.len() >= 32 && self.token.bytes().all(|b| b.is_ascii_hexdigit()),
            "网关令牌无效"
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
        let data = fs::read(path).with_context(|| format!("无法读取 {}", path.display()))?;
        let saved: Self = serde_json::from_slice(&data).context("配置格式无效，原文件已保留")?;
        saved.validate()?;
        Ok(saved)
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

    /// 校验成功后再原子替换配置。
    pub fn save(&self) -> Result<()> {
        let path = config_path()?;
        self.prepare(&path)?.persist(path)?;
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

/// 复用独立网关，否则用标准输入管道将子网关的寿命绑定到桌面进程。
pub fn ensure_gateway(settings: &Settings) -> Result<Option<Child>> {
    let addr = ([127, 0, 0, 1], settings.gateway_port).into();
    if TcpStream::connect_timeout(&addr, Duration::from_millis(200)).is_ok() {
        return Ok(None);
    }
    let exe =
        env::current_exe()?.with_file_name(format!("gyre-gateway{}", env::consts::EXE_SUFFIX));
    let mut cmd = Command::new(&exe);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000); // CREATE_NO_WINDOW
    }
    let child = cmd
        .arg("--desktop")
        .stdin(Stdio::piped())
        .spawn()
        .with_context(|| format!("无法启动 {}", exe.display()))?;
    Ok(Some(child))
}

#[cfg(test)]
mod tests {
    use super::*;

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
