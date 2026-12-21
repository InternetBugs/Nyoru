"""Disposable loopback SSH endpoint. Only a scripted dialogue and a virtual pwd."""

import argparse
import asyncio
from contextlib import contextmanager, suppress
import inspect
import json
import os
from pathlib import Path
import secrets
import signal
import subprocess
import sys
import tempfile
import threading

import asyncssh


HOST = "127.0.0.1"
CWD = "/nyoru/fixture"
# 每个 shell 会话一个 keeper 子进程；进程退出时统一回收，避免孤儿滞留。
KEEPERS: list[subprocess.Popen] = []
# Q34 辅助程序假数据：与 tests/integration/helper.py 的断言保持一致。
HELPER_SAMPLE = (
    '{"type":"helper","cpu_percent":11.5,'
    '"mem":{"total":16384,"used":4096},'
    '"disks":[{"mount":"/","total":50.0,"free":25.0},'
    '{"mount":"/data","total":200.0,"free":150.5}],'
    '"procs":[{"pid":3,"name":"sleeper","cpu_percent":0.5},'
    '{"pid":1,"name":"init","cpu_percent":5.5},'
    '{"pid":2,"name":"worker","cpu_percent":2.5}]}')




def reap_keepers() -> None:
    for keeper in KEEPERS:
        with suppress(Exception):
            keeper.terminate()
    KEEPERS.clear()


class TextChannel:
    """Encode str writes onto the raw binary session channel."""

    def __init__(self, chan: asyncssh.SSHServerChannel):
        self.chan = chan

    def write(self, data: str | bytes) -> None:
        self.chan.write(data.encode() if isinstance(data, str) else data)

    def write_stderr(self, data: str | bytes) -> None:
        self.chan.write_stderr(data.encode() if isinstance(data, str) else data)

    def __getattr__(self, name: str):
        return getattr(self.chan, name)


class QuietLogger:
    """Satisfy the SFTP handler's logger calls without any output."""

    def get_child(self, name: str) -> "QuietLogger":
        return self

    def __getattr__(self, name: str):
        return lambda *args, **kwargs: None


class SftpPacketReader:
    """Feed raw channel bytes to the SFTP handler's readexactly protocol."""

    def __init__(self):
        self.logger = QuietLogger()
        self._buffer = bytearray()
        self._waiter = None
        self._eof = False

    def feed(self, data: bytes) -> None:
        self._buffer += data
        self._wake()

    def close(self) -> None:
        self._eof = True
        self._wake()

    def _wake(self) -> None:
        if self._waiter is not None and not self._waiter.done():
            self._waiter.set_result(None)

    def get_extra_info(self, name: str, default=None):
        return default

    async def readexactly(self, count: int) -> bytes:
        while len(self._buffer) < count:
            if self._eof:
                raise EOFError
            self._waiter = asyncio.get_running_loop().create_future()
            try:
                await self._waiter
            finally:
                self._waiter = None
        result = bytes(self._buffer[:count])
        del self._buffer[:count]
        return result


class SftpChannelWriter:
    """Write SFTP handler output straight to the raw session channel."""

    def __init__(self, chan: asyncssh.SSHServerChannel):
        self.channel = chan

    def write(self, data: bytes) -> None:
        self.channel.write(data)

    async def drain(self) -> None:
        pass

    def close(self) -> None:
        self.channel.close()

    def write_eof(self) -> None:
        self.channel.write_eof()


class FixtureSession(asyncssh.SSHServerSession[bytes]):
    def __init__(self, connection: str, args: argparse.Namespace):
        # 每个 shell 会话挂一个专属 keeper 子进程：identity 报子进程 pid，
        # 让集成测试能区分同一 fixture 下的独立会话进程。
        # cwd 离开临时运行目录：即使孤儿化也不阻塞测试目录的清理。
        self.keeper = subprocess.Popen(
            [sys.executable, "-I", "-c", "import time; time.sleep(3600)"],
            stdin=subprocess.DEVNULL,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
            cwd=str(Path(sys.executable).resolve().parent),
        )
        KEEPERS.append(self.keeper)
        self.identity = (
            f"connection={connection} marker={secrets.token_hex(12)} "
            f"pid={self.keeper.pid} cwd={CWD}"
        )
        self.args = args
        self.command = None
        self.counts = {"first": 0, "second": 0}
        self.line = ""
        self.after_cr = False
        self.finished = False
        self.fullscreen = False
        self.single = False
        self.sftp = None

    def connection_made(self, chan: asyncssh.SSHServerChannel) -> None:
        self.raw = chan
        self.channel = TextChannel(chan)

    def shell_requested(self) -> bool:
        return True

    def exec_requested(self, command: str) -> bool:
        self.command = command
        return True

    def subsystem_requested(self, name: str) -> bool:
        if name != "sftp":
            return False
        self.sftp = SftpPacketReader()
        writer = SftpChannelWriter(self.raw)
        server = FixtureSFTP(self.raw, self.args)
        handler = asyncssh.sftp.SFTPServerHandler(server, self.sftp, writer, 3)
        asyncio.get_running_loop().create_task(handler.run())
        return True

    def session_started(self) -> None:
        if self.sftp is not None:
            return
        if self.command is not None:
            self.finished = True
            if self.command == "pwd":
                self.channel.write(CWD + "\n")
                self.channel.exit(0)
            elif "nyoru-resources" in self.command:
                if getattr(self.args, "garbage_resources", False):
                    self.channel.write("resources? total chaos\n")
                else:
                    self.channel.write(
                        "cpu_percent=7.5 mem_used_mb=2048 mem_total_mb=8192 "
                        "disk_used_gb=42.5 disk_total_gb=100.0 "
                        "net_rx_kb=12.5 net_tx_kb=3.25\n")
                self.channel.exit(0)
            elif "nyoru helper --once" in self.command:
                # Q34 可选辅助程序探测：回固定假数据，让 extended 端到端可测。
                # 故意把进程顺序打乱，engine 必须按占用降序返回。garbage
                # fixture 模拟目标机未装辅助程序：探测失败，extended 省略。
                if getattr(self.args, "garbage_resources", False):
                    self.channel.write_stderr("nyoru: not installed\n")
                    self.channel.exit(127)
                else:
                    self.channel.write(HELPER_SAMPLE + "\n")
                    self.channel.exit(0)
            else:
                self.channel.write_stderr("unsupported command\n")
                self.channel.exit(127)
            return

        flood = getattr(self.args, "flood", 0)
        if self.args.alternate_screen and not flood:
            self.fullscreen = True
            self.channel.write("\x1b[?1049h\x1b[2J\x1b[H")
        self.channel.write(f"START {self.identity}\r\n")
        if flood:
            self.channel.write("".join(f"LOG {i:05d}\r\n" for i in range(flood)))
            if self.args.alternate_screen:
                self.single = True
                self.enter_fullscreen()
                return
        self.prompt(1)

    def prompt(self, number: int) -> None:
        if self.args.chinese:
            self.channel.write(f"等待第 {number} 次回答\r\n")
        self.channel.write(f"PROMPT {number}\r\n")

    def enter_fullscreen(self) -> None:
        self.fullscreen = True
        self.channel.write("\x1b[?1049h\x1b[2J\x1b[H")
        if self.args.chinese:
            self.channel.write("全屏中文界面\r\n等待输入 first 继续 > ")
        else:
            self.channel.write("FULLSCREEN\r\nType first to continue > ")

    def summary(self) -> str:
        return f"first={self.counts['first']} second={self.counts['second']}"

    def finish(self, ok: bool) -> None:
        self.finished = True
        self._retire_keeper()
        if self.fullscreen:
            self.channel.write("\x1b[?1049l")
        result = "DONE" if ok else "ERROR"
        self.channel.write(f"{result} {self.identity} {self.summary()}\r\n")
        if self.single:
            self.channel.write("\x1b[3;9H")
        self.channel.exit(0 if ok else 2)

    def answer(self, line: str) -> None:
        if self.single:
            self.finish(line == "first")
            return
        expected = "second" if self.counts["first"] else "first"
        if line in self.counts:
            self.counts[line] += 1
            self.channel.write(f"ANSWER {self.summary()}\r\n")
        if line != expected:
            self.finish(False)
        elif expected == "second":
            self.finish(True)
        else:
            self.prompt(2)

    def data_received(self, data: bytes, datatype: int | None) -> None:
        if self.sftp is not None:
            self.sftp.feed(data)
            return
        # PTY Enter can be CR, LF or CRLF, even split across SSH packets.
        for char in data.decode("utf-8", "replace"):
            if self.finished:
                return
            if self.after_cr and char == "\n":
                self.after_cr = False
                continue
            self.after_cr = char == "\r"
            if char in "\r\n":
                self.answer(self.line)
                self.line = ""
            elif len(self.line) >= len("second"):
                self.finish(False)
            else:
                self.line += char

    def eof_received(self) -> bool:
        if self.sftp is not None:
            self.sftp.close()
            return True
        if not self.finished:
            self.finish(False)
        return False

    def connection_lost(self, exc: Exception | None) -> None:
        # 通道异常断开时 finish 不会执行，这里兜底回收 keeper。
        self._retire_keeper()

    def _retire_keeper(self) -> None:
        if self.keeper is not None:
            with suppress(ProcessLookupError):
                self.keeper.terminate()
            with suppress(ValueError):
                KEEPERS.remove(self.keeper)
            self.keeper = None


class FixtureSFTP(asyncssh.SFTPServer):
    """Real SFTP filesystem rooted in a disposable directory."""

    def __init__(self, chan, args: argparse.Namespace):
        super().__init__(chan, chroot=str(args.sftp_root))
        self.args = args

    def write(self, file_obj, offset: int, data: bytes):
        if self.args.sftp_write_delay:
            return self._delayed_write(file_obj, offset, data)
        return super().write(file_obj, offset, data)

    async def _delayed_write(self, file_obj, offset: int, data: bytes):
        await asyncio.sleep(self.args.sftp_write_delay)
        result = super().write(file_obj, offset, data)
        if inspect.isawaitable(result):
            result = await result
        return result


class FixtureServer(asyncssh.SSHServer):
    def __init__(self, username: str, password: str, public_key: asyncssh.SSHKey,
                 args: argparse.Namespace):
        self.username = username
        self.password = password
        self.public_key = public_key
        self.connection = secrets.token_hex(8)
        self.args = args
        self.ssh = None

    def password_auth_supported(self) -> bool:
        return True

    def validate_password(self, username: str, password: str) -> bool:
        return username == self.username and secrets.compare_digest(
            password.encode(), self.password.encode()
        )

    def public_key_auth_supported(self) -> bool:
        return True

    def validate_public_key(self, username: str, key: asyncssh.SSHKey) -> bool:
        return username == self.username and key == self.public_key

    def validate_ca_key(self, username: str, key: asyncssh.SSHKey) -> bool:
        return self.validate_public_key(username, key)

    def connection_made(self, conn: asyncssh.SSHServerConnection) -> None:
        self.ssh = conn

    def session_requested(self):
        # A binary channel so the SFTP subsystem can carry raw packets while
        # the scripted PTY dialogue keeps writing text through the proxy.
        chan = self.ssh.create_server_channel(None)
        return chan, FixtureSession(self.connection, self.args)

    def connection_requested(self, dest_host: str, dest_port: int,
                             orig_host: str, orig_port: int) -> bool:
        # 跳板链测试：放行 direct-tcpip，把连接原样转往请求的目标。
        return True

    def server_requested(self, listen_host: str, listen_port: int) -> bool:
        # 反向转发（-R）测试：放行 tcpip-forward 全局请求，在 fixture
        # 进程内监听；listen_port 为 0 时由 asyncssh 分配临时端口。
        return True


@contextmanager
def publish(path: Path, values: dict):
    # A hard link publishes the completed file atomically and never overwrites.
    fd, name = tempfile.mkstemp(dir=path.parent)
    staging = Path(name)
    try:
        with os.fdopen(fd, "wb") as tmp:
            tmp.write(json.dumps(values).encode("utf-8"))
        identity = staging.stat()
        os.link(staging, path)
    finally:
        staging.unlink(missing_ok=True)
    try:
        yield
    finally:
        with suppress(FileNotFoundError):
            if os.path.samestat(identity, path.lstat()):
                path.unlink()


def seed_sftp_root() -> Path:
    # The SFTP chroot lives inside the run's temporary directory.
    root = Path(tempfile.mkdtemp(prefix="nyoru-sftp-"))
    (root / "hello.txt").write_bytes(b"Hello from the fixture\n")
    (root / "中文.txt").write_bytes("你好，Nyoru SFTP 测试。\n".encode())
    nested = root / "sub"
    nested.mkdir()
    (nested / "nested.txt").write_bytes(b"nested file\n")
    return root


async def serve(args: argparse.Namespace) -> None:
    host_key = asyncssh.generate_private_key("ssh-ed25519")
    client_key = asyncssh.generate_private_key("ssh-ed25519")
    username = "nyoru-" + secrets.token_hex(8)
    password = secrets.token_urlsafe(24)
    args.sftp_root = seed_sftp_root()

    def server_factory() -> FixtureServer:
        return FixtureServer(username, password, client_key.convert_to_public(), args)

    stop = asyncio.Event()
    loop = asyncio.get_running_loop()

    def stop_on_eof() -> None:
        with suppress(OSError):
            while os.read(sys.stdin.fileno(), 4096):
                pass
        loop.call_soon_threadsafe(stop.set)

    for sig in (signal.SIGINT, signal.SIGTERM):
        signal.signal(sig, lambda *_: loop.call_soon_threadsafe(stop.set))
    if args.exit_on_stdin_close:
        threading.Thread(target=stop_on_eof, daemon=True).start()

    async def echo(reader: asyncio.StreamReader, writer: asyncio.StreamWriter) -> None:
        # 转发数据往返一致性测试用的本地回声端口。
        while chunk := await reader.read(4096):
            writer.write(chunk)
            await writer.drain()
        writer.close()

    echo_listener = await asyncio.start_server(echo, HOST, 0)
    async with asyncssh.listen(
        HOST, 0, config=None, server_factory=server_factory,
        server_host_keys=[host_key], authorized_client_keys=None,
        host_based_auth=False, kbdint_auth=False, agent_forwarding=False,
        gss_host=None, gss_auth=False, gss_kex=False, x11_forwarding=False,
        line_editor=False, login_timeout=15, accept_env=None, rdns_lookup=False,
    ) as listener:
        with publish(args.ready_file, {
            "host": HOST,
            "port": listener.get_port(),
            "echo_port": echo_listener.sockets[0].getsockname()[1],
            "username": username,
            "sftp_root": str(args.sftp_root),
            "password": password,
            "host_fingerprint": host_key.get_fingerprint("sha256"),
            "client_fingerprint": client_key.get_fingerprint("sha256"),
            "host_public_key": host_key.export_public_key().decode().strip(),
            "client_public_key": client_key.export_public_key().decode().strip(),
            "client_private_key": client_key.export_private_key().decode(),
        }):
            await stop.wait()
    echo_listener.close()
    await echo_listener.wait_closed()
    reap_keepers()


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--ready-file", type=Path, required=True)
    parser.add_argument("--exit-on-stdin-close", action="store_true")
    parser.add_argument("--alternate-screen", action="store_true")
    parser.add_argument("--chinese", action="store_true")
    parser.add_argument("--flood", type=int, default=0)
    parser.add_argument("--sftp-write-delay", type=float, default=0.0)
    parser.add_argument("--garbage-resources", action="store_true")
    try:
        asyncio.run(serve(parser.parse_args()))
    except FileExistsError:
        parser.error("ready file already exists")
