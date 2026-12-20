# 本地开发

从仓库根目录执行。使用 Rust stable、Node.js 22.12 以上、项目指定的 pnpm 和 NSH。首次运行 `pnpm install --frozen-lockfile`。桌面客户端使用 NSH 原生运行时。SSH 测试按[夹具说明](../tests/fixtures/README.md)准备 Python 环境。可用 `NYORU_TEST_PYTHON` 指定该环境的解释器。

| 操作 | pnpm | Rust 入口 |
|---|---|---|
| 查看工具版本和测试环境 | `pnpm dev:doctor` | `cargo xtask doctor` |
| 启动 Vite 开发页面 | `pnpm dev:web` | `cargo xtask web` |
| 启动开发桌面 | `pnpm dev:desktop` | `pwsh -NoProfile -File scripts/nsh-desktop.ps1` |
| 仅检查 NSH 客户端 | `pnpm check:nsh` | `nsh check apps/client` |
| 仅组装开发桌面 | `pnpm build:desktop` | `pwsh -NoProfile -File scripts/nsh-desktop.ps1 -BuildOnly` |
| 前台运行开发 Worker 和 Daemon | `pnpm dev:server` | `cargo xtask server` |
| 检查 IPC 启动和身份后停止 | `pnpm dev:server --smoke` | `cargo xtask server --smoke` |
| 仅检查指定范围 | `pnpm check b10` | `cargo xtask check b10` |

Windows NSH 客户端使用仓库下的 `.nyoru-dev/desktop-nsh`。客户端通过 Rust 扩展启动 `target/nsh-debug/debug` 下的 Worker 和 Daemon，关闭窗口后后台继续保持会话。旧 Tauri 入口使用 `.nyoru-dev/desktop`，只用于迁移期对照。独立运行的开发后台使用 `.nyoru-dev/server`，仅开本机 IPC。用 `target/debug/nyoru --data-dir .nyoru-dev/server status` 查询。日用和开发目录不要混用。

首次使用桌面客户端需要安装 NSH。Windows 可以执行 `irm https://nsh.dev/install.ps1 | iex`。仓库会从 `PATH` 或 `%LOCALAPPDATA%\\nsh\\bin\\nsh.exe` 查找 `nsh`。

Vite 页面独立运行。要访问带后台的 Web 界面，在开发桌面主动开启 Web 入口，使用返回的回环地址。不要把令牌放在地址里。

## Linux 构建和验收

在 Linux x86_64 或 aarch64 上运行 `bash scripts/build-unix.sh --server-only` 生成后台包。去掉 `--server-only` 会一起构建桌面，需要安装脚本开头列出的依赖。WSL 可复用刚刚在 Windows 上运行 `pnpm build:web` 的产物，在上述命令后追加 `--prebuilt-web`。脚本拒绝覆盖同名归档。

对自己构建的包运行 `bash scripts/check-linux-package.sh release/Nyoru-0.1.0-linux-x86_64-server.tar.gz`。替换为实际路径。脚本检查校验和、架构及 systemd 单元，使用包内程序执行隔离 SSH 交接和管理服务重启，不安装服务。部署和升级注意事项见[包说明](../deploy/linux/README.md)。

## 增量验证

[Linux 检查](../.github/workflows/linux.yml) 在相关 PR 上验证 Agent 契约、Web 构建和四个隔离用例。手动运行时可选 x86_64 或 ARM64 执行器，额外构建并检查服务端包。工作流只读仓库，不签名、不发布。实际可用架构由仓库的 Actions 执行器决定。

增量检查可选 `web`、`api`、`nsh`、`desktop`、具体 Rust 包名（如 `nyoru-mesh`）和 `a02`、`b02`、`b10`、`restore`。最后四个会先构建后台，再运行对应的隔离脚本。`restore` 检查备份恢复后的 SSH 登录。A02 只验证本机 SDK 与 MCP，真实平台需要[单独验收](agent-api.md)。
