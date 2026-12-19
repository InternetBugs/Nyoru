# 本机 SSH 测试主机

用 Python 3.11+ 和 AsyncSSH 建立真实 SSH 连接。服务器只监听 `127.0.0.1` 的随机端口。请让客户端和服务器在同一环境运行。Windows 和 WSL 可以各自启动一份。

## 安装和自测

从仓库根目录执行。以下命令使用独立虚拟环境，无需系统 SSHD。复用已安装的环境时，用该环境的 Python 直接运行最后一行自测。

Windows PowerShell

```powershell
python -I -m venv target/ssh-fixture-venv
$python = 'target/ssh-fixture-venv/Scripts/python.exe'
& $python -I -m pip --isolated install --disable-pip-version-check --no-cache-dir --only-binary=:all: -r tests/fixtures/requirements.txt
& $python -I tests/fixtures/smoke.py -v
```

WSL / Linux

```sh
venv=$(mktemp -d /tmp/nyoru-ssh-XXXXXXXX)
python3 -I -m venv "$venv"
"$venv/bin/python" -I -m pip --isolated install --disable-pip-version-check --no-cache-dir --only-binary=:all: -r tests/fixtures/requirements.txt
"$venv/bin/python" -I tests/fixtures/smoke.py -v
```

[自测脚本](smoke.py) 启动独立子进程，用 AsyncSSH 客户端检查指纹、两种认证、错误凭据、连接与对话的连续性、独立命令、重复输入、备用屏和中文。执行完会关闭测试服务器并清理临时连接文件。虚拟环境可以留给后续联调。

## 父进程接口

在仓库根目录启动，替换下面的解释器和文件路径。

```text
<venv-python> -I tests/fixtures/ssh_server.py --ready-file <private-dir>/ready.json --exit-on-stdin-close
```

1. 每次创建一个仅自己可读写的临时目录。在 Windows 上文件继承目录 ACL，WSL 请使用 `/tmp` 下的私有目录。传入尚不存在的文件名，给子进程保留 stdin 管道。
2. 等待文件出现或子进程提前退出，建议超时 10 秒。服务器监听成功后用硬链接一次发布完整的 UTF-8 JSON，已有同名文件会导致启动失败。请使用支持硬链接的文件系统，如 NTFS 或 ext4。标准输出不写凭据。
3. 读取以下字段，连接前固定本次的主机指纹。禁用本机 SSH 配置、身份代理和默认密钥回退。用密码或客户端私钥任选一种认证。
4. **文件含明文临时密码和私钥。** 读取后即可删除。不要打印、提交、上传或写进测试报告。关闭 stdin 管道可停服，等待子进程退出并清理目录。手动运行时可省略 `--exit-on-stdin-close`，用 Ctrl+C 退出。强制终止后由父进程清理残留文件。

| JSON 字段 | 值 |
|---|---|
| `host`、`port` | 字符串 `127.0.0.1` 和整数端口 |
| `username`、`password` | 随机字符串，仅本次服务存活期间有效，可重复登录测试重连 |
| `host_fingerprint`、`client_fingerprint` | OpenSSH 格式的 `SHA256:…` 指纹，无末尾填充 |
| `host_public_key`、`client_public_key` | OpenSSH 单行 Ed25519 公钥 |
| `client_private_key` | OpenSSH 未加密私钥文本，JSON 解码后含换行。主机私钥只在服务器内存中 |

## 交互约定

请求 PTY 后打开 `shell` 即启动固定对话。每到一个提示再发一行，依次为 `first\n`、`second\n`。也接受 CR 和 CRLF。默认输出如下，尖括号表示动态值。

```text
START connection=<hex> marker=<hex> pid=<number> cwd=/nyoru/fixture
PROMPT 1
ANSWER first=1 second=0
PROMPT 2
ANSWER first=1 second=1
DONE connection=<hex> marker=<hex> pid=<number> cwd=/nyoru/fixture first=1 second=1
```

同一 SSH 连接共享 `connection`，每个 shell 有独立的随机 `marker`。对照首尾两行的连接、标记、PID 和计数。`pid` 是承载对话的 Python 服务进程号，多条连接可相同。Windows 虚拟环境可能另有启动器，Rust 的 `Child::id()` 可能与服务 PID 不同。`cwd` 是模拟目录，避免暴露本地路径。

对话输出用 UTF-8 和 CRLF，接收时按行累积，SSH 数据包可能在行内拆分。成功返回 0。重复、乱序、未知回答或提前 EOF 会输出 `ERROR` 和当前计数，返回 2，不回显输入。第二个正确答案结束对话，计数只反映结束前收到的完整回答。可叠加 `--alternate-screen` 和 `--chinese`，前者在输出结束行前恢复普通屏，后者在每个提示前加一行中文。

独立 `exec` 只接受精确的 `pwd`，输出 `/nyoru/fixture\n` 并返回 0。其他命令返回 127。服务器不调用系统 Shell，不读用户 SSH 配置或密码文件。

这里仅覆盖[验收单](../../docs/acceptance.md) A03–A05 所需的测试主机行为。Worker 输入权、跨设备交接和 B09 完整画面恢复仍需独立验收。
