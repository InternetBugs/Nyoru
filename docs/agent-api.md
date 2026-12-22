# Agent 接入规范草案

首个验证问题是两个真实平台能否读取同一条无敏感信息的测试任务，再以不同身份提交回执。下表列出设计目标。当前本地实现和验证范围见下文。

## 已实现的公开接口

CLI、stdio MCP 与 Agent RPC 的参数来自[同一份操作表](../crates/agent/src/operations.rs)。运行 `nyoru agent-schema` 可离线查看公开请求结构，无需启动后台或提供令牌。运行 `pnpm generate:api` 生成 [OpenAPI 3.1](../packages/sdk/openapi.json)、[请求 JSON Schema](../packages/sdk/request.schema.json) 和 [TypeScript 请求类型](../packages/sdk/request.d.ts)。OpenAPI 使用相对引用，分发时将两个 JSON 放在同一目录。`pnpm check:api` 检查产物与代码是否一致。

HTTP 网关需主动开启，部署方式见 [Daemon 说明](../apps/daemon/README.md)。接口描述覆盖 Agent 子集，业务结果由 Worker 按实例权限裁决。HTTP 200 也需要检查 `ok`。写入后失去确认时用原身份查询 `{"op":"operation","id":"原请求编号"}`，禁止自动重发。

### 无头服务器入口

使用 [Docker 部署和配对说明](../deploy/docker/README.md) 开启 `nyorud --agent-only --web 127.0.0.1:39462 --trusted-origin https://ssh.example.org`。同机反代保留 Host 和 Origin。入口公开单文件 `/openapi.json`，提供 `/mcp` 无状态 JSON 请求响应和 27 个 SSH 相关工具（含主机记忆、分支、单文件读写、标签/分组和 `tail`/`search`/`wait` 输出读取）。每个请求都以独立的 Bearer 实例身份核验。管理操作、浏览器身份和分块文件传输工具均被排除。通用 `POST /v1/rpc` 在此模式也使用相同的工具清单和参数校验。

### 桌面接入向导（Q81）

从[桌面授权页](../apps/client/README.md#接入-agent)进入。Codex 和 Claude Code 各使用独立实例。向导先预览目标文件和新增条目，确认后通过本机授权，调用配套 CLI 做只读自检，再合并到用户级 MCP 配置。Codex 使用 `~/.codex/config.toml`，Claude Code 使用 `~/.claude.json`，桌面进程也识别 `CODEX_HOME` 和 `CLAUDE_CONFIG_DIR`。配置中只有程序路径、数据目录和实例 ID。令牌由系统凭据库按数据目录和实例隔离保存。

其他本地客户端选择「通用 MCP」，自检通过后复制 stdio 配置并自行合并。Muse 等云端 Agent 通过 HTTP API 使用服务器签发的令牌。向导生成签发与撤销命令、连接器说明和入口地址。可选的 HTTPS 自检读取公开操作表，随后检查实例身份、权限、主机范围和任务可见性。桌面自检验证 Nyoru 入口，真实宿主的工具发现、调用限制与交接按 A02 单独验收。

### A02 只读自检

1. 在隔离环境建立一条无敏感内容的 SSH 测试会话。分别授权两个实例并向它们共享该会话，记录测试会话 ID。使用专门的 Agent 身份。
2. HTTP 客户端使用 [JS / TypeScript SDK](../packages/sdk/README.md)。将网关来源、短期实例令牌、目标会话 ID 分别通过进程环境传入 `NYORU_ORIGIN`、`NYORU_TOKEN` 和 `NYORU_TEST_TASK`，运行 `pnpm agent:check`。只调用 `whoami` 和 `tasks`，成功时报告实例、服务版本和可见性，不输出任务内容。
3. Codex 宿主按 [MCP 说明](../apps/cli/README.md) 接入，调用相同的两个只读工具。核实实例 ID 不同、会话 ID 一致。撤销其中一方，核实另一方仍能读取，最后清理测试授权。
4. `tests/integration/agent_check.py` 可在本地重复演练。真实宿主还要分别记录版本、认证方式、工具发现与时长限制。不要把本机结果当作真实宿主验收。

### A02 真实宿主接入清单

本地等价检查通过后，按下面顺序接真实宿主。两个实例都用专门的 Agent 身份和无敏感内容的测试会话，令牌只经进程环境或连接器安全存储传递，不进仓库、聊天和日志。

**Muse（HTTPS 入口）**

1. 在 Nyoru 里为 Muse 新建一个 Agent 实例，先给观察/只读档，授权范围只含测试会话。
2. 在执行节点开启 Web 入口，经同机反向代理以 HTTPS 对外，Daemon 用 `--trusted-origin https://<域名>` 固定外部来源；代理保留外部 Host 和 Origin。
3. 在 Muse 侧建自定义连接器：API Key 认证，`Authorization: Bearer <实例令牌>`，主机只填该域名。连接器只调用 `GET /v1/whoami`、`GET /v1/tasks` 做只读自检，核对实例 ID 与测试会话 ID。
4. 禁用该实例后重试，预期拒绝；恢复授权后再次自检。记录 Muse 版本、认证方式、工具发现结果和单次调用时长限制。

**Codex（本地 MCP）**

1. 在 Nyoru 里为 Codex 新建另一个 Agent 实例，同样只读档、只含测试会话。
2. Codex 配置只写命令与环境变量名，令牌由启动环境注入：

   ```toml
   [mcp_servers.nyoru]
   command = "nyoru"
   args = ["mcp"]
   env_vars = ["NYORU_HOME", "NYORU_TOKEN"]
   ```

3. 在真实 Codex 宿主里调用 `whoami` 和 `tasks`，核实实例 ID 与 Muse 不同、测试会话 ID 一致。
4. 撤销 Codex 实例，核实 Muse 仍能读取；最后清理两个测试授权。记录 Codex 宿主版本、工具发现与超时表现。

**判定**：两边都读到同一测试会话、禁用一方不影响另一方、撤销后拒绝访问，三项齐全才算 A02 通过。结果按[验收单](acceptance.md)格式脱敏记录，不贴令牌和任务内容。

## 设计目标

| 题号 | 决定 |
|---|---|
| Q47 | 首批适配本地 Codex 与 Meta Muse。分别在用户实际使用的宿主里验证，记录版本、认证方式和限制。 |
| Q79 | MCP、CLI、HTTP 和 SDK 共用一个业务入口。公开模型生成 OpenAPI 和 JSON Schema。 |
| Q80 | Agent 身份管理长期授权。每个实例单独认证，任务记录参与者。没有外部对话 ID 时使用 Nyoru 任务 ID。 |
| Q81 | 提供接入向导。展示配置变更，经确认后应用。不能自动配置的平台给出手动步骤与只读自检。 |
| Q82 | Muse 优先走用户开启的 HTTPS 入口。只开放授权工具，不开放设备管理和凭据导出。未来可选托管转发或直连。 |
| Q83 | 可搜索时按需加载工具，否则提供精简工具集，另有完整模式。服务端每次独立验证权限。 |
| Q84 | prepare 汇总已授权的服务、主机、维护说明、来源、风险和候选节点。只读，无副作用，遇到歧义先选目标。 |
| Q85 | 短操作直接返回。长操作返回持久任务 ID，支持轮询和可选通知。双方声明支持后才启用 MCP Tasks。 |
| Q86 | 收件箱可指向实例、Agent 或获准的参与者。任务协调节点原子确认唯一负责人，离线只看已同步摘要。 |
| Q87 | 交接文档区分事实和推测。默认不传原始聊天记录。引用历史和文件时重新检查读权限。 |
| Q88 | 每个 Agent 分别限制资产、记忆、历史和其他任务的可见范围。云端按最少必要信息返回。 |
| Q89 | 按平台生成 MCP 说明、Skill、连接器说明或 AGENTS.md 片段。写入外部文件由用户选择。 |
| Q90 | 客户端可创建任务，Agent 可领取和交还。第一版不主动启动外部 Agent。 |

## 最小可验证交互

1. 接入后以服务端验证的实例身份查询自身能力。实例名只用于展示。禁用实例后重试，预期拒绝访问。
2. 用 `search` 和 `prepare` 获取 Blog 的候选记录。`task` 领取工作。`handoff` 取得经授权的交接包。领取成功不会自动获得终端输入权。
3. `observe` 返回当前画面、序号、可用历史范围、等待状态及其依据。`terminal` 在确认交接后才允许操作持续终端。独立操作用 `exec`。结果未知时取原操作状态。
4. 通过 `memory` 追加经验。交接包写明目标、已完成事项、现状、变更文件、失败尝试、下一步建议和待决定事项。主机、服务、终端、证据使用 ID 引用。

### 收件箱示例

```json
{
  "task_id": "T42",
  "state": "WaitingHandoff",
  "session_id": "S17",
  "recipient": "Codex",
  "goal": "验证两个提示都只收到一次回答",
  "observed": ["首个回答已收到", "当前为第二个提示"],
  "next": "读取最新屏幕后再申请输入权",
  "can_write": false
}
```

公开接口建议用 `GET /v1/tasks/{id}` 查询，`POST /v1/tasks/{id}/claim` 申请领取。变更携带请求 ID 和预期版本。用 `FORBIDDEN`、`ALREADY_CLAIMED`、`STALE_CONTROL`、`HISTORY_GAP`、`RESULT_UNKNOWN` 区分错误。过期控制权重新申请，历史缺口补快照，结果未知不重试写入。

任务从 Pending 进入 Running，可暂停在 WaitingInput、WaitingApproval 或 WaitingHandoff。Completed、Failed、Cancelled 为终态。证据不足进入 Unknown 等待核实。取消请求只有在确认停止后才能标记 Cancelled。

## 证据边界

[Codex MCP](https://developers.openai.com/codex/mcp/) 支持本地 stdio 与远程 Streamable HTTP。仍需在 T3 Code 实测工具发现与超时。[Meta Muse](https://www.meta.com/help/superintelligence/1687253048996149/) 提供自定义连接器流程。其持续交互、认证兼容性及工具调用时限待实测，不能预设支持 MCP、CLI 或自动唤醒。外部平台已取得的数据可能保留在其历史中。

参考 [MCP 工具规范](https://modelcontextprotocol.io/specification/latest/server/tools) 与 [异步任务扩展](https://modelcontextprotocol.io/extensions/tasks/overview)。
