# 本机 SSH 交接验收

[e2e.py](e2e.py) 启动独立的 [SSH 夹具](../fixtures/README.md)、Worker、Daemon 和 MCP 适配器。HTTP 客户端模拟 Muse，CLI 使用本地 owner 身份，MCP 客户端模拟 Codex。测试实际经过 SSH、HTTP、CLI 和 MCP stdio。真实 Muse、Codex 宿主和跨设备同步需另行验收。

## 运行

使用安装了夹具依赖的 Python 3.11+ 虚拟环境。将本平台的 `nyoru`、`nyoru-worker`、`nyorud` 放在同一构建目录。脚本默认查找仓库的 `target/debug`，Windows 会自动加 `.exe`。脚本不会自行编译或安装依赖。

在仓库根目录执行。Windows PowerShell 使用以下命令。

```powershell
target/ssh-fixture-venv/Scripts/python.exe -I tests/integration/e2e.py
```

在 WSL / Linux 中沿用夹具说明中的 `$venv`。下面示例指定了构建目录，并改用本次临时密码。默认认证方式为临时 Ed25519 私钥。

```sh
"$venv/bin/python" -I tests/integration/e2e.py --bin-dir target/debug --auth password
```

每次运行创建私有临时目录，Unix 使用 0700，Windows 继承用户临时目录 ACL。SSH 和 HTTP 只连接 `127.0.0.1` 的临时端口。子进程只接收本次的目录和身份，凭据不会作为命令行参数传递。控制台只输出固定检查结果，不转发子进程日志、响应正文或终端内容。退出码 0 表示所有检查和清理完成。失败后会关闭本次启动的进程，强制结束脚本可能遗留临时目录和进程。

## 检查内容

- 先把 `probe` 的主机指纹与夹具独立提供的值比较，再添加主机、发放两个实例授权。MCP 完成初始化和工具发现，检查没有暴露本人专用工具。
- Muse 通过 HTTP 打开 PTY。本人通过 `nyoru rpc --stdin` 接管，检查旧代输入被拒。首答成功后只对这条已确认的请求复用原 `request_id`，验证返回值相同且首答只出现一次。写入超时或返回 `RESULT_UNKNOWN` 时停止，不重发。
- 第二个提示出现后重启 Daemon，保留原 Worker 和 MCP 进程。使用新的 HTTP 地址执行独立的 `pwd`，验证模拟目录和退出码。本人发起交接，旧代随即失效。
- Codex 从任务收件箱领取会话。未读屏不能确认，未确认不能输入，旧 `seq` 不能用于确认。读取并确认当前画面后才可回答第二题。核对会话 ID、连接标记、程序标记、PID、目录、控制权代次、画面序号和两次计数。
- Codex 提交主机记忆，本人审批，Muse 复查。依次撤销两个实例，用原有 HTTP 和 MCP 身份检查访问被拒，同时验证未撤销身份仍可读取。

以上覆盖[验收单](../../docs/acceptance.md) A03–A07、B01、B02 的本机部分。重复请求检查使用已收到确认的操作，未模拟丢包。独立 `exec` 可新建连接，持续 PTY 必须保持同一条连接。

另用相同命令运行 [lost_reply.py](lost_reply.py) 验收 B02。测试先在两条 HTTP 连接上分别暂扣重复请求和另一条旧代输入的最后一个字节。首答到达 SSH 后，丢弃原连接的回包，只用原实例查询收据。等本人接管再放行两条已在途的请求，检查旧收据、旧代拒绝和最终两次计数。全程不因丢失回包而重新发送按键。

## 本轮增量检查

系统密钥库在 Windows 桌面会话使用以下命令。它使用随机主机 ID、隔离 Worker 目录和测试 SSH 夹具。平台没有可用密钥库时输出 `BLOCK` 并保持主机锁定。

```powershell
cmd.exe /d /c "target\ssh-fixture-venv\Scripts\python.exe -I -B tests\integration\keychain.py"
```

大文件分块传输使用以下命令。它验证 5 MiB 乱序上传、状态查询、下载端校验、取消清理和路径逃逸拒绝。分块写入未知时不重试，恢复依靠 `file_transfer_status` 返回的确认范围。

```powershell
cmd.exe /d /c "target\ssh-fixture-venv\Scripts\python.exe -I -B tests\integration\large_transfer.py"
```

中继的加密字节转发由 `cargo test -p nyoru-mesh` 覆盖。该测试使用回环 RelayServer，不能作为公网、NAT 穿透或跨操作系统网络验收证据。

## 公网中继联动（手动启用）

[public_relay.py](public_relay.py) 适用于已按 [Linux 部署说明](../../deploy/linux/README.md) 安装 NYR2 的测试机。运行前核对 SSH 主机指纹并写入本机已知主机列表。需要能通过密钥以 root 登录，允许 SSH 回环反向转发，并设置环境变量 `NYORU_TEST_IP`、`NYORU_TEST_IDENTITY` 和 `NYORU_TEST_BIN`，分别指向已授权的公网 IPv4、SSH 身份文件路径和本机程序目录。

```powershell
target/ssh-fixture-venv/Scripts/python.exe -I -B tests/integration/public_relay.py --server $env:NYORU_TEST_IP --identity $env:NYORU_TEST_IDENTITY --bin-dir $env:NYORU_TEST_BIN
```

脚本从已验证的 SSH 管道读取中继票据，以 nyoru 用户启动临时 Worker 和 Daemon，使用独立数据目录。反向转发只供 Linux 端访问 Windows 的临时 SSH 夹具。同步、授权范围内的 RPC 和撤销验证走公网中继。两端不导入管理服务器的 SSH 私钥。测试结束后回收进程、目录和转发。

### Docker 首次部署验收

在[无头节点](../../deploy/docker/README.md)完成镜像拉取、DNS 和反代配置后，正式 Worker 和 Daemon 首次启动前执行。测试项目独占回环端口 39462，要求中继使用 TCP 39463。先在服务器 `/opt/nyoru` 建立空的隔离工作区。

```bash
install -d -m 0700 -o 10001 -g 10001 check-data
cat > check.yaml <<'YAML'
services:
  worker:
    volumes: ["./check-data:/var/lib/nyoru"]
  daemon:
    volumes: ["./check-data:/var/lib/nyoru"]
YAML
docker compose up -d --no-build relay
docker compose -p nyoru-check-first -f compose.yaml -f check.yaml up -d --no-build --wait worker daemon
```

在 Windows 运行下列命令，域名换成已签发可信证书、解析到测试 IP 的主机名。可用 `SSL_CERT_FILE` 指定受信任的 CA 证书包。

```powershell
target/ssh-fixture-venv/Scripts/python.exe -I -B tests/integration/public_relay.py --server $env:NYORU_TEST_IP --identity $env:NYORU_TEST_IDENTITY --bin-dir $env:NYORU_TEST_BIN --docker-lab nyoru-check-first --connector-host ssh.example.org
```

两个节点通过不同路由同时调用对方。随后用 HTTPS 执行一次 `pwd`，用远程 MCP 打开 SSH 并交给配对客户端，核对原进程、旧代拒绝和独立撤销。脚本只接受挂载 `/opt/nyoru/check-data` 的测试容器。结束后在服务器执行 `docker compose -p nyoru-check-first -f compose.yaml -f check.yaml down`，核对并移除本次的 `check-data` 和 `check.yaml`。按部署文档启动正式服务，检查 `admin.py status`。
