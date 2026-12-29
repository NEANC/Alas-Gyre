use iced::window;

#[cfg(windows)]
pub type Tray = tray_icon::TrayIcon;
#[cfg(not(windows))]
pub type Tray = ();

/// 加载随程序发布的图标，供窗口和托盘共用。
fn icon() -> image::RgbaImage {
    image::load_from_memory_with_format(
        include_bytes!("../../../assets/alas.ico"),
        image::ImageFormat::Ico,
    )
    .expect("应用图标损坏")
    .into_rgba8()
}

/// 缓存标题栏图案，避免每次刷新重新解码。
pub fn logo() -> iced::widget::image::Handle {
    use iced::widget::image::Handle;
    use std::sync::OnceLock;
    static LOGO: OnceLock<Handle> = OnceLock::new();
    LOGO.get_or_init(|| {
        let image = image::imageops::resize(&icon(), 48, 48, image::imageops::FilterType::Lanczos3);
        Handle::from_rgba(48, 48, image.into_raw())
    })
    .clone()
}

/// 创建窗口图标。
pub fn window_icon() -> Option<window::Icon> {
    let image = icon();
    let (width, height) = image.dimensions();
    window::icon::from_rgba(image.into_raw(), width, height).ok()
}

/// 在主线程安装托盘图标及菜单。
#[cfg(windows)]
pub fn tray() -> anyhow::Result<Tray> {
    use tray_icon::menu::{Menu, MenuItem, PredefinedMenuItem};
    let menu = Menu::new();
    menu.append(&MenuItem::with_id("show", "显示主界面", true, None))?;
    menu.append(&MenuItem::with_id("toggle", "切换悬浮窗", true, None))?;
    menu.append(&PredefinedMenuItem::separator())?;
    menu.append(&MenuItem::with_id("quit", "退出", true, None))?;
    let image = icon();
    let (width, height) = image.dimensions();
    let icon = tray_icon::Icon::from_rgba(image.into_raw(), width, height)?;
    Ok(tray_icon::TrayIconBuilder::new()
        .with_icon(icon)
        .with_tooltip("Alas-Gyre")
        .with_menu(Box::new(menu))
        .with_menu_on_left_click(false)
        .build()?)
}

/// 将系统菜单和托盘点击转为窗口消息。
#[cfg(windows)]
pub fn events() -> impl iced::futures::Stream<Item = super::Message> {
    use super::Message;
    use std::sync::Arc;
    use tray_icon::{MouseButton, MouseButtonState, TrayIconEvent, menu::MenuEvent};

    let (tx, rx) = iced::futures::channel::mpsc::unbounded();
    let menu_tx = tx.clone();
    MenuEvent::set_event_handler(Some(Arc::new(move |event| {
        let message = match event.id.0.as_str() {
            "show" => Message::Show,
            "toggle" => Message::Toggle,
            "quit" => Message::Quit,
            _ => return,
        };
        let _ = menu_tx.unbounded_send(message);
    })));
    TrayIconEvent::set_event_handler(Some(move |event| {
        if matches!(
            event,
            TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            }
        ) {
            let _ = tx.unbounded_send(Message::Show);
        }
    }));
    rx
}

/// 更新当前用户的登录启动项。
#[cfg(windows)]
pub fn autostart(enabled: bool) -> anyhow::Result<()> {
    use winreg::{RegKey, enums::HKEY_CURRENT_USER};
    let user = RegKey::predef(HKEY_CURRENT_USER);
    let (run, _) = user.create_subkey(r"Software\Microsoft\Windows\CurrentVersion\Run")?;
    if enabled {
        let exe = std::env::current_exe()?;
        run.set_value("Alas-Gyre", &format!("\"{}\"", exe.display()))?;
    } else if let Err(error) = run.delete_value("Alas-Gyre")
        && error.kind() != std::io::ErrorKind::NotFound
    {
        return Err(error.into());
    }
    Ok(())
}

/// 非 Windows 平台使用普通窗口。
#[cfg(not(windows))]
pub fn tray() -> anyhow::Result<Tray> {
    anyhow::bail!("当前平台不支持托盘")
}

/// 非 Windows 平台保留原有设置。
#[cfg(not(windows))]
pub fn autostart(_: bool) -> anyhow::Result<()> {
    Ok(())
}
