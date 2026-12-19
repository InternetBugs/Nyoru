"""Disposable loopback SSH endpoint. Only a scripted dialogue and a virtual pwd."""

import argparse
import asyncio
from contextlib import contextmanager, suppress
import json
import os
from pathlib import Path
import secrets
import signal
import sys
import tempfile
import threading

import asyncssh


HOST = "127.0.0.1"
CWD = "/nyoru/fixture"


class FixtureSession(asyncssh.SSHServerSession[str]):
    def __init__(self, connection: str, args: argparse.Namespace):
        self.identity = (
            f"connection={connection} marker={secrets.token_hex(12)} "
            f"pid={os.getpid()} cwd={CWD}"
        )
        self.args = args
        self.command = None
        self.counts = {"first": 0, "second": 0}
        self.line = ""
        self.after_cr = False
        self.finished = False
        self.fullscreen = False
        self.single = False

    def connection_made(self, chan: asyncssh.SSHServerChannel[str]) -> None:
        self.channel = chan

    def shell_requested(self) -> bool:
        return True

    def exec_requested(self, command: str) -> bool:
        self.command = command
        return True

    def session_started(self) -> None:
        if self.command is not None:
            self.finished = True
            if self.command == "pwd":
                self.channel.write(CWD + "\n")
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

    def data_received(self, data: str, datatype: int | None) -> None:
        # PTY Enter can be CR, LF or CRLF, even split across SSH packets.
        for char in data:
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
        if not self.finished:
            self.finish(False)
        return False


class FixtureServer(asyncssh.SSHServer):
    def __init__(self, username: str, password: str, public_key: asyncssh.SSHKey,
                 args: argparse.Namespace):
        self.username = username
        self.password = password
        self.public_key = public_key
        self.connection = secrets.token_hex(8)
        self.args = args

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

    def session_requested(self) -> FixtureSession:
        return FixtureSession(self.connection, self.args)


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


async def serve(args: argparse.Namespace) -> None:
    host_key = asyncssh.generate_private_key("ssh-ed25519")
    client_key = asyncssh.generate_private_key("ssh-ed25519")
    username = "nyoru-" + secrets.token_hex(8)
    password = secrets.token_urlsafe(24)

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
            "username": username,
            "password": password,
            "host_fingerprint": host_key.get_fingerprint("sha256"),
            "client_fingerprint": client_key.get_fingerprint("sha256"),
            "host_public_key": host_key.export_public_key().decode().strip(),
            "client_public_key": client_key.export_public_key().decode().strip(),
            "client_private_key": client_key.export_private_key().decode(),
        }):
            await stop.wait()


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--ready-file", type=Path, required=True)
    parser.add_argument("--exit-on-stdin-close", action="store_true")
    parser.add_argument("--alternate-screen", action="store_true")
    parser.add_argument("--chinese", action="store_true")
    parser.add_argument("--flood", type=int, default=0)
    try:
        asyncio.run(serve(parser.parse_args()))
    except FileExistsError:
        parser.error("ready file already exists")
