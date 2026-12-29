use super::{App, Message};
use gyre::{Action, Instance, Settings, Status, Transport};
use iced::{
    Center, Color, Element, Fill, Font, Theme, border, color, font, mouse, theme,
    widget::{
        Button, Column, button, checkbox, column, container, image, mouse_area, row, scrollable,
        space, text, text_input, tooltip,
    },
};

/// 以系统明暗模式选择背景与状态色。
pub fn theme(mode: theme::Mode) -> Theme {
    let palette = if mode == theme::Mode::Light {
        theme::Palette {
            background: color!(0xf2f5f9),
            text: color!(0x17263a),
            primary: color!(0x2364c6),
            success: color!(0x087959),
            warning: color!(0x915500),
            danger: color!(0xbd3549),
        }
    } else {
        theme::Palette {
            background: color!(0x151a23),
            text: color!(0xecf2fa),
            primary: color!(0x76baff),
            success: color!(0x42dda4),
            warning: color!(0xffbd65),
            danger: color!(0xff7d8b),
        }
    };
    Theme::custom("Alas-Gyre", palette)
}

/// 使用相同的圆角和状态反馈绘制工具按钮、主操作和设置按钮。
fn button_for<'a>(
    label: &'a str,
    message: Option<Message>,
    accent: Option<Color>,
) -> Button<'a, Message> {
    button(text(label).size(13).width(Fill).center())
        .padding([6, 9])
        .on_press_maybe(message)
        .style(move |theme: &Theme, status| {
            let palette = theme.palette();
            let tint = accent.unwrap_or(palette.text);
            let opacity = match status {
                button::Status::Hovered => 0.22,
                button::Status::Pressed => 0.30,
                button::Status::Disabled => 0.03,
                button::Status::Active => {
                    if accent.is_some() {
                        0.12
                    } else {
                        0.06
                    }
                }
            };
            button::Style {
                background: Some(Color { a: opacity, ..tint }.into()),
                text_color: if status == button::Status::Disabled {
                    Color {
                        a: 0.5,
                        ..palette.text
                    }
                } else {
                    tint
                },
                border: border::rounded(7),
                ..Default::default()
            }
        })
}

/// 以一行文字显示长配置名和任务名，悬停时可查看完整内容。
fn line(label: &str, size: u32, color: Color) -> Element<'_, Message> {
    let title = text(label)
        .size(size)
        .color(color)
        .wrapping(text::Wrapping::None);
    tooltip(
        container(title).width(Fill).clip(true),
        container(text(label).size(13))
            .padding(8)
            .style(container::rounded_box),
        tooltip::Position::FollowCursor,
    )
    .delay(std::time::Duration::from_millis(450))
    .into()
}

impl App {
    /// 主界面、悬浮窗和设置页共用窗口控制。
    pub fn view(&self) -> Element<'_, Message> {
        let palette = self.theme.palette();
        let title = if self.draft.is_some() {
            "设置"
        } else if self.compact {
            self.connection
                .as_ref()
                .map_or("连接中", |c| c.route.label())
        } else {
            "Alas-Gyre"
        };
        let heading = text(title)
            .size(if self.compact { 14 } else { 17 })
            .font(Font {
                weight: font::Weight::Semibold,
                ..Font::with_name(if cfg!(windows) {
                    "Microsoft YaHei UI"
                } else {
                    "Noto Sans CJK SC"
                })
            });
        let (width, padding) = if self.compact {
            (26, [3, 4])
        } else {
            (32, [6, 9])
        };
        let controls = row![
            button_for("−", Some(Message::Minimize), None)
                .width(width)
                .padding(padding),
            button_for("×", Some(Message::Close), None)
                .width(width)
                .padding(padding),
        ]
        .spacing(4);
        let header = if self.compact {
            row![
                heading,
                space().width(Fill),
                button_for("主界面", Some(Message::Toggle), Some(palette.primary))
                    .width(64)
                    .padding([3, 5])
            ]
        } else {
            row![
                image(super::platform::logo()).width(22).height(22),
                heading,
                space().width(Fill)
            ]
        }
        .align_y(Center)
        .spacing(8);
        let titlebar = mouse_area(container(header.push(controls)).center_y(if self.compact {
            26
        } else {
            38
        }))
        .on_press(Message::Drag);
        let content = match &self.draft {
            Some(draft) => self.settings_view(draft),
            None => self.panel_view(),
        };
        let mut body = column![titlebar, content].spacing(if self.compact { 4 } else { 8 });
        if let Some(notice) = &self.notice {
            body = body.push(
                row![
                    text(notice).size(12).color(palette.danger).width(Fill),
                    button_for("×", Some(Message::Dismiss), None).width(30),
                ]
                .align_y(Center),
            );
        }
        container(body)
            .padding(if self.compact { 6 } else { 14 })
            .width(Fill)
            .height(Fill)
            .style(move |_| container::Style {
                border: border::width(1).color(Color {
                    a: 0.18,
                    ..palette.text
                }),
                ..Default::default()
            })
            .into()
    }

    /// 展示连接状态及当前实例列表。
    fn panel_view(&self) -> Element<'_, Message> {
        let palette = self.theme.palette();
        let muted = Color {
            a: 0.65,
            ..palette.text
        };
        let (label, tint) = match self.panel.transport {
            Transport::WebSocket => ("WS 实时连接", palette.success),
            Transport::Http => ("HTTP 轮询", palette.warning),
            Transport::Offline if self.panel.error.is_some() => ("正在重连", palette.danger),
            Transport::Offline => ("连接中", muted),
        };
        let label = match &self.connection {
            Some(gateway) if !self.compact => format!("{} · {label}", gateway.route.label()),
            None => "正在检测网关".to_owned(),
            _ => label.to_owned(),
        };
        let mut status =
            row![text(label).color(tint).size(13), space().width(Fill)].align_y(Center);
        if !self.compact {
            status = status.push(
                text(format!("{} 个配置", self.panel.instances.len()))
                    .color(muted)
                    .size(12),
            );
        }
        let mut list = Column::new().spacing(4);
        if let Some(error) = &self.panel.error {
            list = list.push(text(error).size(12).color(palette.danger));
        }
        for instance in &self.panel.instances {
            list = list.push(self.instance_view(instance));
        }
        if self.panel.instances.is_empty() && self.panel.transport != Transport::Offline {
            list = list.push(text("暂无配置").size(14).color(muted));
        }
        let mut body = Column::new().spacing(8);
        if !self.compact || self.panel.transport != Transport::WebSocket {
            body = body.push(status);
        }
        body = body.push(scrollable(list).height(Fill));
        if !self.compact {
            body = body.push(
                row![
                    button_for("设置", Some(Message::Settings), None).width(78),
                    button_for("打开 WebUI", Some(Message::Web), Some(palette.primary)),
                    button_for("悬浮窗", Some(Message::Toggle), None).width(78),
                ]
                .spacing(8),
            );
        }
        body.into()
    }

    /// 单击主按钮，双击行打开 WebUI，右击切换到重启操作。
    fn instance_view<'a>(&'a self, instance: &'a Instance) -> Element<'a, Message> {
        let palette = self.theme.palette();
        let muted = Color {
            a: 0.65,
            ..palette.text
        };
        let (status, tint) = match instance.status {
            Status::Idle => ("空闲", muted),
            Status::Running => ("运行中", palette.success),
            Status::Error => ("异常", palette.danger),
            Status::Updating => ("更新中", palette.warning),
            Status::Unknown => ("未知", muted),
        };
        let name = &instance.name;
        let action = self.panel.action(name);
        let menu = self.menu.as_ref() == Some(name);
        let (label, accent, command) = match action {
            Some(_) if menu => ("重启", palette.warning, Some(Action::Restart)),
            Some(Action::Start) => ("启动", palette.success, action),
            Some(Action::Stop) => ("停止", palette.danger, action),
            _ if self.panel.pending.contains(name) => ("处理中", muted, None),
            _ => ("不可用", muted, None),
        };
        let command = command.map(|action| Message::Control(self.generation, name.clone(), action));
        let mut details = column![
            row![
                line(name, 15, palette.text),
                text(status).size(12).color(tint),
            ]
            .align_y(Center)
            .spacing(6),
        ]
        .spacing(2)
        .width(Fill);
        if let Some(task) = &instance.task {
            details = details.push(line(task, 12, muted));
        }
        let dot = container(space().width(9).height(9)).style(move |_| container::Style {
            background: Some(tint.into()),
            border: border::rounded(5),
            ..Default::default()
        });
        let mut action_button = button_for(label, command, Some(accent)).width(66);
        let mut items = row![dot].align_y(Center);
        if self.compact {
            let caption = match &instance.task {
                Some(task) => format!("{name}  {task}"),
                None => name.clone(),
            };
            let title = text(caption.clone())
                .size(13)
                .wrapping(text::Wrapping::None);
            let title = tooltip(
                container(title).width(Fill).clip(true),
                container(text(format!("{caption}  ·  {status}")).size(13))
                    .padding(8)
                    .style(container::rounded_box),
                tooltip::Position::FollowCursor,
            )
            .delay(std::time::Duration::from_millis(350));
            action_button = action_button.width(54).padding([3, 5]);
            items = items.push(title);
        } else {
            items = items.push(details);
        }
        let row = items
            .push(action_button)
            .spacing(if self.compact { 6 } else { 10 });
        let card = container(row)
            .padding([0, 10])
            .center_y(if self.compact { 33 } else { 56 })
            .style(move |_| container::Style {
                background: Some(
                    Color {
                        a: if menu { 0.09 } else { 0.04 },
                        ..palette.text
                    }
                    .into(),
                ),
                border: border::rounded(9),
                ..Default::default()
            });
        let mut area = mouse_area(card)
            .interaction(mouse::Interaction::Pointer)
            .on_double_click(Message::Web);
        if action.is_some() {
            area = area.on_right_press(Message::Menu(name.clone()));
        }
        if self.menu.is_some() {
            area = area.on_press(Message::ClearMenu);
        }
        area.into()
    }

    /// 编辑副本，保存前保留原连接及窗口行为。
    fn settings_view<'a>(&'a self, draft: &'a Settings) -> Element<'a, Message> {
        let palette = self.theme.palette();
        let muted = Color {
            a: 0.65,
            ..palette.text
        };
        let mut form = column![
            text("WebUI 地址").size(13).color(muted),
            text_input("http://127.0.0.1:22267", &draft.webui_url)
                .on_input(Message::Url)
                .size(14)
                .padding(10),
            text("WebUI 密码").size(13).color(muted),
            text_input("可选", &draft.password)
                .secure(true)
                .on_input(Message::Password)
                .size(14)
                .padding(10),
            text("独立网关地址（留空自动检测本机）")
                .size(13)
                .color(muted),
            text_input("https://gateway.example.com", &draft.gateway_url)
                .on_input(Message::GatewayUrl)
                .size(14)
                .padding(10),
            text("独立网关令牌").size(13).color(muted),
            text_input("本机可留空，远端必填", &draft.gateway_token)
                .secure(true)
                .on_input(Message::GatewayToken)
                .size(14)
                .padding(10),
        ]
        .spacing(8);
        #[cfg(windows)]
        {
            form = form.push(
                checkbox(draft.autostart)
                    .label("开机自启动")
                    .text_size(14)
                    .on_toggle(Message::Autostart),
            );
        }
        if self.tray.is_some() {
            form = form.push(
                checkbox(draft.close_to_tray)
                    .label("关闭时隐藏到托盘")
                    .text_size(14)
                    .on_toggle(Message::CloseToTray),
            );
        }
        form = form.push(
            checkbox(draft.always_on_top)
                .label("主窗口置顶")
                .text_size(14)
                .on_toggle(Message::AlwaysOnTop),
        );
        if let Some(warning) = &self.gateway_warning {
            form = form.push(text(warning).size(12).color(palette.warning));
        }
        let current = match &self.connection {
            Some(link) => match link.embedded_port {
                Some(port) => format!("内置网关  {port}  ·  本机检测端口  {}", draft.gateway_port),
                None => format!("当前连接  {}", link.route.label()),
            },
            None => format!("检测本机独立网关  {}", draft.gateway_port),
        };
        let save = self.panel.pending.is_empty().then_some(Message::Save);
        column![
            scrollable(form).height(Fill),
            text(current).size(12).color(muted),
            row![
                button_for("取消", Some(Message::Cancel), None),
                button_for(
                    if save.is_some() {
                        "保存"
                    } else {
                        "等待操作完成"
                    },
                    save,
                    Some(palette.primary)
                ),
            ]
            .spacing(8),
        ]
        .spacing(12)
        .into()
    }
}
