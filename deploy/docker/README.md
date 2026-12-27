# Nyoru 无头节点

## 首次配对

以下命令在服务器的私有 SSH 终端执行，工作目录为 `/opt/nyoru`。主机名和地址均为示例。

1. 在可直达的服务器上运行 `python3 admin.py pair --address ssh.example.org:39465`。换成实际可达的域名和端口。该地址会保存在设备设置中。另一种用法是先在桌面生成邀请，再运行 `python3 admin.py pair`，按提示粘贴链接。
2. 在桌面打开「设备 → 添加设备」，粘贴服务器的邀请，检查设备名和地址，再连接。双方核对六位安全码并确认。首对设备可选择管理端，之后由圈内管理员批准。
3. 用 `python3 admin.py status` 查看成员和主机 ID。加入后会自动合并主机和可迁移凭据。保管口令保护的主机可用 `python3 admin.py unlock <主机ID>` 解锁。本机私钥文件路径、ssh-agent 和交互式应答留在原设备。
4. 桌面右键主机，选择执行设备。接回已有终端时，从设备列表选「查看终端」。在线设备可协助中转。

## 接入云端 Agent

先执行 `python3 admin.py grant muse-read-01 --host <主机ID>` 签发一小时的观察令牌。只把令牌存进连接器的凭据栏，认证头为 `Authorization: Bearer <实例令牌>`。按客户端支持的方式填写入口。

| 连接方式 | 地址 |
|---|---|
| 导入单文件 OpenAPI | `https://ssh.example.org/openapi.json` |
| 远程 MCP，HTTP POST，JSON 响应 | `https://ssh.example.org/mcp` |
| 手动 HTTP 工具 | `GET /v1/whoami`、`GET /v1/hosts`、`GET /v1/tasks`，写操作使用 `POST /v1/工具名` |

确认实例和主机范围后，运行 `python3 admin.py revoke muse-read-01`。需要实际操作时，使用 `python3 admin.py grant muse-run-01 --host <主机ID> --mode operate --hours 1` 签发新令牌，替换连接器凭据。此权限允许以所选 SSH 账号运行任意命令。用 `exec` 测试 `pwd`，检查 `ok`、`data.exit_code` 和 `data.stdout`。持续终端用 `open`、`observe`、`input`。操作 ID 每次新建。遇到断线或 `RESULT_UNKNOWN` 时，只用原身份调用 `operation` 查原编号。

每个实例单独撤销，例如 `python3 admin.py revoke muse-run-01`。撤销配对和撤销云端令牌分别生效。实例 ID 不可重复使用。Worker 重启后会按已保存的设备名单重新联网。

## 匿名公网状态页

公网状态默认关闭。每个节点单独设置。在常驻服务器上配置后，桌面退出也能查看。服务器需要能通过 SSH 读取所选 Linux 主机的资源，凭据已锁定时页面会显示采样失败。

1. 将域名解析到运行 Nyoru 的服务器，开放 TCP 80、443，在同机 Caddy 中使用 [Caddyfile.example](Caddyfile.example)。将示例域名换成自己的域名，和 `.env` 的 `NYORU_ORIGIN` 保持一致。反代保留 Host，后端只监听 `127.0.0.1:39462`。只需状态页时，保留 `@status` 及其 `handle` 和最后的 `respond 404`。
2. 运行 `python3 admin.py status` 取得主机 ID。下例中将 `host-id` 换成实际 ID，等号右侧是访客看到的别名。别名请避开地址、账号等私密信息。
3. 开启后访问 `https://ssh.example.org/status` 或使用下面的 JSON 查询。任何人都能匿名查看已选主机的别名、采样状态、采样时间、CPU、内存、根分区和网络速率。请求只读取后台缓存。

    ```sh
    python3 admin.py public-status set --enable --host "host-id=主站" --interval 30
    curl -fsS https://ssh.example.org/status.json
    ```

多台主机可重复传入 `--host`，每次传入都替换整份名单，最多 64 台。省略时沿用上次名单，间隔范围为 15 到 3600 秒。状态为 `pending`（首次采样中）、`online` 或 `unavailable`（采样失败）。时间戳单位是秒，内存为 MiB，磁盘为 GiB，网络为 KiB/s。关闭后保留名单，三个公开路径随即返回 404。

```sh
python3 admin.py public-status get
python3 admin.py public-status set --disable
```

## 安装和升级

在本地 Linux 构建器安装 Rust musl 目标和对应 C 编译器、Docker Buildx。运行 `bash deploy/docker/build.sh <镜像标签> arm64`，也可指定 `amd64`。交叉编译时按目标设置 Cargo linker 和 CC、AR。脚本把四个静态程序放进空白基础镜像。推送私有镜像后核对平台与 SHA-256 摘要。

服务器需要 Linux、Docker Compose v2、主机上的 Python 3 和同机 HTTPS 反代。首次安装时新建权限为 0700 的 `/opt/nyoru`，放入 [compose.yaml](compose.yaml) 和 [admin.py](admin.py)。在该目录以管理员身份执行以下初始化命令一次，替换镜像摘要与域名。

```bash
umask 077
install -d -m 0700 -o 10001 -g 10001 data
cat > .env <<'CONFIG'
NYORU_IMAGE=ghcr.io/internetbugs/nyoru@sha256:<已核验摘要>
NYORU_ORIGIN=https://ssh.example.org
NYORU_CIRCLE_PORT=39465
CONFIG
docker compose config -q
docker compose pull
docker compose up -d --no-build --pull never --wait
python3 admin.py status
```

Worker 和 Daemon 使用 Linux 主机网络、只读根文件系统和 UID 10001，共享 `data`。设备圈通过 TCP 39465 建立双向 TLS 连接。要接受外部连接，需要让圈内设备能够访问该端口。Daemon 在回环 39462 提供 Agent 接口和可选的公开状态页，CLI 通过本机 IPC 管理。参考 [Caddy 配置](Caddyfile.example)，将域名解析至服务器，校验配置后重载。公网读取 `/openapi.json` 应返回 200，未认证访问 `/v1/whoami` 应返回 401。根路径返回 404。

升级前运行 `docker compose exec -T daemon nyoru sessions` 检查会话，保留旧摘要和数据备份。更换 Worker 会结束普通 SSH。更新 `.env` 后重新执行拉取和启动命令。只更换 Daemon 时指定 `--no-deps daemon`。回退使用上一个兼容的摘要，数据库降级需另行验证。
