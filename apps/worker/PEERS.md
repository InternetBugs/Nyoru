# Worker 手动配对与受限 RPC

仅限非演示模式的本机 owner。沿用 Worker 的 JSON 请求信封和去重机制。除 `peer_info` 外，每个外层请求都带新的 `request_id`。每端只维护一组临时配对，固定一个测试主机 ID。重启后重新配对。

| 操作 | 参数 | 成功时的 data |
|---|---|---|
| `peer_init` | `workspace`，双方一致的 ID | 本端状态，含 `invite` 公开证书包 |
| `peer_info` | 无 | 本端状态，含 `paired`、`invite`、`host_id`、`credential`、`sync_addr`、`rpc_addr`、`last_sync` |
| `peer_pair` | 对方的 `invite` 对象、`host_id`、`credential` 布尔值，默认 false | 本端状态 |
| `peer_listen` | `kind` 为 `sync` 或 `rpc`，`bind` 为具体 IP 和端口。RPC 另需本机 `agent_token` | `kind` 和实际 `addr` |
| `peer_send` | `addr`、`host_id`、正整数 `version`、`credential` 布尔值，默认 false | `host_id`、`version`、`credential` |
| `peer_rpc` | `addr`、`request` 对象 | 完整远端响应，检查 `data.ok` 和 `data.data` |
| `peer_revoke` | 无 | `revoked: true`，停止本端两个通道 |
| `peer_exclusive` | 已配对的 `host_id` 和对端 RPC 的 `addr` | 对端确认后返回 `holder: "local"` |

独占申请只在当前配对中有效。`peer_info` 的 `exclusive_pending` 表示正在等待确认，此时没有取得独占。双方同时等待时，已验证的设备 ID 字典序较小者优先，另一方收到 `EXCLUSIVE_HELD`。已确认的持有者优先于后来的申请。撤销配对会清除本端状态。这里裁决的是申请，普通 SSH 操作仍沿用原有授权和会话控制规则。

## 操作顺序

1. W、L 各自 `peer_init`。通过已认证的独立渠道交换并核对 `data.invite` 全部内容。双方分别调用 `peer_pair`，指定 W 上已经存在的测试主机 ID。只有双方都明确允许并且发送时再次勾选才传已解锁凭据。
2. L 调用 `peer_listen`，传 `{"kind":"sync","bind":"127.0.0.1:0"}`。W 在 `peer_send` 中使用返回的 `addr`。L 通过 `peer_info` 和 `hosts` 确认导入。现有主机或凭据冲突时拒绝覆盖。主机资料进入本地目录，凭据仅在内存中。
3. L 本机用 `grant` 创建只授权该主机的 `observe` 或 `operate` Agent。L 调用 `peer_listen`，传 `kind:"rpc"`、`bind` 和此 Agent 的 `agent_token`。令牌仅交给 L，不能使用 owner 或 `web_login` 令牌。
4. W 调用 `peer_rpc`，传 RPC 端口的 `addr` 和 `request:{"op":"whoami"}`。打开会话使用 `request:{"op":"open","host_id":"H","request_id":"open-1"}`。写操作的内层请求也要有独立的业务请求 ID。出现 `RESULT_UNKNOWN` 后查原操作状态，禁止自动重发。
5. 双方分别 `peer_revoke`。跨机部署只绑定明确的私网或 VPN 接口，防火墙仅放行对端。本机测试用回环和动态端口。
