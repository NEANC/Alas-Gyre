#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod control;
mod gateway;
mod platform;
mod settings;
mod view;

use control::Panel;
use gateway::{Connection, Route};
use gyre::{Action, Instance, Settings, Snapshot, Transport};
use iced::{Font, Size, Subscription, Task, Theme, system, theme, window};
use settings::{Draft, Key, Page};
use std::time::Duration;

const MAIN: Size = Size::new(358.0, 432.0);
const SETTINGS: Size = Size::new(358.0, 548.0);

struct App {
    settings: Settings,
    draft: Option<Draft>,
    connection: Option<Connection>,
    generation: u64,
    gateway_warning: Option<String>,
    panel: Panel,
    compact: bool,
    window: Option<window::Id>,
    tray: Option<platform::Tray>,
    theme: Theme,
    menu: Option<String>,
    notice: Option<String>,
}

#[derive(Debug, Clone)]
enum Message {
    Opened(window::Id),
    Theme(theme::Mode),
    Detected(u64, Route, Option<String>),
    ExternalSettings(u64),
    GatewayStopped(u64, String),
    Snapshot(u64, Transport, Snapshot),
    Control(u64, String, Action),
    Finished(u64, String, Result<Instance, String>),
    Menu(String),
    Dismiss,
    ClearMenu,
    Web,
    OpenResult(Result<(), String>),
    Settings,
    Url(String),
    Password(String),
    GatewayUrl(String),
    GatewayToken(String),
    Page(Page),
    BindAddress(String),
    BindPort(String),
    Reveal(Key),
    Reset(Key),
    CopyToken(Key),
    CopyUrl(String),
    ConfirmBind,
    Autostart(bool),
    CloseToTray(bool),
    AlwaysOnTop(bool),
    Save,
    Cancel,
    Drag,
    Minimize,
    Toggle,
    Show,
    Close,
    Quit,
}

/// 桌面程序可单独启动，网关由应用的异步任务管理。
fn main() -> anyhow::Result<()> {
    let first_run = !gyre::config_path()?.exists();
    let settings = Settings::load()?;

    iced::application(
        move || App::boot(settings.clone(), first_run),
        App::update,
        App::view,
    )
    .title("Alas-Gyre")
    .window(window::Settings {
        size: if first_run { SETTINGS } else { MAIN },
        position: window::Position::Centered,
        decorations: false,
        resizable: false,
        exit_on_close_request: false,
        icon: platform::window_icon(),
        ..Default::default()
    })
    .default_font(Font::with_name(if cfg!(windows) {
        "Microsoft YaHei UI"
    } else {
        "Noto Sans CJK SC"
    }))
    .theme(|app: &App| app.theme.clone())
    .subscription(App::subscription)
    .run()?;
    Ok(())
}

impl App {
    /// 首次启动显示设置，同时订阅网关状态。
    fn boot(settings: Settings, first_run: bool) -> (Self, Task<Message>) {
        let check = gateway::check(settings.clone(), 0, false);
        let tray = platform::tray();
        let notice = tray.as_ref().err().map(|e| format!("托盘不可用：{e}"));
        let app = Self {
            draft: first_run.then(|| Draft::new(&settings)),
            settings,
            connection: None,
            generation: 0,
            gateway_warning: None,
            panel: Panel::default(),
            compact: false,
            window: None,
            tray: tray.ok(),
            theme: view::theme(theme::Mode::Dark),
            menu: None,
            notice,
        };
        (
            app,
            Task::batch([check, system::theme().map(Message::Theme)]),
        )
    }

    /// 撤销旧连接及其操作入口，迟到的快照不能覆盖新实例。
    fn disconnect(&mut self) {
        self.generation += 1;
        self.connection = None;
        self.panel = Panel::default();
        self.menu = None;
        self.gateway_warning = None;
    }

    /// 控制未结束时留在原网关，下一轮探测再决定是否切换。
    fn select_gateway(&mut self, route: Route, warning: Option<String>) -> Task<Message> {
        let mut open = Task::none();
        if self.panel.pending.is_empty() && self.connection.as_ref().map(|c| c.route) != Some(route)
        {
            self.disconnect();
            match Connection::open(&self.settings, route, self.generation) {
                Ok((connection, task)) => {
                    self.connection = Some(connection);
                    open = Task::batch([task, self.layout(false)]);
                }
                Err(error) => self.notice = Some(format!("网关连接失败：{error}")),
            }
        }
        self.gateway_warning = warning;
        Task::batch([
            open,
            gateway::check(self.settings.clone(), self.generation, true),
        ])
    }

    /// 接收窗口、系统主题及托盘事件。
    fn subscription(&self) -> Subscription<Message> {
        Subscription::batch([
            window::open_events().map(Message::Opened),
            window::close_requests().map(|_| Message::Close),
            system::theme_changes().map(Message::Theme),
            #[cfg(windows)]
            Subscription::run(platform::events),
        ])
    }

    /// 悬浮窗每行占用 37 像素，异常状态额外保留一行提示。
    fn compact_size(&self) -> Size {
        let rows = self.panel.instances.len().clamp(1, 8);
        let banner = if self.panel.transport == Transport::WebSocket {
            0.0
        } else {
            26.0
        };
        Size::new(268.0, 48.0 + rows as f32 * 37.0 + banner)
    }

    /// 切换尺寸及置顶状态，必要时恢复已隐藏窗口。
    fn layout(&self, show: bool) -> Task<Message> {
        let Some(id) = self.window else {
            return Task::none();
        };
        let size = if self.compact {
            self.compact_size()
        } else if self.draft.is_some() {
            SETTINGS
        } else {
            MAIN
        };
        let level = if self.compact || self.settings.always_on_top {
            window::Level::AlwaysOnTop
        } else {
            window::Level::Normal
        };
        let mut tasks = vec![window::set_level(id, level), window::resize(id, size)];
        if show {
            tasks.extend([
                window::set_mode(id, window::Mode::Windowed),
                window::minimize(id, false),
                window::gain_focus(id),
            ]);
        }
        Task::batch(tasks)
    }

    /// 其他客户端保存后丢弃旧连接，避免用旧凭据重新启动内置服务。
    fn reload_settings(&mut self) -> bool {
        if self.panel.pending.is_empty()
            && let Ok(latest) = Settings::load()
            && latest != self.settings
        {
            self.settings = latest;
            self.disconnect();
            return true;
        }
        false
    }

    /// 校验配置，保持注册表和配置文件一致。
    fn save(&mut self, confirmed: bool) -> anyhow::Result<()> {
        let Some(form) = self.draft.as_mut() else {
            return Ok(());
        };
        let Some(draft) = form.prepare(confirmed)? else {
            self.notice = None;
            return Ok(());
        };
        if draft.listen_addr() != self.settings.listen_addr() {
            // 绑定临时端口确认该地址属于本机，不对外监听或占用运行中的端口。
            let check = tokio::net::TcpSocket::new_v4()?;
            let port = if self.settings.gateway_port == draft.gateway_port {
                0
            } else {
                draft.gateway_port
            };
            check
                .bind((draft.gateway_bind, port).into())
                .map_err(|_| anyhow::anyhow!("请检查监听地址是否属于本机、端口是否已占用"))?;
        }
        let startup_changed = draft.autostart != self.settings.autostart;
        if startup_changed {
            platform::autostart(draft.autostart)?;
        }
        if let Err(error) = draft.save(&self.settings) {
            if startup_changed {
                platform::autostart(self.settings.autostart)?;
            }
            return Err(error);
        }
        let changed = draft.webui_url != self.settings.webui_url
            || draft.password != self.settings.password
            || draft.gateway_url != self.settings.gateway_url
            || draft.gateway_token != self.settings.gateway_token
            || draft.listen_addr() != self.settings.listen_addr()
            || draft.token != self.settings.token
            || draft.readonly_token != self.settings.readonly_token;
        self.settings = draft;
        if changed {
            self.disconnect();
        }
        self.draft = None;
        self.notice = None;
        Ok(())
    }

    /// 串行处理界面消息，网络请求在后台执行。
    fn update(&mut self, message: Message) -> Task<Message> {
        if !matches!(
            message,
            Message::Menu(_) | Message::Snapshot(..) | Message::Detected(..) | Message::Theme(_)
        ) {
            self.menu = None;
        }
        match message {
            Message::Opened(id) => {
                self.window = Some(id);
                return self.layout(false);
            }
            Message::Theme(mode) => self.theme = view::theme(mode),
            Message::Detected(generation, route, warning) => {
                if generation == self.generation {
                    return self.select_gateway(route, warning);
                }
            }
            Message::ExternalSettings(generation) => {
                if generation == self.generation {
                    let changed = self.draft.is_none() && self.reload_settings();
                    return Task::batch([
                        self.layout(false),
                        gateway::check(self.settings.clone(), self.generation, !changed),
                    ]);
                }
            }
            Message::GatewayStopped(generation, error) => {
                if generation == self.generation {
                    self.disconnect();
                    self.notice = Some(format!("内置网关停止：{error}"));
                    return gateway::check(self.settings.clone(), self.generation, true);
                }
            }
            Message::Snapshot(generation, transport, snapshot) => {
                if generation != self.generation {
                    return Task::none();
                }
                let size = self.compact_size();
                self.panel.receive(transport, snapshot);
                if self.compact && size != self.compact_size() {
                    return self.layout(false);
                }
            }
            Message::Menu(name) => {
                self.menu = (self.menu.as_ref() != Some(&name)).then_some(name);
            }
            Message::Dismiss => self.notice = None,
            Message::ClearMenu => self.menu = None,
            Message::Control(generation, name, action) => {
                if generation == self.generation
                    && let Some(connection) = &self.connection
                    && self.panel.begin(&name, action)
                {
                    self.notice = None;
                    let client = connection.client.clone();
                    return Task::perform(
                        async move {
                            let result = client
                                .control(&name, action)
                                .await
                                .map_err(|e| e.to_string());
                            // 双击时，第二次按下仍应落在禁用的按钮上。
                            tokio::time::sleep(Duration::from_millis(400)).await;
                            Message::Finished(generation, name, result)
                        },
                        |message| message,
                    );
                }
            }
            Message::Finished(generation, name, result) => {
                if generation != self.generation {
                    return Task::none();
                }
                self.panel.finish(&name, result.as_ref().ok().cloned());
                if let Err(error) = result {
                    self.notice = Some(format!("{name} 操作失败：{error}"));
                }
            }
            Message::Web => {
                let url = self.settings.webui_url.clone();
                return Task::perform(
                    async move {
                        tokio::task::spawn_blocking(move || open::that(url))
                            .await
                            .map_err(|e| e.to_string())?
                            .map_err(|e| e.to_string())
                    },
                    Message::OpenResult,
                );
            }
            Message::OpenResult(result) => {
                self.notice = result.err().map(|e| format!("无法打开 WebUI：{e}"));
            }
            Message::Settings => {
                self.notice = None;
                let changed = self.reload_settings();
                self.draft = Some(Draft::new(&self.settings));
                if changed {
                    return Task::batch([
                        self.layout(false),
                        gateway::check(self.settings.clone(), self.generation, false),
                    ]);
                }
                return self.layout(false);
            }
            Message::Cancel => {
                self.draft = None;
                self.notice = None;
                return self.layout(false);
            }
            Message::Save | Message::ConfirmBind if self.panel.pending.is_empty() => {
                let generation = self.generation;
                if let Err(error) = self.save(matches!(message, Message::ConfirmBind)) {
                    if let Some(form) = self.draft.as_mut()
                        && matches!(form.page, Page::Confirm(_))
                    {
                        form.select(Page::Gateway);
                    }
                    self.notice = Some(format!("保存失败：{error}"));
                } else if generation != self.generation {
                    return Task::batch([
                        self.layout(false),
                        gateway::check(self.settings.clone(), self.generation, false),
                    ]);
                } else {
                    return self.layout(false);
                }
            }
            Message::Save | Message::ConfirmBind => {}
            Message::Page(page) => {
                if let Some(form) = &mut self.draft {
                    self.notice = None;
                    form.select(page);
                }
            }
            Message::BindAddress(value) => {
                if let Some(form) = &mut self.draft {
                    form.address = value;
                    form.select(Page::Gateway);
                }
            }
            Message::BindPort(value) => {
                if let Some(form) = &mut self.draft {
                    form.port = value;
                    form.select(Page::Gateway);
                }
            }
            Message::Reveal(key) => {
                if let Some(form) = &mut self.draft {
                    form.reveal(key);
                }
            }
            Message::Reset(key) => {
                if let Some(form) = &mut self.draft {
                    form.reset(key);
                }
            }
            Message::CopyToken(key) => {
                if let Some(form) = &mut self.draft {
                    form.hint = Some(format!("已复制{}，请妥善保管", key.label()));
                    return iced::clipboard::write(key.value(&form.settings).to_owned());
                }
            }
            Message::CopyUrl(url) => {
                if let Some(form) = &mut self.draft {
                    form.hint = Some("已复制连接地址".into());
                    return iced::clipboard::write(url);
                }
            }
            Message::Url(url) => {
                if let Some(draft) = &mut self.draft {
                    draft.settings.webui_url = url;
                }
            }
            Message::Password(password) => {
                if let Some(draft) = &mut self.draft {
                    draft.settings.password = password;
                }
            }
            Message::GatewayUrl(url) => {
                if let Some(draft) = &mut self.draft {
                    draft.settings.gateway_url = url;
                }
            }
            Message::GatewayToken(token) => {
                if let Some(draft) = &mut self.draft {
                    draft.settings.gateway_token = token;
                }
            }
            Message::Autostart(enabled) => {
                if let Some(draft) = &mut self.draft {
                    draft.settings.autostart = enabled;
                }
            }
            Message::CloseToTray(enabled) => {
                if let Some(draft) = &mut self.draft {
                    draft.settings.close_to_tray = enabled;
                }
            }
            Message::AlwaysOnTop(enabled) => {
                if let Some(draft) = &mut self.draft {
                    draft.settings.always_on_top = enabled;
                }
            }
            Message::Drag => {
                if let Some(id) = self.window {
                    return window::drag(id);
                }
            }
            Message::Minimize => {
                if let Some(form) = &mut self.draft {
                    form.visible = None;
                }
                if let Some(id) = self.window {
                    return window::minimize(id, true);
                }
            }
            Message::Toggle | Message::Show => {
                self.compact = matches!(message, Message::Toggle) && !self.compact;
                self.draft = None;
                return self.layout(true);
            }
            Message::Close if self.settings.close_to_tray && self.tray.is_some() => {
                self.draft = None;
                if let Some(id) = self.window {
                    return window::set_mode(id, window::Mode::Hidden);
                }
            }
            Message::Close | Message::Quit => return iced::exit(),
        }
        Task::none()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gyre::Status;

    /// 切换等待在途操作完成，旧网关中的同名实例和按键不能影响当前连接。
    #[test]
    fn gateway_switch_discards_stale_messages() {
        let mut app = App {
            settings: Settings {
                gateway_url: "http://127.0.0.1:30333".into(),
                ..Default::default()
            },
            draft: None,
            connection: None,
            generation: 0,
            gateway_warning: None,
            panel: Panel::default(),
            compact: false,
            window: None,
            tray: None,
            theme: Theme::Dark,
            menu: None,
            notice: None,
        };
        let _initial = app.select_gateway(Route::Local, None);
        let old = app.generation;
        let snapshot = |status| Snapshot {
            instances: vec![Instance {
                name: "demo".into(),
                status,
                task: None,
            }],
            error: None,
            read_only: false,
        };
        let _ = app.update(Message::Snapshot(
            old,
            Transport::WebSocket,
            snapshot(Status::Idle),
        ));
        assert!(app.panel.begin("demo", Action::Start));
        let _ = app.update(Message::Detected(old, Route::Custom, None));
        assert_eq!(app.generation, old);
        let _ = app.update(Message::Finished(
            old,
            "demo".into(),
            Ok(snapshot(Status::Running).instances.pop().unwrap()),
        ));
        let _new = app.update(Message::Detected(old, Route::Custom, None));
        assert_eq!(app.connection.as_ref().unwrap().route, Route::Custom);
        assert!(app.panel.instances.is_empty());
        let _ = app.update(Message::Snapshot(
            app.generation,
            Transport::Http,
            snapshot(Status::Idle),
        ));
        let _ = app.update(Message::Snapshot(
            old,
            Transport::WebSocket,
            snapshot(Status::Running),
        ));
        let _ = app.update(Message::Control(old, "demo".into(), Action::Start));
        assert_eq!(app.panel.action("demo"), Some(Action::Start));
        assert!(app.panel.pending.is_empty());
    }
}
