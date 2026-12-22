# 系统架构与工程边界

Windows 桌面经本机 Daemon 连接 Worker。Worker 用内置 SSH 库直接连接目标主机。跨设备时，经配对通道把受限操作送到执行设备的 Worker。Web 和 Muse 连接获准的 HTTPS 入口。本地 Codex 通过 MCP 适配器使用本机 Daemon。所有路径汇合到执行节点的授权检查。

## 个人设备圈

每台 Worker 持有本机设备签名、TLS 身份、成员决策、同步记录和 SSH 连接。连接双方都能发起请求。执行端先验证成员与终端可见性，再通过受限操作清单、请求回执和会话代次裁决输入。桌面和 CLI 在本机管理，Web 本人可通过 `device_status` 查看在线状态与路径。此接口省略邀请、核对码和地址。

日常构建只启用[设备圈](network.md)。历史双端传输和严格独占实验需要单独编译 `mesh-fixture`，其测试输出在独立目录。

## 进程与依赖

| 题号 | 决定 |
|---|---|
| Q48 | Rust 核心加 TypeScript 前端。设备圈复用 Tokio、双向 TLS、SQLite 与 Worker 的签名身份。 |
| Q49 | Daemon 独立于桌面。窗口退出、更新或崩溃不结束后台。 |
| Q107 | 单仓库。Cargo Workspace 管理 Rust，pnpm Workspace 管理前端。按首个使用者需要建包。 |
| Q108 | 模块化单体。按进程生命周期拆 Desktop、Daemon 和 Worker。CLI 与 MCP 可共用二进制，Linux 包内含 Web 静态资源。 |
| Q109 | 桌面客户端采用 Native Shell（NSH）作为正式界面运行时。桌面和 Web 共享业务模型、协议、权限语义及可复用的客户端状态，桌面使用 NSH 的原生窗口和控件，Web 使用 Web 目标。平台能力经 Rust 扩展提供，不以共享九成视图组件为目标。 |
| Q110 | 桌面客户端使用 NSH TSX 和 Rust 原生运行时，Web 端使用 React、TypeScript 和 Vite。Worker 持有 SSH 远端 PTY，Rust `screen` 核心保留画面状态，桌面使用 `nsh/base` 的 `Terminal` 处理增量输出和输入。 |
| Q111 | 本地 IPC 采用 Windows Named Pipe 或 Unix Domain Socket。Web 走 HTTP 或 HTTPS 反向代理。圈内使用双向认证的 TLS 流，直连和中转复用同一套协议。 |
| Q112 | 公开类型与存储模型分离。以公开类型生成接口描述和 SDK，检查敏感字段。MCP 工具说明单独优化。 |

### 责任分配

- `apps/` 放进程入口和适配层。`apps/client` 是 NSH 客户端入口，桌面只消费允许的操作，不直接读取数据库和密钥库。迁移前的 Tauri 入口已移除，桌面统一走 NSH。
- `crates/` 放业务模型、会话、协议、存储、同步和权限。Daemon 管理授权、策略、收件箱和本机数据。Worker 持有 SSH 和屏幕，最后一次校验输入权。每个会话仅有一个最终裁决者。
- `packages/` 放共享数据模型、客户端 SDK 和本地化资源。NSH 客户端和浏览器操作经统一接口，浏览器不加载私钥。终端渲染器按 NSH 的原生能力单独实现。
- `tests/` 组织模拟场景、协议契约和平台验收。以上为规划目录。

## 交付与升级

| 题号 | 决定 |
|---|---|
| Q113 | 开发与日用环境各自拥有数据库、设备身份、IPC 名称、凭据库和端口。先做开发和预览，随后 Stable、Beta、Nightly。 |
| Q114 | 自动检查可关，默认由用户确认安装。更新验签，迁移先备份。Worker 有活跃终端时延后更新或征得确认。 |
| Q115 | 软件版本与协议能力分离。日用版目标兼容最近两个次版本。无法可靠执行新安全策略时拒绝相关功能。 |
| Q116 | 首发 Linux x86_64 和 ARM64 原生包，使用独立 systemd 服务。容器和发行版安装包后置。生产后台无需 Node.js。 |
| Q117 | 模拟环境可重现延迟输入、断网、并发、私密模式和审批。仅使用隔离身份与虚构数据。 |
| Q118 | 平时在本地按变更验证，发布前再覆盖跨节点、终端兼容、升级与真实集成。构建和发布签名分权。 |
| Q119 | 多 Agent 按模块分工，必要时隔离工作区、端口和测试目录。共享契约先协调。大改动拆小提交。 |
| Q120 | pnpm 和 Rust xtask 提供桌面、Web、后台、模拟、增量检查和诊断入口，见[开发命令](development.md)。 |

## 升级失败如何处理

管理服务与 Worker 各自托管，Linux 必须实测独立服务单元不会随管理服务一起停止。管理服务失联时保留终端，冻结新输入。重新附着先认证进程、校验会话清单、同步最新策略，再恢复订阅和租约。不能证实所有权就提示重连，避免创建冒充旧状态的终端。

参考 [Cargo 工作区](https://doc.rust-lang.org/cargo/reference/workspaces.html)、[NSH](https://nsh.dev/zh-CN/) 和 [systemd 进程清理](https://www.freedesktop.org/software/systemd/man/latest/systemd.kill.html)。
