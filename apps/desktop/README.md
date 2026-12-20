# Nyoru 旧 Tauri 桌面壳

新的桌面客户端已经迁移到 `apps/client`，运行时使用 Native Shell（NSH）。新的开发和构建入口是 `pnpm dev:desktop` 与 `pnpm build:desktop`。本目录保留用于迁移期兼容和对照验证，新的桌面功能不要继续写入这里。

Windows 本机使用 Rust stable MSVC、Windows SDK 和 WebView2 Runtime。桌面有独立的 Cargo 工作区和锁文件。先构建共享前端，确保 `apps/web/dist/index.html` 存在。以下命令从仓库根目录执行。

```powershell
rustup run stable cargo test --locked --manifest-path apps/desktop/Cargo.toml
./apps/desktop/portable.ps1
```

脚本把真实前端嵌入桌面程序，按时间在 `apps/desktop/target/portable/` 下创建新目录。已有同版后台时可用 `./apps/desktop/portable.ps1 -BackendDir ./target/release`。把 `nyoru-desktop.exe`、`nyoru-worker.exe` 和 `nyorud.exe` 放在一起，运行第一项。无需前端开发服务器或安装器。

普通启动使用 `nyoru_protocol::default_home()`，可用 `NYORU_HOME` 指定私有数据目录。WebView2 缓存按目录隔离。关闭窗口会保留后台进程，便携目录不包含数据或凭据。

页面只需调用 `window.__TAURI__.core.invoke("nyoru_rpc", { request })`。成功时返回 Daemon 的完整 JSON，包括 `ok: false` 的业务错误。启动或传输失败会拒绝 Promise。收到 `RESULT_UNKNOWN` 时先查询操作结果，禁止自动重发。owner token 仅由 Rust 读取。
