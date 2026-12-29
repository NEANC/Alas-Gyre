# 本地网关 API

需要固定入口时运行 `gyre-gateway.exe`，按 Ctrl+C 退出。首次启动会创建 `%APPDATA%\Alas-Gyre\settings.json`。使用环境变量 `GYRE_CONFIG` 可指定其他文件。独立网关和内置网关都只监听 IPv4 回环地址。

| 配置项 | 用途 |
| --- | --- |
| `webui_url`、`password` | 此网关连接的 ALAS WebUI 根地址和原生密码，默认 `http://127.0.0.1:22267`，密码可留空 |
| `gateway_port` | 独立网关监听端口，也是桌面自动检测的本机端口，默认 `27667` |
| `token` | 本机网关的 Bearer 令牌，首次启动自动生成 |
| `gateway_url`、`gateway_token` | 客户端优先检测的独立网关及其令牌。留空时直接检测本机，同一回环地址可使用本机令牌 |

修改独立监听端口或本机令牌前请退出两个程序。远端网关地址支持 `https://gateway.example.com` 或 `wss://gateway.example.com/ws` 等格式，需要可达且受信任的入口，单独填写该网关的 `token`。不要公开配置文件。桌面会验证 `system.health`，只有通过鉴权且返回有效状态的独立网关才会被选用。`online: false` 表示网关可达而 ALAS 离线。

桌面检测不到独立网关时使用进程内服务，监听临时回环端口。该端口显示在设置页，切换到独立网关或退出桌面后即释放。以下示例使用独立网关的默认端口。

| 传输 | 默认入口 | 用法 |
| --- | --- | --- |
| WebSocket | `ws://127.0.0.1:27667/ws` | 在握手中携带授权头，每个文本帧发送一个请求 |
| HTTP | `http://127.0.0.1:27667/rpc` | 每次 POST 携带授权头和 JSON 请求体 |

授权头为 `Authorization: Bearer <token>`，使用本机 `settings.json` 中的 `token`。不要发送 ALAS 密码。授权失败返回 HTTP 401，WS 不会升级。每个请求最多 16 KiB。

## 请求与结果

网关支持单条、有 ID 的 JSON-RPC 2.0 请求。`id` 为整数或字符串。`params` 使用对象，无参数时可省略。两种传输接受相同的 JSON。

```json
{"jsonrpc":"2.0","id":1,"method":"instances.list","params":{}}
```

```json
{"jsonrpc":"2.0","id":1,"result":{"instances":[{"name":"demo","status":"idle","task":null}],"error":null}}
```

| 方法 | 参数 | result |
| --- | --- | --- |
| `system.health` | 无 | `{"online":true,"error":null}`，反映上游最近一次读取 |
| `instances.list` | 无 | 全部实例及上游连接错误 |
| `instances.status` | `{"name":"demo"}` | 缓存中的单个实例 |
| `instances.start` | `{"name":"demo"}` | 确认启动后的实例 |
| `instances.stop` | `{"name":"demo"}` | 确认停止后的实例 |
| `instances.restart` | `{"name":"demo"}` | 先停后启，返回确认启动后的实例 |

实例始终包含 `name`、`status` 和 `task`。状态有 `idle`（空闲）、`running`（运行中）、`error`（异常）、`updating`（更新中）和 `unknown`（未知）。`task` 为当前任务标识，未读到任务时为 `null`。实例名使用列表中的原始名称。

在 WS 上成功调用 `instances.list` 后，该连接会收到 `instances.changed` 通知。`params` 与列表的 `result` 结构相同。每轮扫描都可能推送，客户端应按完整快照替换。按 `id` 区分请求响应，通知没有 `id`。

```json
{"jsonrpc":"2.0","method":"instances.changed","params":{"instances":[{"name":"demo","status":"running","task":"Daily"}],"error":null}}
```

网关在每轮扫描完成后等待 4 秒再刷新，连接参数变更后重新读取。上游不可用时，列表的 `result.error` 携带原因。单个实例读取失败时状态为 `unknown`。控制前会再次检查目标和当前会话的按钮状态。

## 断线与错误处理

- 桌面端优先通过 WS 获取状态。握手不可用或订阅断开时，以 HTTP 读列表，约 3 秒后再次尝试 WS。HTTP 没有推送。
- 握手失败且请求尚未写入时可以通过 HTTP 发送控制请求。鉴权失败、业务错误或控制结果不明时不要自动重试。请求 ID 只用于关联响应，不能去重。
- ALAS 仍需原生 PyWebIO WebSocket。HTTP 回退无法绕过上游离线、登录失败或协议不兼容。

请求错误以顶层 `error` 返回。例如找不到实例时，响应如下。

```json
{"jsonrpc":"2.0","id":2,"error":{"code":-32004,"message":"未找到实例"}}
```

| code | 含义 |
| --- | --- |
| `-32700` / `-32600` | 无效 JSON / 无效请求 |
| `-32601` / `-32602` | 未知方法 / 参数错误 |
| `-32001` | 上游尚未就绪或离线 |
| `-32002` | 操作失败、正在执行其他操作或结果未确认 |
| `-32004` | 列表中没有该实例 |

## PowerShell 只读示例

请先启动本机独立网关。本例从当前用户的配置文件读取凭据，输出实例列表。不要将配置或授权头写入日志。

```powershell
$path = if ($env:GYRE_CONFIG) { $env:GYRE_CONFIG } else { Join-Path $env:APPDATA 'Alas-Gyre\settings.json' }
$cfg = Get-Content -LiteralPath $path -Raw -Encoding UTF8 | ConvertFrom-Json
$headers = @{ Authorization = "Bearer $($cfg.token)" }
$body = '{"jsonrpc":"2.0","id":1,"method":"instances.list"}'
Invoke-RestMethod -Method Post -Uri "http://127.0.0.1:$($cfg.gateway_port)/rpc" -Headers $headers -ContentType 'application/json' -Body $body
```
