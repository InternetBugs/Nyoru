# Nyoru Linux 原生包

版本、架构和组件见 `BUILD.txt`。x86_64 与 aarch64 分别在对应 Linux 环境构建。用 `sha256sum -c SHA256SUMS` 检查解压完整性。校验和不提供发布者认证。桌面版还需 WebKitGTK 4.1 和图形会话。

## 服务部署

后台自带 Web 资源，运行时无需 Node.js。将三个后台和命令行程序放在 `/opt/nyoru/`，文件由管理员维护。为服务单独建立无特权的 `nyoru` 系统用户。把两个服务单元放在 `/etc/systemd/system/` 后，运行 `systemctl daemon-reload` 和 `systemctl enable --now nyorud.service`。启用管理服务时会同时启动 Worker。首次启动时若 Worker 尚未就绪，管理服务会在三秒后重试启动。

默认只开放本机 IPC。两项服务使用同一个私有目录 `/var/lib/nyoru`。以该服务身份运行 `/opt/nyoru/nyoru --data-dir /var/lib/nyoru whoami` 核对实例。独立桌面使用当前用户的私有目录，默认不会连接系统服务。

## 升级与兼容

应用接口为 HTTP v1，配对协议为 nyoru-mesh/1 和 nyoru-rpc/1。只验证同版组件组合。首次启动可能迁移 SQLite 维护记录。升级前备份，保留原程序和数据副本，未验证数据库降级。重启 nyorud 不会连带停止 Worker。重启 Worker 会结束普通 SSH 连接，须先确认会话已结束。
