# Alas-Gyre

A compact Windows controller for AzurLaneAutoScript (ALAS). The Rust and Iced desktop app shows instances, scheduler status and current tasks. It uses a Simplified Chinese interface and follows the system theme.

[简体中文](README.zh-cn.md) · [Local gateway API (中文)](docs/api.md) · [GPL-3.0](LICENSE)

<img src="docs/images/panel.png" width="358" alt="Example instances and scheduler controls"> <img src="docs/images/compact.png" width="268" alt="Compact always-on-top mode">

## Quick start

1. Start ALAS as usual. Check that its native WebUI opens in a browser on the desktop machine.
2. Extract `Alas-Gyre-Windows-x64.zip` and run `Alas-Gyre.exe`. The desktop executable includes the gateway and runs on its own.
3. Enter the WebUI root URL and optional ALAS password, then select **保存** (Save). The default is `http://127.0.0.1:22267`. Use an HTTP or HTTPS origin without credentials, a subpath or query parameters.
4. Use the button on each row to start or stop the scheduler. Right-click a row and choose **重启** to restart. Double-click a row or select **打开 WebUI** to open ALAS for logs, screenshots and configuration.

For a remote ALAS host, use a trusted WebUI address reachable from your desktop with WebSocket support. A remote server listening only on `127.0.0.1` cannot be reached by entering its LAN IP. Prefer HTTPS for remote connections.

<img src="docs/images/settings.png" width="358" alt="WebUI address, password, startup, tray and window settings"> <img src="docs/images/gateway.png" width="358" alt="Standalone gateway listener, tokens and API endpoints">

## Window controls

- **悬浮窗** opens an always-on-top compact view. Select **主界面** to return. Settings include Windows login startup and the main window's always-on-top option.
- Closing the window hides it in the system tray by default. Left-click the tray icon to restore it or right-click for mode switching and exit.
- Controls are disabled while disconnected. The app reconnects automatically. If the outcome of an operation is unclear, check the next status update or the WebUI before trying again.

## Gateway selection

The desktop checks for gateways on startup and after saving connection changes. It waits four seconds between checks. Both window modes show the active gateway.

| Priority | Gateway | Setup |
| --- | --- | --- |
| 1 | Configured | Enter an HTTP, HTTPS, WS or WSS origin and gateway token in Settings. The optional paths `/ws` and `/rpc` are accepted. |
| 2 | Local standalone | Extract `Alas-Gyre-Gateway-Windows-x64.zip` and run `gyre-gateway.exe`. Leave both gateway fields blank when sharing local settings. |
| 3 | Embedded | Starts in the desktop process when neither standalone gateway is available. Settings shows the assigned loopback port. |

Starting a standalone gateway later also works. The desktop waits for pending actions, clears old rows and subscribes to the selected gateway. It falls back on gateway failure and switches back on recovery. An accessible gateway stays selected when ALAS itself is offline. Check the displayed source before controlling an instance, especially when gateways use different ALAS hosts.

## Managing the standalone gateway

Run `gyre-gateway.exe` for a stable address or scripts that outlive the desktop. Stop it with Ctrl+C. Open **设置 → 本机独立网关** to edit the listener, copy the WS and HTTP endpoints, and reveal, copy or reset either token. Save to apply changes. The standalone process reloads the listener automatically.

- The default is `127.0.0.1:27667`. Loopback and RFC 1918 addresses need no extra confirmation. Other addresses, including `0.0.0.0` and `100.64.0.0/10`, require confirmation. The embedded gateway stays on loopback. All connections use IPv4.
- Every connection requires a token. Use the read-only token to query or subscribe. Starting, stopping and restarting require the read/write token. Resetting a token revokes it for all clients sharing it when you save. Upgrades retain the old token as the read/write token.
- To use another machine's gateway, enter its address and token under **常规**. Discovery only checks the configured and local endpoints. HTTP and WS carry the token in plaintext. Use trusted networks and prefer HTTPS or WSS for remote access. The WebUI button opens the URL saved on the desktop.

The desktop prefers WebSocket and falls back to HTTP for queries and controls. **After upgrading, `instances.list` returns one snapshot.** Call `instances.subscribe` on WebSocket to start receiving updates, and `instances.unsubscribe` to stop them. The gateway still requires native WebSocket access to ALAS.

Both programs use `%APPDATA%\Alas-Gyre\settings.json` or the file specified by `GYRE_CONFIG`. **The file contains gateway tokens and the optional WebUI password in plain text. Keep it private.**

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
