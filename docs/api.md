# Alas-Gyre 网关 API

需要固定入口时运行 `gyre-gateway.exe`，按 Ctrl+C 退出。打开同机客户端的「设置 → 本机独立网关」，修改监听地址和端口，查看、复制或重置两类令牌，复制 WS 和 HTTP 入口。保存后生效，取消会丢弃本次改动。客户端管理本机配置，独立进程仍需单独启动。

首次启动会创建 `%APPDATA%\Alas-Gyre\settings.json`。环境变量 `GYRE_CONFIG` 可指定其他文件。两个程序需使用同一份配置。配置包含明文凭据，请勿分享。

| 配置项 | 用途 |
| --- | --- |
| `webui_url`、`password` | 此网关连接的 ALAS WebUI 根地址和原生密码，默认 `http://127.0.0.1:22267`，密码可留空 |
| `gateway_bind`、`gateway_port` | 独立网关本机 IPv4 地址及端口，默认 `127.0.0.1:27667` |
| `confirmed_bind` | 由客户端记录二次确认的地址和端口。更换地址或端口后需按新范围重新确认 |
| `readonly_token` | 只读令牌，用于健康检查、查询和订阅，适合监控程序 |
| `token` | 读写令牌，还能启动、停止和重启实例。同机桌面默认使用此令牌 |
| `gateway_url`、`gateway_token` | 客户端优先检测的独立网关及其令牌。留空时直接检测本机，同一回环地址可使用本机令牌 |

升级时保留原 `token`，自动生成独立的只读令牌。每种权限共用一个令牌。重置保存后，使用该旧令牌的请求失效，对应的订阅断开，另一类令牌保持有效。独立网关约每秒检查一次地址和端口变化，重新监听时客户端需重连。

## 监听范围

| 本机地址 | 保存规则 |
| --- | --- |
| `127.0.0.0/8` | 仅本机，直接保存 |
| `10.0.0.0/8`、`172.16.0.0/12`、`192.168.0.0/16` | 绑定本机对应网卡，直接保存 |
| `0.0.0.0` | 所有 IPv4 网卡，需二次确认。复制的是本机入口，其他设备应填写网关主机的实际 IPv4 地址 |
| 其他 IPv4，含 `100.64.0.0/10` 共享地址 | 需要二次确认 |
| IPv6、主机名 | 不允许作为监听地址 |

网关、桌面连接和 ALAS WebUI 均仅使用 IPv4。HTTP 和 WS 明文传输令牌，仅应在可信网络中使用。跨网络访问建议通过可信的 HTTPS/WSS 反向代理或加密隧道，限制可访问的来源。程序不会自动打开防火墙。

连接其他主机时，在「设置 → 常规」中填写可达的自定义网关地址和该网关签发的令牌，例如 `wss://gateway.example.com/ws`。桌面会验证 `system.health`，只有通过鉴权且返回有效状态的独立网关才会被选用。`online: false` 表示网关可达而 ALAS 离线。

桌面检测不到独立网关时使用进程内服务，监听临时回环端口。该端口显示在设置页，切换到独立网关或退出桌面后即释放。以下示例使用独立网关的默认端口。

| 传输 | 默认入口 | 用法 |
| --- | --- | --- |
| WebSocket | `ws://127.0.0.1:27667/ws` | 在握手中携带授权头，每个文本帧发送一个请求 |
| HTTP | `http://127.0.0.1:27667/rpc` | 每次 POST 携带授权头和 JSON 请求体 |

所有地址（包括回环）均要求唯一的 `Authorization: Bearer <令牌>` 请求头。监控程序请选择只读令牌。不要发送 ALAS 密码。授权失败返回 HTTP 401，WS 不会升级。每个请求最多 16 KiB。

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
| `instances.list` | 无 | 一次性返回全部实例及上游连接错误，不改变订阅状态 |
| `instances.status` | `{"name":"demo"}` | 缓存中的单个实例 |
| `instances.subscribe` | 无 | 仅 WS，订阅并返回当前完整快照 |
| `instances.unsubscribe` | 无 | 仅 WS，停止当前连接的推送，返回 `{"subscribed":false}` |
| `instances.start` | `{"name":"demo"}` | 需读写令牌，返回确认启动后的实例 |
| `instances.stop` | `{"name":"demo"}` | 需读写令牌，返回确认停止后的实例 |
| `instances.restart` | `{"name":"demo"}` | 需读写令牌，先停后启，返回确认启动后的实例 |

实例始终包含 `name`、`status` 和 `task`。状态有 `idle`（空闲）、`running`（运行中）、`error`（异常）、`updating`（更新中）和 `unknown`（未知）。`task` 为当前任务标识，未读到任务时为 `null`。实例名使用列表中的原始名称。

## 从旧版迁移订阅

**WS 默认不推送。** 旧客户端若靠 `instances.list` 开启推送，请将首次请求改为 `instances.subscribe`。重连后需重新订阅。需要单次查询的客户端继续使用 `instances.list` 或 `instances.status`。

```json
{"jsonrpc":"2.0","id":2,"method":"instances.subscribe"}
```

响应的 `result` 与列表结构相同。随后该连接会收到 `instances.changed` 通知，`params` 也是完整快照。只读连接的列表、订阅响应和推送快照均带 `read_only: true`。每轮扫描都可能推送，客户端应按完整快照替换。按 `id` 区分请求响应，通知没有 `id`。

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
| `-32003` | 只读令牌不能执行控制操作 |
| `-32004` | 列表中没有该实例 |

## PowerShell 只读示例

请先启动本机独立网关。本例从当前用户的配置文件读取凭据，输出实例列表。不要将配置或授权头写入日志。

```powershell
$path = if ($env:GYRE_CONFIG) { $env:GYRE_CONFIG } else { Join-Path $env:APPDATA 'Alas-Gyre\settings.json' }
$cfg = Get-Content -LiteralPath $path -Raw -Encoding UTF8 | ConvertFrom-Json
$address = if ($cfg.gateway_bind -eq '0.0.0.0') { '127.0.0.1' } else { $cfg.gateway_bind }
$headers = @{ Authorization = "Bearer $($cfg.readonly_token)" }
$body = '{"jsonrpc":"2.0","id":1,"method":"instances.list"}'
Invoke-RestMethod -Method Post -Uri "http://${address}:$($cfg.gateway_port)/rpc" -Headers $headers -ContentType 'application/json' -Body $body
```
