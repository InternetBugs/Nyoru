"""Jump chain and local port forwarding acceptance test. Fixed diagnostics only."""

import argparse
import asyncio
from contextlib import AsyncExitStack, suppress
import json
import os
from pathlib import Path
import re
import socket
import sys
import tempfile
from uuid import uuid4


ROOT = Path(__file__).resolve().parents[2]
FIXTURE = ROOT / "tests/fixtures/ssh_server.py"
PIPE, NULL = asyncio.subprocess.PIPE, asyncio.subprocess.DEVNULL
WAIT = 15
LIMIT = 16 * 1024 * 1024
LOOPBACK = "127.0.0.1"
WRITES = {"add_host", "set_host_jump", "forward_add", "forward_remove",
          "reverse_add", "reverse_remove", "lock", "unlock", "open", "grant"}


class Failure(Exception):
    """Only use messages defined in this script. Never include a service response."""


def check(condition, message):
    if not condition:
        raise Failure(message)


def encode(body):
    return json.dumps(body, separators=(",", ":")).encode("utf-8")


async def rpc(send, op, *, denied=(), **args):
    if op in WRITES and "request_id" not in args:
        args["request_id"] = str(uuid4())
    async with asyncio.timeout(WAIT):
        reply = await send({"op": op, **args})
    if reply.get("code") == "RESULT_UNKNOWN":
        raise Failure(f"{op} RESULT_UNKNOWN, stopped without retry")
    if denied:
        check(reply.get("ok") is False and reply.get("code") in denied,
              f"{op} expected explicit denial ({'/'.join(sorted(denied))})")
        return
    check(reply.get("ok") is True and "data" in reply, f"{op} did not succeed")
    return reply["data"]


async def stop(child):
    if child.returncode is not None:
        return
    if child.stdin:
        child.stdin.close()  # The fixture supports EOF shutdown.
    else:
        with suppress(ProcessLookupError):
            child.terminate()
    try:
        await asyncio.wait_for(child.wait(), 4)
    except TimeoutError:
        with suppress(ProcessLookupError):
            child.kill()
        await asyncio.wait_for(child.wait(), 4)


async def ready(child, path):
    async with asyncio.timeout(WAIT):
        while True:
            check(child.returncode is None, "service exited before readiness")
            if path.exists():
                text = path.read_text(encoding="utf-8").strip()
                if text:
                    path.unlink()
                    return text
            await asyncio.sleep(0.04)


class Runtime:
    def __init__(self, base, binaries, stack):
        self.base = base
        self.home = base / "runtime"
        self.home.mkdir(mode=0o700)
        self.stack = stack
        self.binaries = binaries
        self.env = {k: os.environ[k] for k in ("PATH", "SYSTEMROOT", "WINDIR", "LANG")
                    if k in os.environ}
        for key in ("HOME", "USERPROFILE", "LOCALAPPDATA", "TEMP", "TMP", "TMPDIR"):
            self.env[key] = str(base)

    async def spawn(self, name, *args, token=None, stdin=NULL, stdout=NULL):
        env = self.env.copy()
        if token is not None:
            env["NYORU_TOKEN"] = token
        command = ([sys.executable, "-I", FIXTURE] if name == "fixture" else
                   [self.binaries[name], "--data-dir", self.home])
        return await asyncio.create_subprocess_exec(
            *command, *args, env=env, cwd=self.base, stdin=stdin, stdout=stdout,
            stderr=NULL, limit=LIMIT,
        )

    async def service(self, *args, **kwargs):
        child = await self.spawn(*args, **kwargs)
        self.stack.push_async_callback(stop, child)
        return child

    async def fixture(self, name):
        path = self.base / f"{name}.json"
        server = await self.service("fixture", "--ready-file", path, "--exit-on-stdin-close",
                                    stdin=PIPE)
        values = json.loads(await ready(server, path))
        check(values["host"] == LOOPBACK and type(values["port"]) is int
              and 0 < values["port"] <= 65535 and type(values["echo_port"]) is int,
              "invalid fixture endpoint")
        return values

    async def start_worker(self):
        self.worker = await self.service("nyoru-worker")
        paths = ("worker.lock", "endpoint.key") if os.name == "nt" else ("worker.sock",)
        async with asyncio.timeout(WAIT):
            while not all((self.home / name).exists() for name in paths):
                check(self.worker.returncode is None, "worker exited before IPC startup")
                await asyncio.sleep(0.04)

    async def start_daemon(self):
        path = self.base / "web.ready"
        self.daemon = await self.service("nyorud", "--web", f"{LOOPBACK}:0", "--web-ready", path)
        url = await ready(self.daemon, path)
        check(re.fullmatch(r"http://127\.0\.0\.1:[1-9][0-9]{0,4}/?", url), "invalid daemon endpoint")
        # The CLI reaches the worker through the daemon; poll status until ready.
        async with asyncio.timeout(WAIT):
            while True:
                check(self.worker.returncode is None and self.daemon.returncode is None,
                      "worker or daemon exited during startup")
                status = await self.owner({"op": "status"})
                check(status.get("code") != "RESULT_UNKNOWN", "status RESULT_UNKNOWN")
                if status.get("ok") is True:
                    return
                await asyncio.sleep(0.05)

    async def cli(self, body, token=None):
        child = await self.spawn("nyoru", "rpc", "--stdin", token=token,
                                 stdin=PIPE, stdout=PIPE)
        try:
            raw, _ = await child.communicate(encode(body))
        finally:
            await stop(child)
        reply = json.loads(raw)
        check((child.returncode == 0) == (reply.get("ok") is True), "CLI exit status mismatch")
        return reply

    async def owner(self, body):
        return await self.cli(body)

    async def agent(self, body):
        return await self.cli(body, token=self.agent_token)


def add_host(run, fixture, name, jump=None):
    auth = {"kind": "key", "pem": fixture["client_private_key"]}
    args = dict(name=name, host=LOOPBACK, port=fixture["port"],
                username=fixture["username"], fingerprint=fixture["host_fingerprint"],
                auth=auth)
    if jump is not None:
        args["jump"] = jump
    return rpc(run.owner, "add_host", **args)


async def observe(send, sid, until):
    async with asyncio.timeout(WAIT):
        while True:
            state = await rpc(send, "observe", session_id=sid)
            check(state["session_id"] == sid, "observe returned another session")
            if until in state["screen"]:
                return state
            check(state["status"] == "live", "fixture ended before expected output")
            await asyncio.sleep(0.06)


def identity_of(state):
    # Same dialogue shape as the handoff test: a real fixture session reports
    # its connection id, marker, keeper pid and the virtual cwd.
    screen = "".join(state["screen"].split())
    match = re.match(r"START(connection=[0-9a-f]{16}marker=[0-9a-f]{24}"
                     r"pid=[1-9][0-9]*cwd=/nyoru/fixture)PROMPT1", screen)
    check(match, "no real fixture session identity on the chain-connected terminal")
    return match[1]


async def echo_roundtrip(port, payload=b"nyoru-forward-roundtrip"):
    reader, writer = await asyncio.open_connection(LOOPBACK, port)
    try:
        writer.write(payload)
        await writer.drain()
        got = await asyncio.wait_for(reader.readexactly(len(payload)), WAIT)
    finally:
        writer.close()
    check(got == payload, "forwarded data roundtrip mismatch")


async def local_echo(reader, writer):
    # In-process receiver for the reverse (-R) tunnel: echo bytes back so the
    # roundtrip proves the fixture-side listener lands on this machine.
    while chunk := await reader.read(4096):
        writer.write(chunk)
        await writer.drain()
    writer.close()


def free_port():
    probe = socket.socket()
    with probe:
        probe.bind((LOOPBACK, 0))
        return probe.getsockname()[1]


async def run_test(options):
    suffix = ".exe" if os.name == "nt" else ""
    binaries = {}
    for name in ("nyoru", "nyoru-worker", "nyorud"):
        path = options.bin_dir.resolve() / (name + suffix)
        check(path.is_file() and os.access(path, os.X_OK), f"missing executable {name} in --bin-dir")
        binaries[name] = path
    with tempfile.TemporaryDirectory(prefix="nyoru-forward-") as temp:
        async with AsyncExitStack() as stack:
            run = Runtime(Path(temp).resolve(), binaries, stack)
            first = await run.fixture("fixture1")
            second = await run.fixture("fixture2")
            await run.start_worker()
            await run.start_daemon()

            # Two hosts: the first is the jump host, the second is reached through it.
            probe1 = await rpc(run.owner, "probe", host=LOOPBACK, port=first["port"])
            check(probe1["fingerprint"] == first["host_fingerprint"], "direct probe mismatch")
            host1 = await add_host(run, first, "jump-host")
            host2 = await add_host(run, second, "target", jump=[host1["id"]])

            # probe along the chain returns the target fingerprint and the real path.
            probed = await rpc(run.owner, "probe", host=LOOPBACK, port=second["port"],
                               jump=[host1["id"]])
            check(probed["fingerprint"] == second["host_fingerprint"],
                  "chained probe fingerprint mismatch")
            check([p["port"] for p in probed["path"]] == [first["port"], second["port"]],
                  "chained probe path mismatch")

            # A real terminal through the jump chain: PROMPT 1 with a fixture identity.
            opened = await rpc(run.owner, "open", host_id=host2["id"])
            sid = opened["session_id"]
            first_screen = await observe(run.owner, sid, "PROMPT 1")
            check(identity_of(first_screen), "chain terminal lacks a real session identity")
            print("PASS  Chained probe, target open through jump host, real PTY identity")

            # Jump graph integrity: cycles, self references and missing members.
            await rpc(run.owner, "set_host_jump", host_id=host1["id"], jump=[host2["id"]],
                      denied={"JUMP_CYCLE"})
            await rpc(run.owner, "set_host_jump", host_id=host1["id"], jump=[host1["id"]],
                      denied={"JUMP_CYCLE"})
            await rpc(run.owner, "set_host_jump", host_id=host2["id"], jump=[host2["id"]],
                      denied={"JUMP_CYCLE"})
            await rpc(run.owner, "set_host_jump", host_id=host2["id"], jump=["missing-host"],
                      denied={"INVALID_ARGUMENT"})
            # Editing an existing host's chain succeeds and round-trips.
            cleared = await rpc(run.owner, "set_host_jump", host_id=host2["id"], jump=[])
            check(cleared.get("jump") == [], "cleared jump chain did not round-trip")
            restored = await rpc(run.owner, "set_host_jump", host_id=host2["id"],
                                 jump=[host1["id"]])
            check(restored.get("jump") == [host1["id"]], "restored jump chain did not round-trip")

            # A locked jump host is not usable: the chain requires unlocked hops.
            await rpc(run.owner, "lock", host_id=host1["id"])
            await rpc(run.owner, "open", host_id=host2["id"], cols=100, rows=30,
                      denied={"CREDENTIAL_REQUIRED"})
            await rpc(run.owner, "unlock", host_id=host1["id"],
                      auth={"kind": "key", "pem": first["client_private_key"]},
                      fingerprint=first["host_fingerprint"])
            print("PASS  Cycle, self reference, missing member and locked hop rejected")

            # Local port forwarding through the chain: fixture 2's echo service.
            forward = await rpc(run.owner, "forward_add", host_id=host2["id"],
                                target_host=LOOPBACK, target_port=second["echo_port"])
            listen = forward["listen_port"]
            check(type(forward["id"]) is str and type(listen) is int
                  and 0 < listen <= 65535, "invalid forward listen port")
            await echo_roundtrip(listen)

            listed = await rpc(run.owner, "forward_list", host_id=host2["id"])
            check(len(listed["forwards"]) == 1, "forward list mismatch")
            entry = listed["forwards"][0]
            check(entry["id"] == forward["id"] and entry["listen_port"] == listen
                  and entry["live"] is True
                  and entry["target_port"] == second["echo_port"], "forward entry mismatch")
            print("PASS  Forward added, data roundtrip consistent, list shows live entry")

            # Removal tears down the listener; a new connection is refused.
            removed = await rpc(run.owner, "forward_remove", id=forward["id"])
            check(removed["removed"] is True, "forward removal not confirmed")
            try:
                await echo_roundtrip(listen)
            except (ConnectionRefusedError, OSError):
                pass
            else:
                raise Failure("listener still accepts after forward_remove")
            await rpc(run.owner, "forward_remove", id=forward["id"], denied={"NOT_FOUND"})
            print("PASS  Forward removed, listener refuses, stale removal rejected")

            # Reverse (-R) forwarding through the chain: the fixture listens on a
            # remote port and tunnels incoming connections back to this machine.
            remote_port = free_port()
            echo_server = await asyncio.start_server(local_echo, LOOPBACK, 0)
            local_port = echo_server.sockets[0].getsockname()[1]
            try:
                reverse = await rpc(run.owner, "reverse_add", host_id=host2["id"],
                                    remote_port=remote_port, local_port=local_port)
                check(type(reverse["id"]) is str and reverse["remote_port"] == remote_port
                      and reverse["local_port"] == local_port,
                      "invalid reverse_add response")
                await echo_roundtrip(remote_port, b"nyoru-reverse-roundtrip")

                listed = await rpc(run.owner, "reverse_list", host_id=host2["id"])
                check(len(listed["items"]) == 1, "reverse list mismatch")
                item = listed["items"][0]
                check(item["id"] == reverse["id"] and item["host_id"] == host2["id"]
                      and item["remote_port"] == remote_port
                      and item["local_port"] == local_port
                      and type(item["created"]) is int
                      and item["live"] is True, "reverse entry mismatch")
                # Duplicate live listener on the same remote port is rejected,
                # and out-of-range ports never reach the server.
                await rpc(run.owner, "reverse_add", host_id=host2["id"],
                          remote_port=remote_port, local_port=local_port,
                          denied={"INVALID_ARGUMENT"})
                await rpc(run.owner, "reverse_add", host_id=host2["id"],
                          remote_port=70000, local_port=local_port,
                          denied={"INVALID_ARGUMENT"})
                await rpc(run.owner, "reverse_add", host_id=host2["id"],
                          remote_port=remote_port, local_port=0,
                          denied={"INVALID_ARGUMENT"})
                print("PASS  Reverse forward added, remote listener tunnels back to local receiver")

                # Removal tears down the remote listener; a new connection is
                # refused once the teardown reaches the fixture.
                removed = await rpc(run.owner, "reverse_remove", id=reverse["id"])
                check(removed["removed"] is True, "reverse removal not confirmed")
                for _ in range(50):
                    try:
                        await echo_roundtrip(remote_port, b"nyoru-reverse-roundtrip")
                    except OSError:
                        break
                    await asyncio.sleep(0.1)
                else:
                    raise Failure("remote listener still accepts after reverse_remove")
                await rpc(run.owner, "reverse_remove", id=reverse["id"], denied={"NOT_FOUND"})
                listed = await rpc(run.owner, "reverse_list", host_id=host2["id"])
                check(listed["items"] == [], "reverse list not empty after removal")
                print("PASS  Reverse forward removed, remote listener refuses, stale removal rejected")
            finally:
                echo_server.close()
                await echo_server.wait_closed()

            # The agent face cannot manage forwarding at all.
            grant = await rpc(run.owner, "grant", id="agent", label="Agent", mode="operate",
                              host_ids=[host2["id"]], ttl_seconds=3600)
            run.agent_token = grant["token"]
            await rpc(run.agent, "forward_list", host_id=host2["id"], denied={"FORBIDDEN"})
            await rpc(run.agent, "forward_add", host_id=host2["id"], target_host=LOOPBACK,
                      target_port=second["echo_port"], denied={"FORBIDDEN"})
            await rpc(run.agent, "reverse_list", host_id=host2["id"], denied={"FORBIDDEN"})
            await rpc(run.agent, "reverse_add", host_id=host2["id"], remote_port=1,
                      local_port=1, denied={"FORBIDDEN"})
            await rpc(run.agent, "reverse_remove", id="anything", denied={"FORBIDDEN"})
            await rpc(run.agent, "set_host_jump", host_id=host2["id"], jump=[],
                      denied={"FORBIDDEN"})
            print("PASS  Agent face cannot view or manage forwarding (FORBIDDEN)")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bin-dir", type=Path, default=ROOT / "target/debug",
                        help="directory with nyoru and nyoru-worker (default: target/debug)")
    options = parser.parse_args()
    try:
        asyncio.run(run_test(options))
    except Failure as exc:
        print(f"FAIL  {exc}", file=sys.stderr)
    except TimeoutError:
        print("FAIL  timeout, stopped without replaying writes", file=sys.stderr)
    except KeyboardInterrupt:
        print("STOP  interrupted", file=sys.stderr)
    except Exception:
        # Exceptions can contain a response body, a credential or a path.
        print(f"FAIL  {type(sys.exc_info()[1]).__name__} during isolated integration test",
              file=sys.stderr)
    else:
        print("PASS  Jump chain and port forwarding complete, isolated runtime removed")
        return 0
    return 1


if __name__ == "__main__":
    sys.exit(main())
