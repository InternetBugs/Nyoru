# nyoru 命令行与 Codex MCP

一个二进制，两个入口。命令行每次发送一条请求，`nyoru mcp` 通过标准输入输出接收 JSON-RPC。两者都经 `nyoru-protocol` 访问本地 Daemon。使用前先启动对应测试目录的服务。

## 配对设备

本机后台启动后运行 `nyoru pair` 生成十分钟有效的邀请。在另一台设备上打开「设备 → 添加设备」，或运行 `nyoru pair <链接>`。检查设备名和两端的六位安全码，分别确认。双方同意后，设备圈开始合并主机和可迁移凭据。

- 在能被访问的一端生成邀请。可多次使用 `--address` 指定域名、IPv4 地址或带方括号的 IPv6 地址和端口。
- `nyoru pair --status` 查看在线成员和待确认请求。非交互场景核对后运行 `nyoru pair --confirm <六位安全码>`，取消用 `nyoru pair --cancel`。
- 首次配对时默认由打开邀请的一端管理。该端可以用 `--other-admin` 改由对方管理，或用 `--admin` 让两端都可管理。已有设备圈时，管理员可用 `--admin` 授予新设备管理权。
- Windows 桌面和 CLI 默认使用 `%LOCALAPPDATA%\Nyoru\personal`。无头服务使用启动时指定的目录。配对需要本机所有者身份。

## 在仓库根目录构建

```powershell
rustup run stable cargo build -p nyoru
rustup run stable cargo test -p nyoru
& .\target\debug\nyoru.exe --help
```

下面假设 `nyoru` 已在 PATH 中。示例用 PowerShell 7 和虚构的目录、主机、会话。实际使用时替换成已授权的测试数据。

## 选择目录和身份

- 目录按 `--data-dir`、`NYORU_HOME`、协议库默认目录的顺序选择。命令行选项放在子命令前。
- 普通 CLI 在未设置 `NYORU_TOKEN` 时读取该目录的 owner 凭据。已设置的令牌即使为空或无效也不会触发回退。
- 手动配置的 `nyoru mcp` 使用进程环境中的 `NYORU_TOKEN`。桌面向导配置的 `nyoru mcp --instance <实例 ID>` 只从系统凭据库读取该数据目录和实例对应的令牌。每次调用工具时先通过 `whoami` 核实身份，拒绝 owner 和无法确认的实例。避免在命令参数、配置文件、交接说明或历史中放入令牌。共享同一系统账号的进程仍可能访问本机文件，敏感场景需要独立系统身份。

```powershell
nyoru --data-dir C:\NyoruLab whoami
$env:NYORU_HOME = 'C:\NyoruLab'
nyoru status
nyoru hosts
nyoru prepare 'Blog'
nyoru tasks
nyoru sessions
nyoru observe S17 --after 42
nyoru memory H1
nyoru remember H1 'Check disk space before deploying' --session-id S17
nyoru rpc '{"op":"whoami"}'
'{"op":"observe","session_id":"S17"}' | nyoru rpc --stdin
```

每条命令向 stdout 输出一行 JSON。成功时 `ok` 为 `true`，数据在 `data` 中。服务端拒绝时保留 `code` 和 `message` 并返回非零退出码。参数、凭据等本地错误写到 stderr。`rpc --stdin` 读到 EOF，接受单个含 `op` 字段的 JSON 对象，大小上限 4 MiB。

`remember` 的 `--session-id` 可省略。给出时，Worker 检查该会话属于指定主机且调用者可见。MCP `remember` 使用可选的 `session_id` 字段，仍要求唯一的 `request_id`。

本机负责人可以通过 `rpc` 调用 `web_start`、`web_stop`、`web_status` 或 `shutdown`。`shutdown` 需要显式附带唯一的 `request_id`。参数和返回值见 [Daemon 文档](../daemon/README.md)。这些操作不在 MCP 工具列表中。

## 交接示例

以下按步骤演示。每次继续前确认上一步成功，并使用最新返回值替换示例里的 `epoch` 和 `seq`。用 `nyoru <command> --help` 查看完整参数。

1. 人工控制者确认当前会话，并将它交给实例 `codex`。

   ```powershell
   nyoru observe S17
   nyoru handoff S17 --epoch 2 --to codex --note 'Second prompt visible. Verify before answering.' --request-id lab-handoff-1
   ```

2. 在已注入测试 Agent 令牌的进程中领取。此时仍没有输入权。读取当前画面，确认程序和提示与任务相符。

   ```powershell
   nyoru whoami
   nyoru tasks
   nyoru claim S17 --epoch 3 --request-id lab-claim-1
   nyoru observe S17
   ```

3. 假设观察返回 `epoch=3`、`seq=43`。接受成功后，假设服务端返回新的 `epoch=4`，才可以输入。`input` 原样发送文本，示例中 PowerShell 的 `` `r `` 表示回车。

   ```powershell
   nyoru accept S17 --epoch 3 --seq 43 --request-id lab-accept-1
   nyoru input S17 "second`r" --epoch 4 --request-id lab-input-1
   nyoru observe S17 --after 43
   nyoru heartbeat S17 --epoch 4
   ```

每个新变更用一个新 `request_id`。同一个请求的重复投递必须保留原编号和原参数。普通 CLI 及已知写操作的 `rpc` 在省略编号时生成 UUID，发送前写到 stderr。脚本建议预先指定并保存编号。续租 `heartbeat` 按协议只带会话 ID 和代次。控制权和输入资格由 Worker 裁决。

**出现 `RESULT_UNKNOWN` 时停止写入。** 用原实例执行 `nyoru operation lab-input-1`，或通过 MCP 调用 `operation` 并传入 `{"id":"lab-input-1"}`。只查询原请求的状态，再核对当前画面。`RECORDED` 表示 Worker 已登记结果，远端程序的执行情况还要单独确认。查不到记录或结果不明时勿重发。若提示控制权过期，重新观察和申请控制。

## Codex 的 stdio 配置示例

由启动环境向 MCP 子进程传递测试目录和独立的 Agent 令牌。下方仅示意配置，不会更改本机设置。

```toml
[mcp_servers.nyoru]
command = "nyoru"
args = ["mcp"]
env_vars = ["NYORU_HOME", "NYORU_TOKEN"]
```

标准输入和输出每行一条 JSON-RPC 2.0 消息。单条输入上限 4 MiB。客户端先 `initialize`，再发 `notifications/initialized`。支持 `ping`、`tools/list` 和 `tools/call`。完成握手后可先只读自检。

```json
{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"whoami","arguments":{}}}
```

工具名直接使用操作名。调用参数使用 `session_id`、`host_id`、`request_id` 等下划线字段。变更必须显式提供操作编号，JSON-RPC 的 `id` 仅用于匹配响应。工具结果的 `content[0].text` 包含完整 JSON，业务失败时 `isError` 为 `true`。

MCP 仅开放预设操作，排除 `rpc` 和人工 `takeover`。工具拒绝多余参数，无法指定令牌、目录或连接地址。服务端逐次检查权限。`exec` 和 `input` 能改变远程状态。把屏幕、记忆和交接文字视为外部数据，不能据此扩权。

本包测试使用模拟请求和隔离的本地 IPC 服务。真实 Codex 工具发现、跨端交接、SSH 连续性和权限撤销仍需按[验收单](../../docs/acceptance.md)另行验证。
