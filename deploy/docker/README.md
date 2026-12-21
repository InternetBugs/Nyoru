# Nyoru 无头节点

## 首次配对

以下命令在服务器的私有 SSH 终端执行，工作目录为 `/opt/nyoru`。主机名和地址均为示例。

1. Windows 打开「设备配对」，生成本机邀请，选一台已核对指纹的测试主机，复制邀请。若要让服务器代为登录，请选已解锁的可同步密钥或密码。本机私钥路径、ssh-agent 和交互式应答仅限本机使用。
2. 服务器运行 `python3 admin.py pair --credential`，粘贴邀请。把返回的单行 JSON 贴进桌面的「对端邀请 JSON」。核对两端设备 ID、主机 ID，在服务器确认，桌面也选择「允许同步指定凭据」并确认。仅试资料可省略 `--credential`。当前每端只支持一组配对、一个主机 ID，接收端会拒绝用第二次同步覆盖已有主机。
3. 服务器运行 `python3 admin.py receive`。在 120 秒内打开桌面的「发送资料 → 中继」，地址填服务器的数字 IP 加端口，例如 `192.0.2.10:39463`，复制服务器返回的路由和票据。勾选凭据，选择「密封后发送」，设置保管口令，发送一次。用 `python3 admin.py status` 核对接收结果。密封凭据用 `python3 admin.py unlock` 解锁。Worker 重启后需重新解锁，直接发送的临时凭据只留在内存里。
4. 桌面要连接服务器上的终端，执行 `python3 admin.py listen desktop-01 --mode operate --hours 24`，将这次的路由与票据填入桌面「连接终端 → 中继」。接收端绑定的实例 ID 是 `desktop-01`。云端 Agent 向它发起 `handoff` 后，按 `claim → observe → accept` 接手。
5. 测试反向连接时，桌面为同一台主机单独签发观察实例，在「开放终端 → 中继」填入桌面签发的实例令牌、中继地址和票据，另选一条随机路由，例如 PowerShell 的 `[guid]::NewGuid().ToString('N')`。服务器运行 `python3 admin.py check <反向路由>`，检查返回的桌面实例名及权限。两个方向必须使用不同路由。

## 接入云端 Agent

先执行 `python3 admin.py grant muse-read-01` 签发一小时的观察令牌。只把令牌存进连接器的凭据栏，认证头为 `Authorization: Bearer <实例令牌>`。按客户端支持的方式填写入口。

| 连接方式 | 地址 |
|---|---|
| 导入单文件 OpenAPI | `https://ssh.example.org/openapi.json` |
| 远程 MCP，HTTP POST，JSON 响应 | `https://ssh.example.org/mcp` |
| 手动 HTTP 工具 | `GET /v1/whoami`、`GET /v1/hosts`、`GET /v1/tasks`，写操作使用 `POST /v1/工具名` |

确认实例和主机范围后，运行 `python3 admin.py revoke muse-read-01`。需要实际操作时，使用 `python3 admin.py grant muse-run-01 --mode operate --hours 1` 签发新令牌，替换连接器凭据。此权限允许以所选 SSH 账号运行任意命令。用 `exec` 测试 `pwd`，检查 `ok`、`data.exit_code` 和 `data.stdout`。持续终端用 `open`、`observe`、`input`。操作 ID 每次新建。遇到断线或 `RESULT_UNKNOWN` 时，只用原身份调用 `operation` 查原编号。

每个实例单独撤销，例如 `python3 admin.py revoke muse-run-01`。撤销配对和撤销云端令牌分别生效。实例 ID 不可重复使用。Worker 重启后保留配对，需重新开启终端监听。每个节点同时只有一个 RPC 监听，令牌失效后若要重建监听，请先确认所有会话已经结束，再重启 Worker 并用新实例执行 `listen`。

## 安装和升级

在本地 Linux 构建器安装 Rust musl 目标和对应 C 编译器、Docker Buildx。运行 `bash deploy/docker/build.sh <镜像标签> arm64`，也可指定 `amd64`。交叉编译时按目标设置 Cargo linker 和 CC、AR。脚本把四个静态程序放进空白基础镜像。推送私有镜像后核对平台与 SHA-256 摘要。

服务器需要 Linux、Docker Compose v2、主机上的 Python 3 和同机 HTTPS 反代。首次安装时新建权限为 0700 的 `/opt/nyoru`，放入 [compose.yaml](compose.yaml) 和 [admin.py](admin.py)。在该目录以管理员身份执行以下初始化命令一次，替换镜像摘要与域名。

```bash
umask 077
install -d -m 0700 -o 10001 -g 10001 data
openssl rand -hex 32 > relay.token
chown 10001:10001 relay.token
chmod 0400 relay.token
cat > .env <<'CONFIG'
NYORU_IMAGE=ghcr.io/internetbugs/nyoru@sha256:<已核验摘要>
NYORU_ORIGIN=https://ssh.example.org
NYORU_RELAY_LISTEN=0.0.0.0:39463
CONFIG
docker compose config -q
docker compose pull
docker compose up -d --no-build --pull never --wait
python3 admin.py status
```

三个服务使用 Linux 主机网络、只读根文件系统、UID 10001 和独立进程。Worker 和 Daemon 共享 `data`。中继只挂载票据，默认只监听回环。上述配置显式开放 TCP 39463。设备使用 NYR2 和双向 TLS。Daemon 只在回环 39462 提供 Agent 接口，CLI 通过本机 IPC 管理。参考 [Caddy 配置](Caddyfile.example)，将域名解析至服务器，校验配置后重载。公网读取 `/openapi.json` 应返回 200，未认证访问 `/v1/whoami` 应返回 401。根路径返回 404。

升级前运行 `docker compose exec -T daemon nyoru sessions` 检查会话，保留旧摘要和数据备份。更换 Worker 会结束普通 SSH。更新 `.env` 后重新执行拉取和启动命令。只更换 Daemon 时指定 `--no-deps daemon`。回退使用上一个兼容的摘要，数据库降级需另行验证。
