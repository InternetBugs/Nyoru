# 本地开发

从仓库根目录执行。使用 Rust stable、Node.js 22.12 以上、项目指定的 pnpm 和 NSH。首次运行 `pnpm install --frozen-lockfile`。桌面客户端使用 NSH 原生运行时。SSH 测试按[夹具说明](../tests/fixtures/README.md)准备 Python 环境。可用 `NYORU_TEST_PYTHON` 指定该环境的解释器。

| 操作 | pnpm | Rust 入口 |
|---|---|---|
| 查看工具版本和测试环境 | `pnpm dev:doctor` | `cargo xtask doctor` |
| 启动 Vite 开发页面 | `pnpm dev:web` | `cargo xtask web` |
| 启动开发桌面 | `pnpm dev:desktop` | `pwsh -NoProfile -File scripts/nsh-desktop.ps1` |
| 仅检查 NSH 客户端 | `pnpm check:nsh` | `nsh check apps/client` |
| 打开隔离的虚构演示 | `pnpm dev:demo` | `pwsh -NoProfile -File scripts/nsh-desktop.ps1 -Demo` |
| 验证 NSH 测试 | `pnpm test:nsh` | `nsh test apps/client` |
| 仅编译 NSH 字节码 | `pnpm build:nsh` | `pwsh -NoProfile -File scripts/nsh-desktop.ps1 -BuildOnly` |
| 构建和验收 Windows x64 便携包 | `pnpm build:desktop` | `pwsh -NoProfile -File scripts/nsh-package.ps1` |
| 同时生成 Windows x64 安装包 | `pnpm build:installer` | `pwsh -NoProfile -File scripts/nsh-package.ps1 -Installer` |
| 前台运行开发 Worker 和 Daemon | `pnpm dev:server` | `cargo xtask server` |
| 检查 IPC 启动和身份后停止 | `pnpm dev:server --smoke` | `cargo xtask server --smoke` |
| 仅检查指定范围 | `pnpm check b10` | `cargo xtask check b10` |

Windows NSH 客户端使用仓库下的 `.nyoru-dev/desktop-nsh`。客户端通过 Rust 扩展启动 `target/nsh-debug/debug` 下的 Worker 和 Daemon，关闭窗口后后台继续保持会话。独立运行的开发后台使用 `.nyoru-dev/server`，仅开本机 IPC。用 `target/debug/nyoru --data-dir .nyoru-dev/server status` 查询。日用和开发目录不要混用。

首次使用桌面客户端需要安装 NSH。Windows 可以执行 `irm https://nsh.dev/install.ps1 | iex`。仓库会从 `PATH` 或 `%LOCALAPPDATA%\\nsh\\bin\\nsh.exe` 查找 `nsh`。

Vite 页面独立运行。要访问带后台的 Web 界面，在开发桌面主动开启 Web 入口，使用返回的回环地址。不要把令牌放在地址里。

## Windows 原生 SSH 验收

桌面开发和打包脚本使用 PowerShell 7.2 以上。发布包直接运行 EXE。验收时使用隔离的 Python SSH 夹具，在 `target/ssh-fixture-venv/Scripts/python.exe` 准备解释器或指定 `NYORU_TEST_PYTHON`。需要为独立浏览器入口内嵌最新资源时，在构建后台之前执行 `pnpm build:web`。NSH 窗口直接使用原生控件。

`pnpm build:desktop` 默认在 `release` 下生成便携目录、同名 ZIP 和校验文件。已存在的构建保留，后续构建使用数字后缀。默认双击进入 `%LOCALAPPDATA%\Nyoru\personal`，显式 `NYORU_HOME` 优先。开发目录和旧预览目录不会自动合并。关闭桌面不会结束 SSH。见[使用说明](../apps/client/PORTABLE.md)。

构建安装包还需 Inno Setup 6。脚本从 `PATH`、`target/inno-setup` 或默认安装目录查找 `ISCC.exe`。`pnpm build:installer` 会在 `release` 下额外生成 `*-setup.exe` 和 SHA-256 校验文件。双击安装到当前用户的 `%LOCALAPPDATA%\Programs\Nyoru` 后，按 Win 键搜索 `Nyoru`，或按 Win + R 输入 `nyoru` 打开。通过 Windows“已安装的应用”卸载时会保留个人主机库和设备身份。

点「安装」时，如果目标目录中的 Nyoru 仍在运行，向导会询问是否关闭。默认选择「保留会话，稍后安装」，可回到准备页。选择「关闭会话并继续安装」会关闭该目录的窗口和命令行，断开本机后台的 SSH 会话并停止后台，文件传输和端口转发也会中断。安装程序会在文件释放后继续。静默安装遇到占用时会退出并返回错误码。

需要日用单文件版时，执行 `pwsh -NoProfile -File scripts/nsh-single.ps1 -PackageDir <便携目录>`，脚本会校验同名 ZIP 并在旁边生成 EXE。启动时程序文件按版本解包到 `%LOCALAPPDATA%\Nyoru\app`，主机库和设备身份沿用便携版的 `personal` 目录。

个人设备圈用夹具解释器运行 `-I -B tests/integration/circle.py --bin-dir <服务程序目录>`。需要临时凭据库验收时运行同参数的 `tests/integration/keychain.py`。历史双端实验需要 `--features nyoru-worker/mesh-fixture` 单独构建，`pnpm check b10` 使用独立目录。

按需用夹具解释器执行 `-I -B tests/desktop/native_connect.py --bin-dir <便携目录>`。相同参数也适用于 `native_ssh.py`、`native_transfer.py`、`native_peer.py`、`native_admin.py` 和 `native_recovery.py`。这些测试编译当前 NSH 源码，使用指定目录中的后台程序。打包脚本另行运行[双窗口验收](../tests/desktop/native-package.ps1)，直接启动成品 EXE。以上测试均使用临时数据目录和回环端口。

NSH 0.10 会把同一入口的测试步骤写到固定文件。上述 Python 测试通过文件锁依次运行原生窗口，退出时移除本次生成的步骤，避免并行测试相互覆盖。各组 SSH 夹具和后台仍独立运行。

## Linux 构建和验收

在 Linux x86_64 或 aarch64 上运行 `bash scripts/build-unix.sh --server-only` 生成后台包。去掉 `--server-only` 会一起构建桌面，需要安装脚本开头列出的依赖。WSL 可复用刚刚在 Windows 上运行 `pnpm build:web` 的产物，在上述命令后追加 `--prebuilt-web`。脚本拒绝覆盖同名归档。

对自己构建的包运行 `bash scripts/check-linux-package.sh release/Nyoru-0.1.0-linux-x86_64-server.tar.gz`。替换为实际路径。脚本检查校验和、架构及 systemd 单元，使用包内程序执行隔离 SSH 交接和管理服务重启，不安装服务。部署和升级注意事项见[包说明](../deploy/linux/README.md)。

## 增量验证

日常开发在本地按改动范围运行 `pnpm check <范围>`。例如修改 `nyoru-mesh` 后运行 `pnpm check nyoru-mesh`，用 `cargo fmt -p nyoru-mesh --check` 检查格式。发布时在本地打包、验收，再手动将发布文件和校验文件上传到 GitHub Releases。

增量检查可选 `web`、`api`、`nsh`、`desktop`、具体 Rust 包名（如 `nyoru-mesh`）和 `a02`、`b02`、`b10`、`restore`。最后四个会先构建后台，再运行对应的隔离脚本。`restore` 检查备份恢复后的 SSH 登录。A02 只验证本机 SDK 与 MCP，真实平台需要[单独验收](agent-api.md)。
