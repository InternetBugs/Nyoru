# 历史双端实验与受限 RPC

以下步骤适用于单独启用 `mesh-fixture` 的实验构建。日常版本请使用[个人设备圈](../../docs/network.md)或[命令行配对](../cli/README.md)。

仅限本机 owner。沿用 Worker 的 JSON 请求信封和去重机制。除 `peer_info` 外，每个外层请求都带新的 `request_id`。每端只维护一组配对，固定一个测试主机 ID。Worker 重启后恢复配对身份和对端锚点，监听地址与独占状态重置。

| 操作 | 参数 | 成功时的 data |
|---|---|---|
| `peer_init` | `workspace`，双方一致的 ID | 本端状态，含 `invite` 公开证书包 |
| `peer_info` | 无 | 本端状态，含 `paired`、`invite`、`host_id`、`credential`、`sync_addr`、`rpc_addr`、`last_sync` |
| `peer_pair` | 对方的 `invite` 对象、`host_id`、`credential` 布尔值，默认 false | 本端状态 |
| `peer_listen` | 直连使用 `kind` 为 `sync` 或 `rpc`、`bind` 为具体 IP 和端口。中继使用 `relay_addr`、`relay_route`、`relay_token`。RPC 另需本机 `agent_token` | `kind`、`transport` 和实际 `addr` |
| `peer_send` | 直连使用 `addr`。中继使用 `relay_addr`、`relay_route`、`relay_token`。两者都要有 `host_id`、正整数 `version` 和可选 `credential` | `host_id`、`version`、`credential` |
| `peer_rpc` | 直连使用 `addr`，中继使用同一组 relay 字段，另需 `request` 对象 | 完整远端响应，检查 `data.ok` 和 `data.data` |
| `peer_revoke` | 无 | `revoked: true`，停止本端两个通道 |
| `peer_exclusive` | 已配对的 `host_id`，直连传对端 RPC 的 `addr`，中继传同一组 relay 字段 | 对端确认后返回 `holder: "local"` |

独占申请只在当前配对中有效。`peer_info` 的 `exclusive_pending` 表示正在等待确认，此时没有取得独占。双方同时等待时，已验证的设备 ID 字典序较小者优先，另一方收到 `EXCLUSIVE_HELD`。已确认的持有者优先于后来的申请。撤销配对会清除本端状态。这里裁决的是申请，普通 SSH 操作仍沿用原有授权和会话控制规则。

## 操作顺序

1. W、L 各自 `peer_init`。通过已认证的独立渠道交换并核对 `data.invite` 全部内容。双方分别调用 `peer_pair`，指定 W 上已经存在的测试主机 ID。只有双方都明确允许并且发送时再次勾选才传已解锁凭据。
2. L 调用 `peer_listen`，传 `{"kind":"sync","bind":"127.0.0.1:0"}`。W 在 `peer_send` 中使用返回的 `addr`。L 通过 `peer_info` 和 `hosts` 确认导入。现有主机或凭据冲突时拒绝覆盖。主机资料进入本地目录，凭据仅在内存中。
3. L 本机用 `grant` 创建只授权该主机的 `observe` 或 `operate` Agent。L 调用 `peer_listen`，传 `kind:"rpc"`、`bind` 和此 Agent 的 `agent_token`。令牌仅交给 L，不能使用 owner 或 `web_login` 令牌。
4. W 调用 `peer_rpc`，传 RPC 端口的 `addr` 和 `request:{"op":"whoami"}`。打开会话使用 `request:{"op":"open","host_id":"H","request_id":"open-1"}`。写操作的内层请求也要有独立的业务请求 ID。出现 `RESULT_UNKNOWN` 后查原操作状态，禁止自动重发。
5. 双方分别 `peer_revoke`。跨机部署只绑定明确的私网或 VPN 接口，防火墙仅放行对端。本机测试用回环和动态端口。

## Worker 重启恢复

配对成功后，Worker 在本机 SQLite 保存工作区、主机范围、对端设备 ID、对端 sync/RPC 锚点和凭据许可。两组本机 mesh 证书与私钥保存在 NYORU_HOME 下的受保护文件中，不进入主机同步、Relay 或 Agent API。

重启时会复用原本机证书和私钥，并重新安装对端锚点。`peer_info` 会继续显示已配对，`sync_addr` 和 `rpc_addr` 会为空，必须由用户再次调用 `peer_listen`。已同步的明文凭据仍保持锁定，用户需要显式解锁。`peer_revoke` 会删除配对记录、本机 mesh 身份文件和曾由对端导入的内存凭据。

RPC 的发送和接收序号也会在本机 SQLite 中持久化。发送序号在请求进入网络前落盘，接收序号在请求交给应用层前落盘。这样一侧 Worker 单独重启后仍能继续连接运行中的对端，不会把旧序号重新发送成 `PEER_REPLAY`。如果网络交付已经开始但结果无法确认，仍返回 `RESULT_UNKNOWN`，不会自动重发。

## 显式中继路径

`nyoru-mesh` 提供 `RelayServer` 和 `RelayTicket`。RelayServer 只读取路由名和共享票据，配对两条 TCP 字节流并透传。设备之间仍使用原有双向 TLS，主机资料、凭据和 Agent RPC 明文不会在中继端出现。当前 Worker API 允许在 `peer_listen`、`peer_send`、`peer_rpc` 和 `peer_exclusive` 传同一组 relay 字段。

直连失败后由调用方明确改用中继。库不会在结果未知时自动从直连切换到中继，也不会自动重发写操作。仓库内只验证了本机回环 RelayServer 的加密字节转发。公网部署、NAT 穿透、服务发现、中继容量与跨异构网络验收仍待真实环境验证。
