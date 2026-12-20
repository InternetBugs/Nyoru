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

现阶段已经完成原生窗口、工作区壳层、本地后台启动和 Daemon RPC。终端网格、会话列表、接管控制、文件和授权面板继续在这个入口内实现。旧的 Tauri 代码仅供迁移期对照，新的桌面功能不要写入 `apps/desktop`。
