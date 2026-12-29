#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod control;
mod platform;
mod view;

use control::Panel;
use gyre::{Action, Client, Instance, Settings, Snapshot, Transport};
use iced::{Font, Size, Subscription, Task, Theme, futures::stream, system, theme, window};
use std::time::Duration;

const MAIN: Size = Size::new(358.0, 432.0);

struct App {
    settings: Settings,
    draft: Option<Settings>,
    client: Client,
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
    Snapshot(Transport, Snapshot),
    Control(String, Action),
    Finished(String, Result<Instance, String>),
    Menu(String),
    Dismiss,
    ClearMenu,
    Web,
    OpenResult(Result<(), String>),
    Settings,
    Url(String),
    Password(String),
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

/// 启动本地网关并持有子进程，直到桌面窗口退出。
fn main() -> anyhow::Result<()> {
    let first_run = !gyre::config_path()?.exists();
    let settings = Settings::load()?;
    let gateway = gyre::ensure_gateway(&settings);
    let notice = gateway.as_ref().err().map(|e| format!("网关启动失败：{e}"));
    let _child = gateway.ok().flatten();

    iced::application(
        move || App::boot(settings.clone(), first_run, notice.clone()),
        App::update,
        App::view,
    )
    .title("Alas-Gyre")
    .window(window::Settings {
        size: MAIN,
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
    fn boot(settings: Settings, first_run: bool, notice: Option<String>) -> (Self, Task<Message>) {
        let client = Client::new(&settings);
        let tray = platform::tray();
        let notice = notice.or_else(|| tray.as_ref().err().map(|e| format!("托盘不可用：{e}")));
        let app = Self {
            draft: first_run.then(|| settings.clone()),
            settings,
            client: client.clone(),
            panel: Panel::default(),
            compact: false,
            window: None,
            tray: tray.ok(),
            theme: view::theme(theme::Mode::Dark),
            menu: None,
            notice,
        };
        let updates = stream::unfold(None, move |receiver| {
            let client = client.clone();
            async move {
                let mut receiver = receiver.unwrap_or_else(|| client.watch());
                let (transport, snapshot) = receiver.recv().await?;
                Some((Message::Snapshot(transport, snapshot), Some(receiver)))
            }
        });
        (
            app,
            Task::batch([
                Task::run(updates, |event| event),
                system::theme().map(Message::Theme),
            ]),
        )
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

    /// 校验配置，保持注册表和配置文件一致。
    fn save(&mut self) -> anyhow::Result<()> {
        let Some(draft) = self.draft.as_mut() else {
            return Ok(());
        };
        draft.webui_url = draft.webui_url.trim().to_owned();
        draft.validate()?;
        let startup_changed = draft.autostart != self.settings.autostart;
        if startup_changed {
            platform::autostart(draft.autostart)?;
        }
        if let Err(error) = draft.save() {
            if startup_changed {
                platform::autostart(self.settings.autostart)?;
            }
            return Err(error);
        }
        if draft.webui_url != self.settings.webui_url || draft.password != self.settings.password {
            self.panel = Panel::default();
        }
        self.settings = draft.clone();
        self.draft = None;
        self.notice = None;
        Ok(())
    }

    /// 串行处理界面消息，网络请求在后台执行。
    fn update(&mut self, message: Message) -> Task<Message> {
        if !matches!(
            message,
            Message::Menu(_) | Message::Snapshot(..) | Message::Theme(_)
        ) {
            self.menu = None;
        }
        match message {
            Message::Opened(id) => {
                self.window = Some(id);
                return self.layout(false);
            }
            Message::Theme(mode) => self.theme = view::theme(mode),
            Message::Snapshot(transport, snapshot) => {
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
            Message::Control(name, action) => {
                if self.panel.begin(&name, action) {
                    self.notice = None;
                    let client = self.client.clone();
                    return Task::perform(
                        async move {
                            let result = client
                                .control(&name, action)
                                .await
                                .map_err(|e| e.to_string());
                            // 双击时，第二次按下仍应落在禁用的按钮上。
                            tokio::time::sleep(Duration::from_millis(400)).await;
                            Message::Finished(name, result)
                        },
                        |message| message,
                    );
                }
            }
            Message::Finished(name, result) => {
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
                self.draft = Some(self.settings.clone());
            }
            Message::Cancel => {
                self.draft = None;
                self.notice = None;
            }
            Message::Save if self.panel.pending.is_empty() => {
                if let Err(error) = self.save() {
                    self.notice = Some(format!("保存失败：{error}"));
                } else {
                    return self.layout(false);
                }
            }
            Message::Save => {}
            Message::Url(url) => {
                if let Some(draft) = &mut self.draft {
                    draft.webui_url = url;
                }
            }
            Message::Password(password) => {
                if let Some(draft) = &mut self.draft {
                    draft.password = password;
                }
            }
            Message::Autostart(enabled) => {
                if let Some(draft) = &mut self.draft {
                    draft.autostart = enabled;
                }
            }
            Message::CloseToTray(enabled) => {
                if let Some(draft) = &mut self.draft {
                    draft.close_to_tray = enabled;
                }
            }
            Message::AlwaysOnTop(enabled) => {
                if let Some(draft) = &mut self.draft {
                    draft.always_on_top = enabled;
                }
            }
            Message::Drag => {
                if let Some(id) = self.window {
                    return window::drag(id);
                }
            }
            Message::Minimize => {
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
                if let Some(id) = self.window {
                    return window::set_mode(id, window::Mode::Hidden);
                }
            }
            Message::Close | Message::Quit => return iced::exit(),
        }
        Task::none()
    }
}
