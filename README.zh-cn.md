# Alas-Gyre

用一个 Windows 小窗口查看 AzurLaneAutoScript（ALAS）实例、当前任务和调度状态。桌面端采用 Rust 和 Iced，界面为简体中文，跟随系统明暗模式。

[English](README.md) · [本地网关 API](docs/api.md) · [GPL-3.0](LICENSE)

<img src="docs/images/panel.png" width="358" alt="示例配置及启动和停止按钮"> <img src="docs/images/compact.png" width="268" alt="置顶悬浮窗">

## 第一次使用

1. 正常启动 ALAS。在运行桌面端的电脑上，用浏览器确认能打开原生 WebUI。
2. 解压 `Alas-Gyre-Windows-x64.zip`，双击 `Alas-Gyre.exe`。客户端已内置网关，单个 EXE 即可运行。
3. 在设置页填入 WebUI 根地址和可选的原生密码，点击「保存」。默认地址为 `http://127.0.0.1:22267`，支持 HTTP 和 HTTPS。地址中不要包含账号、路径或查询参数。
4. 等待实例列表出现。点击行尾按钮启动或停止调度，右击实例行后点击「重启」。双击实例行或点击「打开 WebUI」即可在浏览器查看 ALAS 日志、截图和配置。

如果 ALAS 运行在另一台机器，填写本机能访问且支持 WebSocket 的 WebUI 地址。远端只监听 `127.0.0.1` 时，直接填写远端局域网 IP 无法连接。请使用已有的安全访问入口。只向可信的 WebUI 提交密码，跨主机连接优先使用 HTTPS。

<img src="docs/images/settings.png" width="358" alt="连接、开机自启动、托盘和置顶设置"> <img src="docs/images/gateway.png" width="358" alt="独立网关的监听地址、令牌与第三方入口">

## 日常操作

- 「悬浮窗」切换为紧凑置顶视图。点击「主界面」即可返回。可在设置中另行开启主窗口置顶和 Windows 登录自启动。
- 默认关闭窗口后隐藏到系统托盘。左击托盘图标恢复主界面，右击可切换视图或退出。
- 离线时暂停控制并自动重连。如果操作结果未确认，先等待状态刷新或打开 WebUI 核对，再决定是否再次操作。

## 网关如何选择

启动和保存连接设置后立即检测。每轮检测结束后等待 4 秒，再按以下顺序选择可用网关。主窗口和悬浮窗会显示当前来源。

| 优先级 | 网关 | 如何使用 |
| --- | --- | --- |
| 1 | 自定义网关 | 在「设置」中填写独立网关地址和令牌。支持 HTTP、HTTPS、WS、WSS 根地址，也可带 `/ws` 或 `/rpc` |
| 2 | 本机独立网关 | 单独下载 `Alas-Gyre-Gateway-Windows-x64.zip`，运行 `gyre-gateway.exe`。同机共用配置时，客户端的独立网关地址和令牌都可留空 |
| 3 | 内置网关 | 以上网关不可用时，客户端在进程内自动启用网关。使用系统分配的回环端口，可在设置页查看 |

先开客户端再开独立网关也能自动切换。程序会等待正在执行的控制结束，再清空旧实例并重新订阅。独立网关失联后会自动回退，恢复后重新优先使用。若网关可用但 ALAS 离线，客户端会保留当前网关并显示上游错误。不同网关可能连接不同的 ALAS，操作前请确认窗口显示的来源。

## 管理独立网关

脚本需要固定端口或在桌面退出后继续运行时，单独启动 `gyre-gateway.exe`，按 Ctrl+C 停止。在「设置 → 本机独立网关」可修改监听地址与端口、复制 WS 和 HTTP 入口、显示或重置令牌。保存时应用，取消会放弃改动。更换端点后独立进程自动重新监听。

- 默认监听 `127.0.0.1:27667`。回环和私有 IPv4 可直接保存。其他地址（含 `0.0.0.0`、`100.64.0.0/10`）需要二次确认。内置网关始终只监听回环。仅支持 IPv4。
- 所有连接都需令牌。监控程序用只读令牌查询或订阅，启停和重启需要读写令牌。每类令牌各一个，重置保存后使用该令牌的程序都需更新。原令牌保留为读写令牌。
- 连接其他机器时，在「常规」填写自定义网关地址和对方的令牌。客户端不扫描局域网。HTTP 和 WS 会明文传输令牌，请仅在可信网络中使用，远程访问建议通过 HTTPS 或 WSS。浏览器仍打开本机设置中的 WebUI 地址，远端网关使用自己配置的 ALAS。

桌面端优先使用 WebSocket，失败时通过 HTTP 查询或控制。**升级后 `instances.list` 只查询一次。** 持续接收推送请调用 `instances.subscribe`，取消时调用 `instances.unsubscribe`。网关到 ALAS 仍需原生 WebSocket。详见[网关配置和 API](docs/api.md)。

桌面和独立网关默认共用 `%APPDATA%\Alas-Gyre\settings.json`，也可用 `GYRE_CONFIG` 指定路径。**WebUI 密码和网关令牌以明文保存，请勿共享配置文件。**

## 从旧版升级

将新版解压到独立目录，重新填写 WebUI 地址。新版不读取旧版 `config.json`，不需要安装 Python、写入 ALAS 目录、替换启动命令或部署额外运行时。它不会清理服务器上已有的文件或服务。原生页面附带的日志内容会被忽略，网关没有日志接口。

## 从源码构建

准备稳定版 Rust 和对应的 Windows 链接工具链。在仓库根目录运行以下命令，两个程序都会生成在 `target/release`。

```powershell
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
cargo build --workspace --release --locked
.\target\release\Alas-Gyre.exe
```

自动测试使用隔离配置和模拟 WebUI，不需要真实 ALAS。
