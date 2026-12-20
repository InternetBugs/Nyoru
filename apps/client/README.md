# Nyoru NSH 客户端

这是 Nyoru 的正式桌面客户端入口，使用 Native Shell（NSH）运行。它和 `apps/web` 共用 Nyoru Daemon 的协议和权限语义，桌面窗口、输入、布局和渲染由 NSH 原生宿主负责。

## 运行

先安装 NSH。Windows 可以执行：

```powershell
irm https://nsh.dev/install.ps1 | iex
```

从仓库根目录启动：

```powershell
pnpm dev:desktop
pnpm dev:demo
pnpm check:nsh
```

客户端会编译并启动 `target/nsh-debug/debug` 下的 Worker 和 Daemon，数据保存在 `.nyoru-dev/desktop-nsh`。演示模式使用虚构数据，不能读取真实 SSH 配置。

## 目录

- `App.tsx` 是 NSH TSX 入口
- `ext/nyoru-native` 是 Rust 扩展，提供本地后台启动和认证 IPC
- `nsh.json` 是 NSH 应用清单
- `App.test.tsx` 是 headless 原生界面测试

## 迁移边界

NSH 已确定为 Nyoru 的正式桌面客户端方向。现阶段已经完成原生窗口、工作区壳层、本地后台启动、主机和会话导航、PowerShell/WSL/默认 Shell、本地终端观察、ANSI 终端画面重放、命令输入、控制权续租和主动交接。

会话工具栏已经接入领取任务、确认接手、本人接管和断开入口。交接前后仍遵守 Worker 的控制权代次、最新画面确认和 `RESULT_UNKNOWN` 语义。headless 测试覆盖工作区启动、ANSI 状态、命令输入和交接载荷。

后续功能继续在这个入口内实现，优先补齐完整终端交互、历史与搜索、多会话布局、文件传输、主机记忆、Agent 授权和通知。旧的 Tauri 代码仅供迁移期对照，新的桌面功能不要写入 `apps/desktop`。
