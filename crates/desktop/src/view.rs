use super::{
    App, Message,
    settings::{Draft, Key, Page},
};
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
            _ if self.panel.read_only => ("只读", muted, None),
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

    /// 常规连接参数与本机独立网关分开编辑。
    fn general_form<'a>(&'a self, draft: &'a Settings, muted: Color) -> Element<'a, Message> {
        let palette = self.theme.palette();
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
            text("自定义网关地址（留空自动检测本机）")
                .size(13)
                .color(muted),
            text_input("https://gateway.example.com", &draft.gateway_url)
                .on_input(Message::GatewayUrl)
                .size(14)
                .padding(10),
            text("自定义网关令牌").size(13).color(muted),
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
        form.into()
    }

    /// 查看、复制和重置两个独立凭据，明文不进入按钮消息。
    fn key_row<'a>(&'a self, form: &'a Draft, key: Key, muted: Color) -> Element<'a, Message> {
        let palette = self.theme.palette();
        let visible = form.visible == Some(key);
        let value = key.value(&form.settings);
        let label = if value != key.value(&self.settings) {
            format!("{} · 待保存", key.label())
        } else {
            key.label().to_owned()
        };
        let tools = row![
            text(label).size(13).width(Fill),
            button_for(
                if visible { "隐藏" } else { "显示" },
                Some(Message::Reveal(key)),
                None
            )
            .width(50)
            .padding([4, 5]),
            button_for("复制", Some(Message::CopyToken(key)), Some(palette.primary))
                .width(50)
                .padding([4, 5]),
            button_for("重置", Some(Message::Reset(key)), Some(palette.danger))
                .width(50)
                .padding([4, 5]),
        ]
        .spacing(5)
        .align_y(Center);
        container(
            column![
                tools,
                text(if visible {
                    value
                } else {
                    "•••• •••• •••• ••••"
                })
                .color(if visible { palette.text } else { muted })
                .size(13)
                .font(Font::MONOSPACE)
                .wrapping(text::Wrapping::Glyph),
            ]
            .spacing(5),
        )
        .padding([8, 10])
        .width(Fill)
        .style(move |_| container::Style {
            background: Some(
                Color {
                    a: 0.045,
                    ..palette.text
                }
                .into(),
            ),
            border: border::rounded(8),
            ..Default::default()
        })
        .into()
    }

    /// 独立网关配置与可复制的第三方入口保持同步。
    fn gateway_form<'a>(&'a self, form: &'a Draft, muted: Color) -> Element<'a, Message> {
        let palette = self.theme.palette();
        let fields = row![
            column![
                text("监听地址 · IPv4").size(13).color(muted),
                text_input("127.0.0.1", &form.address)
                    .on_input(Message::BindAddress)
                    .size(14)
                    .padding(8)
            ]
            .spacing(5)
            .width(Fill),
            column![
                text("端口").size(13).color(muted),
                text_input("27667", &form.port)
                    .on_input(Message::BindPort)
                    .size(14)
                    .padding(8)
            ]
            .spacing(5)
            .width(90),
        ]
        .spacing(8);
        let mut body = column![
            fields,
            self.key_row(form, Key::ReadOnly, muted),
            self.key_row(form, Key::ReadWrite, muted),
            text("第三方连接地址").size(13).color(muted),
        ]
        .spacing(9);
        if let Some(urls) = form.urls() {
            for url in urls {
                body = body.push(
                    row![
                        text(url.clone()).size(13).width(Fill),
                        button_for("复制", Some(Message::CopyUrl(url)), Some(palette.primary))
                            .width(50)
                            .padding([4, 5]),
                    ]
                    .align_y(Center)
                    .spacing(4),
                );
            }
        }
        let detail = if form.address.trim() == "0.0.0.0" {
            "以上为本机入口，其他设备请改用本机网卡的 IPv4 地址。"
        } else {
            "需单独运行 gyre-gateway.exe。内置网关始终只限本机。"
        };
        body.push(text(detail).size(12).color(muted)).into()
    }

    /// 用独立确认页展示用户即将开放的具体端点，不在第一次保存时绑定。
    fn confirm_view(&self, addr: std::net::SocketAddrV4) -> Element<'_, Message> {
        let palette = self.theme.palette();
        let risk = if addr.ip().is_unspecified() {
            "这会监听所有 IPv4 网卡，包括公网和虚拟网卡。"
        } else {
            "这个地址不属于回环或私有网段。其他网络上的设备可能访问此网关。"
        };
        column![
            space().height(24),
            text("确认开放独立网关").size(19).color(palette.warning),
            text(addr.to_string()).size(17),
            text(risk).size(14),
            text("HTTP 和 WS 以明文传输令牌。获得读写令牌的设备可以启动、停止和重启 ALAS。请仅允许可信设备访问。").size(14),
            text("如果只在本机使用，建议返回并填写 127.0.0.1。").size(13),
            button_for("确认开放并保存", self.panel.pending.is_empty().then_some(Message::ConfirmBind), Some(palette.danger)),
            button_for("返回修改", Some(Message::Page(Page::Gateway)), None),
        ].spacing(16).into()
    }

    /// 两个设置页共用保存操作，取消时丢弃所有草稿。
    fn settings_view<'a>(&'a self, draft: &'a Draft) -> Element<'a, Message> {
        let palette = self.theme.palette();
        let muted = Color {
            a: 0.65,
            ..palette.text
        };
        let content = match draft.page {
            Page::General => self.general_form(&draft.settings, muted),
            Page::Gateway => self.gateway_form(draft, muted),
            Page::Confirm(addr) => return self.confirm_view(addr),
        };
        let tabs = row![
            button_for(
                "常规",
                Some(Message::Page(Page::General)),
                (draft.page == Page::General).then_some(palette.primary)
            ),
            button_for(
                "本机独立网关",
                Some(Message::Page(Page::Gateway)),
                (draft.page == Page::Gateway).then_some(palette.primary)
            ),
        ]
        .spacing(6);
        let current = match &self.connection {
            Some(link) => match link.embedded_port {
                Some(port) => format!(
                    "内置网关  {port}  ·  本机检测端口  {}",
                    self.settings.gateway_port
                ),
                None => format!("当前连接  {}", link.route.label()),
            },
            None => format!("检测本机独立网关  {}", self.settings.gateway_port),
        };
        let save = self.panel.pending.is_empty().then_some(Message::Save);
        column![
            tabs,
            scrollable(content).height(Fill),
            text(draft.hint.as_deref().unwrap_or(&current).to_owned())
                .size(12)
                .color(if draft.hint.is_some() {
                    palette.primary
                } else {
                    muted
                }),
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
