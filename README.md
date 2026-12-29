# Alas-Gyre

A compact Windows controller for AzurLaneAutoScript (ALAS). The Rust and Iced desktop app shows instances, scheduler status and current tasks. It uses a Simplified Chinese interface and follows the system theme.

[简体中文](README.zh-cn.md) · [Local gateway API (中文)](docs/api.md) · [GPL-3.0](LICENSE)

<img src="docs/images/panel.png" width="358" alt="Example instances and scheduler controls"> <img src="docs/images/compact.png" width="268" alt="Compact always-on-top mode">

## Quick start

1. Start ALAS as usual. Check that its native WebUI opens in a browser on the desktop machine.
2. Extract `Alas-Gyre-Windows-x64.zip`. Keep `Alas-Gyre.exe` and `gyre-gateway.exe` together and run `Alas-Gyre.exe`.
3. Enter the WebUI root URL and optional ALAS password, then select **保存** (Save). The default is `http://127.0.0.1:22267`. Use an HTTP or HTTPS origin without credentials, a subpath or query parameters.
4. Use the button on each row to start or stop the scheduler. Right-click a row and choose **重启** to restart. Double-click a row or select **打开 WebUI** to open ALAS for logs, screenshots and configuration.

For a remote ALAS host, use a trusted WebUI address reachable from your desktop with WebSocket support. A remote server listening only on `127.0.0.1` cannot be reached by entering its LAN IP. Prefer HTTPS for remote connections.

<img src="docs/images/settings.png" width="358" alt="WebUI address, password, startup, tray and window settings">

## Window controls

- **悬浮窗** opens an always-on-top compact view. Select **主界面** to return. Settings include Windows login startup and the main window's always-on-top option.
- Closing the window hides it in the system tray by default. Left-click the tray icon to restore it or right-click for mode switching and exit.
- Controls are disabled while disconnected. The app reconnects automatically. If the outcome of an operation is unclear, check the next status update or the WebUI before trying again.

## Local gateway

The desktop launches a local child gateway and stops it on exit. Scripts can also run `gyre-gateway.exe` first. The desktop reuses an existing gateway. Stop a standalone gateway with Ctrl+C.

The gateway shares a status snapshot across clients and translates requests into button actions within a native PyWebIO session. The desktop prefers WebSocket and falls back to HTTP with the same JSON-RPC methods. The connection from the gateway to ALAS still requires WebSocket. Changes to the native WebUI protocol may affect status detection or control.

Both programs use `%APPDATA%\Alas-Gyre\settings.json` or the file specified by `GYRE_CONFIG`. The gateway binds only to loopback, defaulting to `127.0.0.1:27667`. Exit both programs before changing the port or token. **The file contains the generated gateway token and optional WebUI password in plain text. Keep it private.**

## Upgrading

Extract this version to a new directory and enter the WebUI settings again. It leaves legacy `config.json` and existing server files and services untouched. No Python installation, ALAS directory changes, custom launcher or server runtime is required. The gateway ignores log content embedded in page updates and has no log endpoint.

## Build from source

With stable Rust and the corresponding Windows linker toolchain, run the following commands in the repository root. Both executables land in `target/release`. Tests use isolated settings and mock WebUI sessions.

```powershell
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
cargo build --workspace --release --locked
.\target\release\Alas-Gyre.exe
```
