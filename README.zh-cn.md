# Alas-Gyre

用一个 Windows 小窗口查看 AzurLaneAutoScript（ALAS）实例、当前任务和调度状态。桌面端采用 Rust 和 Iced，界面为简体中文，跟随系统明暗模式。

[English](README.md) · [本地网关 API](docs/api.md) · [GPL-3.0](LICENSE)

<img src="docs/images/panel.png" width="358" alt="示例配置及启动和停止按钮"> <img src="docs/images/compact.png" width="268" alt="置顶悬浮窗">

## 第一次使用

1. 正常启动 ALAS。在运行桌面端的电脑上，用浏览器确认能打开原生 WebUI。
2. 解压 `Alas-Gyre-Windows-x64.zip`。将 `Alas-Gyre.exe` 和 `gyre-gateway.exe` 放在同一目录，双击 `Alas-Gyre.exe`。
3. 在设置页填入 WebUI 根地址和可选的原生密码，点击「保存」。默认地址为 `http://127.0.0.1:22267`，支持 HTTP 和 HTTPS。地址中不要包含账号、路径或查询参数。
4. 等待实例列表出现。点击行尾按钮启动或停止调度，右击实例行后点击「重启」。双击实例行或点击「打开 WebUI」即可在浏览器查看 ALAS 日志、截图和配置。

如果 ALAS 运行在另一台机器，填写本机能访问且支持 WebSocket 的 WebUI 地址。远端只监听 `127.0.0.1` 时，直接填写远端局域网 IP 无法连接。请使用已有的安全访问入口。只向可信的 WebUI 提交密码，跨主机连接优先使用 HTTPS。

<img src="docs/images/settings.png" width="358" alt="连接、开机自启动、托盘和置顶设置">

## 日常操作

- 「悬浮窗」切换为紧凑置顶视图。点击「主界面」即可返回。可在设置中另行开启主窗口置顶和 Windows 登录自启动。
- 默认关闭窗口后隐藏到系统托盘。左击托盘图标恢复主界面，右击可切换视图或退出。
- 离线时暂停控制并自动重连。如果操作结果未确认，先等待状态刷新或打开 WebUI 核对，再决定是否再次操作。

## 网关做什么

桌面端自动启动本机网关，退出时一并关闭。也可以先单独运行 `gyre-gateway.exe`，供脚本和桌面复用。独立启动的进程可用 Ctrl+C 退出。

网关集中读取原生 WebUI 的实例状态，把启动、停止和重启请求转换为当前 PyWebIO 会话内的按钮操作。客户端优先使用 WebSocket，连接失败时通过 HTTP 调用相同的 JSON-RPC 方法。网关到 ALAS 仍需原生 WebSocket。协议变化可能造成状态未知或控制不可用。

网关只监听 `127.0.0.1:27667`，默认端口可在配置文件修改。桌面和网关共用 `%APPDATA%\Alas-Gyre\settings.json`，也可以用 `GYRE_CONFIG` 指定文件路径。**WebUI 密码和自动生成的本机令牌以明文保存，请勿共享配置文件。** 修改网关端口和令牌前，请退出桌面和网关。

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
