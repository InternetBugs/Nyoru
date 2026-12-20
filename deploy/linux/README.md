# Nyoru Linux 原生包

版本、架构和组件见 `BUILD.txt`。x86_64 与 aarch64 分别在对应 Linux 环境构建。用 `sha256sum -c SHA256SUMS` 检查解压完整性。校验和不提供发布者认证。桌面版还需 WebKitGTK 4.1 和图形会话。

## 服务部署

后台自带 Web 资源，运行时无需 Node.js。将四个后台和命令行程序放在 `/opt/nyoru/`，文件由管理员维护。为服务单独建立无特权的 `nyoru` 系统用户。把服务单元放在 `/etc/systemd/system/` 后，运行 `systemctl daemon-reload` 和 `systemctl enable --now nyorud.service`。启用管理服务时会同时启动 Worker。首次启动时若 Worker 尚未就绪，管理服务会在三秒后重试启动。

默认只开放本机 IPC。两项服务使用同一个私有目录 `/var/lib/nyoru`。以该服务身份运行 `/opt/nyoru/nyoru --data-dir /var/lib/nyoru whoami` 核对实例。独立桌面使用当前用户的私有目录，默认不会连接系统服务。

## 公网中继

`nyoru-relay` 只配对带路由和共享票据的两条 TCP 字节流，设备之间的双向 TLS 仍在两端完成。中继不会解析主机、凭据或 Agent RPC。需要公网中继时创建 `/etc/nyoru/relay.token`，写入一行随机票据，并设置 `root:root` 与 `0600` 权限。systemd 会通过 `LoadCredential` 把它放入服务的临时凭据目录，不把票据放进命令行或普通环境文件。可选地设置 `NYORU_RELAY_LISTEN=0.0.0.0:39463`。

安装 `nyoru-relay.service` 后运行 `systemctl enable --now nyoru-relay.service`。防火墙只开放选定的 TCP 端口，并限制来源地址。设备调用 `peer_listen`、`peer_send` 或 `peer_rpc` 时使用相同的 `relay_addr`、`relay_route` 和 `relay_token`。Relay 路径必须由调用方明确选择，直连失败或结果未知时不会自动切换或重发。

当前中继协议为 NYR2。中继与两端 Worker 需要一同升级。旧版在认证时直接发送票据，升级时请更换为至少 32 个随机字节生成的十六进制票据，重启中继。新版使用一次性随机挑战和 HMAC-SHA256 验证票据，拒绝旧格式。路由和通道类型仍然可见，请用随机路由名，避免写入主机或人员信息。接收方先开启一次接收，发送方应在 120 秒内完成传输。RPC 和主机同步可以使用同一路由。

## 升级与兼容

应用接口为 HTTP v1，配对协议为 nyoru-mesh/1 和 nyoru-rpc/1。只验证同版组件组合。首次启动可能迁移 SQLite 维护记录。升级前备份，保留原程序和数据副本，未验证数据库降级。重启 nyorud 不会连带停止 Worker。重启 Worker 会结束普通 SSH 连接，须先确认会话已结束。
