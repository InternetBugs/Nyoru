# Nyoru Linux 原生包

版本、架构和组件见 `BUILD.txt`。x86_64 与 aarch64 分别在对应 Linux 环境构建。用 `sha256sum -c SHA256SUMS` 检查解压完整性。校验和不提供发布者认证。桌面版还需 WebKitGTK 4.1 和图形会话。

## 服务部署

后台自带 Web 资源，运行时无需 Node.js。将四个后台和命令行程序放在 `/opt/nyoru/`，文件由管理员维护。为服务单独建立无特权的 `nyoru` 系统用户。把服务单元放在 `/etc/systemd/system/` 后，运行 `systemctl daemon-reload` 和 `systemctl enable --now nyorud.service`。启用管理服务时会同时启动 Worker。首次启动时若 Worker 尚未就绪，管理服务会在三秒后重试启动。

默认只开放本机 IPC。两项服务使用同一个私有目录 `/var/lib/nyoru`。以该服务身份运行 `/opt/nyoru/nyoru --data-dir /var/lib/nyoru whoami` 核对实例。独立桌面使用当前用户的私有目录，默认不会连接系统服务。

## 加入个人设备圈

在服务身份的私有终端运行 `/opt/nyoru/nyoru --data-dir /var/lib/nyoru pair`，把一次性链接粘贴到另一台设备的「设备 → 添加设备」。也可将桌面生成的链接交给 `pair <链接>`。两端核对安全码并确认。已有设备圈时，由管理员操作其中一端。

Worker 默认分配一个 TCP 端口并保存。需要固定端口时，在 `nyoru-worker.service` 的服务环境中设置 `NYORU_CIRCLE_PORT=39465`。通过 `pair --address ssh.example.org:39465` 指定邀请使用的可达地址。需要持久公布该地址时，使用 `nyoru --data-dir /var/lib/nyoru rpc --stdin` 调用 `circle_settings`，传入地址列表 `addresses` 和独立的 `request_id`。

在线的圈内设备可以转发其他成员的加密连接。允许中转的服务器也能作为普通执行设备，在桌面主机菜单中选择它即可。独立的 NYR2 中继用于两端传输实验，设备圈直接由 Worker 组网。

## 升级与兼容

应用接口为 HTTP v1，设备圈协议为 nyoru-circle/1。只验证同版组件组合。首次启动可能迁移 SQLite 维护记录。升级前备份，保留原程序和数据副本，未验证数据库降级。重启 nyorud 不会连带停止 Worker。重启 Worker 会结束普通 SSH 连接，须先确认会话已结束。
