<p align="center">
  <img src="apps/web/public/icon-192.png" alt="Nyoru" width="96" height="96">
</p>

<h1 align="center">Nyoru</h1>

<p align="center">
  个人开发者与多个 Agent 共用的 SSH 客户端。<br>
  <strong>你可以接过 Muse 正在操作的终端，处理完眼前的一步，再交给 Codex。</strong><br>
  三方看到的是同一个运行中的程序，不是三次登录。
</p>

<p align="center">
  <img alt="Linux checks" src="https://github.com/InternetBugs/Nyoru/actions/workflows/linux.yml/badge.svg">
  <img alt="Windows checks" src="https://github.com/InternetBugs/Nyoru/actions/workflows/windows.yml/badge.svg">
  <img alt="Version" src="https://img.shields.io/badge/version-0.1.0-blue">
  <img alt="Status" src="https://img.shields.io/badge/status-自用验证中-orange">
</p>

## 这是什么

Nyoru 内置连接能力：打开桌面即可输入服务器地址或选择主机，核对指纹后直接登录，会话中的命令由远端服务器执行，桌面无需另外配置本地 Shell。

它和普通 SSH 客户端的区别在协作面：

- **同一终端交接**：旁观、申请接管、本人强制接管、主动移交。同一终端同时只有一个输入者，换人后迟到的旧输入会被拒绝，重复提交只生效一次，结果不明时返回 Unknown 而不是自动重发。
- **Agent 有独立身份**：每个 Agent 有自己的名称、权限、活动记录和撤销入口，共五档授权（观察、只读查询、逐项审批、自主操作、指定身份完全控制），支持限时授权。MCP、CLI、HTTP API 和 SDK 共享同一套授权与操作结果。
- **主机记忆随任务走**：全局、主机组、主机、服务四层维护说明，交接包带上主机、当前目录、交接说明和允许共享的记录；经验标注来源与核实状态，可比较版本和回滚。
- **个人设备圈**。一台设备只需加入一次。管理员批准后，成员自动双向合并主机和可迁移凭据。优先直连，可经圈内在线设备中转。
- **关掉窗口不结束任务**：会话由在线执行节点维持，桌面退出后可接回；出门用 Web 继续看同一任务。

## 当前状态

先自用，仓库公开供查看与 CI 使用；商业化与开源许可尚未决定。实现进度以验收证据为准，不以界面演示为准。

| 范围 | 状态 |
|---|---|
| Windows 桌面（NSH 原生客户端） | 已打包自用，主机库、终端、交接与审批 UI 可用 |
| Linux 后台与公网中继 | 已部署 [ARM64 Docker 无头节点](deploy/docker/README.md)与 [x86_64 systemd 后台](deploy/linux/README.md)，公网验证了双向 RPC、HTTPS 和 MCP 到 SSH 的交接 |
| 个人设备圈、资料合并、跨设备 SSH | Windows 三节点回环测试通过，Windows x64 与 Linux ARM64 Docker 使用隔离身份通过公网直连、双向同步和终端操作验收。 |
| 技术原型验收 A01、B01–B10 | 隔离环境通过，证据见 [验收单](docs/acceptance.md) |
| 真实 Muse / Codex 宿主接入（A02） | **阻塞**：本地等价检查已通过，真实平台接入待验证，见 [Agent 接口](docs/agent-api.md) |
| 长时间运行、断网结果查询、接近上限文件 | 下一步优先验证 |
| Linux 桌面、macOS、移动客户端 | 暂缓 |

## 架构

```mermaid
flowchart LR
    subgraph Win["Windows 设备"]
        Desk["桌面客户端<br/>apps/client (NSH)"]
        Codex["本地 Codex<br/>MCP (stdio)"]
        Daemon["Daemon<br/>apps/daemon"]
        Desk --> Daemon
        Codex --> Daemon
    end
    subgraph Linux["Linux 节点"]
        Worker["Worker<br/>apps/worker"]
        Web["Web 入口<br/>apps/web"]
    end
    Muse["Meta Muse<br/>HTTPS 入口"]
    Relay["中继<br/>apps/relay"]
    Host["目标服务器<br/>只需 SSH"]

    Daemon -->|"本地 IPC / 配对通道"| Worker
    Web --> Worker
    Muse -->|"受限授权工具"| Worker
    Worker -.->|"可选中继"| Relay
    Worker -->|"内置 SSH"| Host
```

- `apps/` 放进程入口和适配层：`client`（NSH 桌面）、`daemon`（授权、策略、收件箱、本机数据）、`worker`（持有 SSH 和屏幕，最后一次校验输入权）、`cli`（CLI 与 MCP 共用二进制）、`relay`、`web`。
- `crates/` 放业务模型与核心：`control`、`mesh`、`protocol`、`screen`、`ssh`、`vault`。
- `packages/sdk` 是生成的 JS/TS SDK 与 OpenAPI / JSON Schema，与 CLI、MCP 共用同一份操作表。
- `tests/` 是模拟场景、协议契约和平台验收；`docs/` 是产品与工程决策记录。

所有路径最终汇合到执行节点的授权检查。每个会话仅有一个最终裁决者。

## 快速开始

需要 Rust stable、Node.js 22.12 以上、项目指定的 pnpm；Windows 桌面另需 NSH 与 PowerShell 7.2 以上。完整命令见 [本地开发](docs/development.md)。

```powershell
pnpm install --frozen-lockfile
pnpm dev:doctor      # 查看工具版本和测试环境
pnpm dev:desktop     # 启动开发桌面（Windows）
pnpm dev:web         # 启动 Vite 开发页面
pnpm dev:server      # 前台运行开发 Worker 和 Daemon
pnpm check           # 按改动范围增量验证
```

Linux 后台包：

```bash
bash scripts/build-unix.sh --server-only
bash scripts/check-linux-package.sh release/Nyoru-0.1.0-linux-x86_64-server.tar.gz
```

开发与日用环境各自拥有数据库、设备身份、IPC 名称、凭据库和端口，不要混用目录。默认使用虚构主机和隔离凭据做测试，模拟界面不读取你的 SSH 配置。

## 添加设备

Windows 打开「设备 → 生成邀请」，另一端选择「添加设备」粘贴链接。双方核对安全码并确认。无头服务可运行 `nyoru pair`，详见[设备圈](docs/network.md)。

## Agent 接入

- 本地 Codex 走 stdio MCP，配置示例与交接流程见 [CLI 与 Codex MCP](apps/cli/README.md)。
- Muse 走用户主动开启的 HTTPS 入口，只开放授权工具，不开放设备管理和凭据导出，见 [Agent 接口](docs/agent-api.md)。
- 只读自检：隔离环境里分别授权两个实例，`pnpm agent:check` 只调用 `whoami` 和 `tasks`，不输出任务内容。

## 文档

| 文档 | 内容 |
|---|---|
| [产品需求](docs/product.md) | 谁用、在哪里用、Agent 的工作范围（Q1–Q46） |
| [路线图](docs/roadmap.md) | 技术原型 → 首个日用版本 → 完整产品 |
| [架构](docs/architecture.md) | 进程与依赖、责任分配、交付与升级 |
| [会话规则](docs/sessions.md) | 终端、输入、交接与后台重连 |
| [Agent 接口](docs/agent-api.md) | MCP、CLI、HTTP、任务领取与交接包 |
| [安全边界](docs/security.md) | 授权、备份、主机记忆与离线同步 |
| [验收单](docs/acceptance.md) | A/B 用例、执行记录与仍无法证明的项 |
| [本地开发](docs/development.md) | 开发命令、Windows/Linux 构建与增量验证 |
| [决策记录](docs/adr/README.md) | ADR 索引 |
| [更新日志](CHANGELOG.md) | 版本变更 |

## 安全约定

- 新连接先核对主机指纹；凭据改动须人工确认，Agent 无权自行提权。
- 完整输出和录像分别选择留存策略，录像默认关；活动记录默认只留摘要与脱敏命令。
- 验收证据脱敏记录，禁止把真实私钥、原始交互全文或个人聊天提交进仓库。
- 发现安全问题请直接联系仓库所有者，不要公开贴出可利用细节。

## 许可

源码公开可见，但尚未授予开源许可：保留所有权利，未经许可不得复制、分发或商用。
