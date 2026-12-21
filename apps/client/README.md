# Nyoru 原生 SSH 客户端

Windows 桌面的正式入口为 [App.tsx](App.tsx)。界面使用 Native Shell（NSH），Worker 用内置 SSH 库连接服务器。桌面运行无需浏览器、WebView2、本地 Shell 或外部 SSH 命令。浏览器端继续作为独立入口。

## 连接服务器

解压 Windows x64 便携包，直接双击 `Nyoru Desktop.exe`。首次使用请看[便携版说明](PORTABLE.md)。

1. 在首页输入 `用户名@主机:端口`，端口默认 22。也可以只输入地址，或使用 `ssh://` 开头的地址。IPv6 地址需要方括号。
2. 首次连接时，通过可信渠道独立核对服务器指纹。确认后输入密码或选择私钥。默认只在本次后台运行期间保留凭据。主机库顶部的「添加主机」也可以手动填写并保存主机资料，默认不立即打开会话。
3. 点选已保存的主机时，优先继续最近的个人会话。若只有 Agent 或其他窗口的共享会话，可选“查看会话”旁观原任务。选择“另开 SSH 连接”会独立登录。
4. 关闭标签或窗口后，仍在运行的 Worker 可以继续持有原 SSH 连接。要结束远端程序，请确认断开 SSH。
5. 新窗口先旁观。领取交接时查看最新画面，再确认接手。输入结果不明时查询回执，客户端不会自动重发。

## 原生工作区

- `Ctrl + Shift + T` 新建 SSH 连接。`Ctrl + Tab` 切换标签。`Ctrl + Shift + D` 分屏或合并。`Ctrl + Shift + W` 关闭标签。
- `Ctrl + F` 查找终端历史。`Ctrl + Shift + C / V` 复制或粘贴。多行粘贴须预览确认。点击右上角的设置齿轮可调整终端字体、字号和关闭窗口时的行为。
- 主机管理提供凭据、跳板、分组、SFTP、维护记忆、资源、正反向转发和到期提醒。远程编辑保存前会比对版本，下载校验通过后才生成目标文件。
- 授权面板提供 Agent、扩展、备份、联合恢复与可选 Web 入口。设备配对默认不含凭据。对端终端使用执行设备签发的受限身份。
- 录像需要主动开启，只保存之后的远端输出，可能包含命令回显。私密会话禁止录制。桌面通知默认关闭。

## 开发与验收

从仓库根目录执行。Windows 开发需要 Rust stable、pnpm、PowerShell 7 和 NSH，已验证 NSH 0.10.1。详见[开发说明](../../docs/development.md)。

| 命令 | 用途 |
|---|---|
| `pnpm dev:desktop` | 启动开发桌面与独立后台，使用 `.nyoru-dev/desktop-nsh` |
| `pnpm dev:demo` | 打开虚构主机演示，隔离真实 IPC 和 SSH 配置 |
| `pnpm check:nsh` | 检查原生扩展和 TypeScript |
| `pnpm test:nsh` | 执行原生扩展和无界面交互测试 |
| `pnpm build:nsh` | 生成 NSH 字节码 |
| `pnpm build:desktop` | 构建 Windows x64 便携目录和 ZIP，验证后生成 SHA-256 文件 |

[原生扩展](ext/nyoru-native/src/lib.rs)负责本机后台、认证和下载暂存。[工作区](src/workspace.tsx)使用 NSH 控件，[终端](src/terminal.tsx)使用原生 `Terminal`，[会话流](src/session-stream.ts)维护输入队列、控制权和未知结果。`Demo.tsx` 与 `TransferProbe.tsx` 是独立演示和验收入口。实测范围与遗留事项见[验收单](../../docs/acceptance.md)。
