# nyorud 本地管理服务

`nyorud` 把 CLI、桌面、MCP 和可选 HTTP 请求转交给独立运行的 `nyoru-worker`。Worker 持有 SSH 会话并逐次检查权限、租约、代次和请求编号。Daemon 不启动或重启 Worker，也不自动重发请求。

## 构建和启动

在工作区根目录构建。需要网页时先构建 Vite 产物，再构建 Daemon。

```powershell
pnpm --filter @nyoru/web build
rustup run stable cargo build -p nyorud
rustup run stable cargo test -p nyorud
```

下面假设二进制已在 PATH 中。在两个终端依次启动两个进程，指定同一个独立的测试目录。

```powershell
nyoru-worker --data-dir C:\NyoruLab --demo
```

```powershell
nyorud --data-dir C:\NyoruLab --demo --web 127.0.0.1:0 --web-ready C:\NyoruLab\web.ready
```

- 目录依次取 `--data-dir`、`NYORU_HOME`、协议库的 `default_home()`。Worker 负责创建本地凭据。启动时 Daemon 用本机身份调用一次 `whoami`，检查 `data.demo` 是否与 `--demo` 一致。该标志不会切换目录或更改 Worker 模式。
- 默认只监听本地 IPC。启动时可以用 `--web` 开启 HTTP，运行中也可以由本机负责人开启。地址必须为数字回环地址。端口 `0` 由操作系统分配。使用浏览器时请打开返回的完整 URL，包括端口。
- `--web-ready` 只创建新文件，内容仅为实际 URL。父目录应已存在。每次启动选择新文件名或由启动者读取后清理旧文件。不提供该选项时，HTTP 服务向 stderr 输出 URL。两种方式都不写入令牌。
- `build.rs` 在编译时嵌入 `apps/web/dist` 中的首页、脚本、样式、字体和图片。忽略链接、隐藏文件、源代码映射和非网页文件。缺少首页时在 `OUT_DIR` 生成提示页，API 仍可用。前端更新后重新构建 `nyorud` 即可，包括 `--release` 构建。运行时只查嵌入的资源表。

## 身份与浏览器访问

本机 IPC 接受协议默认的空 `worker_token` 和 `web=false`，拒绝客户端覆盖。Daemon 自行构造转发信封并填写 Worker 凭据。浏览器和 HTTP Agent 均使用 `Authorization: Bearer <token>`，转发标记固定为 `web=true`。HTTP 拒绝本机 owner、Worker 凭据、`grant` 和 `web_login`。

### 运行中开关 HTTP 和关闭后台

只有携带 owner 凭据的本机 IPC 客户端可以调用这四个操作。HTTP 和 MCP 都不会转发它们。

| 操作 | 成功时的 `data` | 行为 |
|---|---|---|
| `web_start` | `{"url":"http://127.0.0.1:…"}` | 有监听器时返回现有 URL，包括用 `--web` 启动的监听器。否则在 `127.0.0.1:0` 绑定新监听器。 |
| `web_status` | `{"url": "…"}` 或 `{"url":null}` | 查询当前监听器。 |
| `web_stop` | `null`，带 `viewer` 时为 `{"url":null}` | 关闭监听器和已有 HTTP 连接。再次调用仍成功。桌面视图可统一读取 `data.url`。 |
| `shutdown` | `{"stopping":true}` | 携带唯一的 `request_id`。由 Worker 判断能否退出，Daemon 回传确认后退出。收到 `WORKSPACE_BUSY` 时服务保持运行。 |

三个 `web_*` 操作只在 Daemon 执行。关闭 HTTP 后，本机 IPC 和 Worker 会话继续运行。已提交给 Worker 的操作仍可能完成。浏览器令牌按原有到期和撤销规则处理。`--web-ready` 是启动时的记录，运行中请用 `web_status` 确认当前 URL。

```powershell
nyoru --data-dir C:\NyoruLab rpc '{"op":"web_start"}'
nyoru --data-dir C:\NyoruLab rpc '{"op":"web_status"}'
nyoru --data-dir C:\NyoruLab rpc '{"op":"web_stop"}'
$stop = @{op='shutdown'; request_id=[guid]::NewGuid().ToString()}
$stop | ConvertTo-Json -Compress | nyoru --data-dir C:\NyoruLab rpc --stdin
```

### 浏览器登录

本机负责人可以通过 CLI 申请短期浏览器身份。下面的 PowerShell 示例只把响应保存在内存中。使用没有设置 `NYORU_TOKEN` 的独立测试终端。

```powershell
$body = @{op='web_login'; request_id=[guid]::NewGuid().ToString(); ttl_seconds=600}
$login = $body | ConvertTo-Json -Compress | nyoru --data-dir C:\NyoruLab rpc --stdin | ConvertFrom-Json
if (-not $login.ok) { throw 'Browser login failed' }
$url = Get-Content -Raw -LiteralPath 'C:\NyoruLab\web.ready'
$headers = @{ Authorization = "Bearer $($login.data.token)" }
Invoke-RestMethod -Uri "$url/v1/whoami?viewer=lab-tab" -Headers $headers -NoProxy
```

浏览器每个视图使用稳定的 `viewer`。将短期令牌仅交给预期的视图，避免把令牌放入 URL、日志或共享配置。Agent 使用独立授权的实例令牌。浏览器接口没有 Cookie 登录、WebSocket、远程脚本和遥测。

| 路由 | 用法 |
|---|---|
| `POST /v1/rpc` | `Content-Type: application/json`，请求对象包含 `op`，浏览器附 `viewer`。上限 4 MiB。 |
| `GET /v1/whoami` | 核对当前身份。浏览器 GET 请求附 `?viewer=lab-tab`。 |
| `GET /v1/tasks` | 列出该身份可见的任务。 |
| `GET /v1/tasks/{id}` | 按会话 ID 从可见任务里选取一条。 |
| `POST /v1/tasks/{id}/claim` | 请求体含 `epoch`、`request_id`，浏览器附 `viewer`。领取后按顺序调用 `observe` 和 `accept`。 |

通过同源 `fetch` 轮询只读接口。下面的函数由页面传入短期身份和当前会话 ID。等上次请求结束再读取下一次，避免重叠。序号使用上次成功观察的 `data.seq`。

```js
async function observe(token, viewer, session_id, after, signal) {
  const response = await fetch('/v1/rpc', {
    method: 'POST', signal, credentials: 'omit', cache: 'no-store',
    headers: { Authorization: 'Bearer ' + token, 'Content-Type': 'application/json' },
    body: JSON.stringify({ op: 'observe', viewer, session_id, after })
  })
  const reply = await response.json()
  if (!response.ok || !reply.ok) throw new Error(reply.code)
  return reply.data
}
```

所有客户端都应检查 `ok`。成功读取 `data`，失败读取 `code` 和 `message`。部分业务拒绝仍使用 HTTP 200。每次变更分配唯一 `request_id`，重复投递须保留原编号和参数。收到 `RESULT_UNKNOWN` 或连接中断后停止写入，先核实原操作和当前画面。

## 来源限制

每个请求的 `Host` 必须匹配本次监听地址和端口。带有 `Origin` 时必须与之同源。无 `Origin` 的脚本请求仍需正确的 Host 和 Bearer。没有开放 CORS，不从 `Forwarded` 或 `X-Forwarded-*` 推断来源。

如由受控的同机反向代理终止 TLS，可显式添加 `--trusted-origin https://nyoru.example.invalid`。代理应保留外部 Host 和 Origin，两者需与指定的 HTTPS 来源匹配。Daemon 仍只绑定回环地址。Vite 开发代理应在本机校验开发来源，将 `/v1/` 同源请求的 Host 和 Origin 一同改写为实际回环来源。不要关闭来源检查。

本包测试使用隔离目录、模拟 Worker 和本地 IPC。跨设备、真实 SSH 会话和真实浏览器联调的判据见[验收单](../../docs/acceptance.md)。
