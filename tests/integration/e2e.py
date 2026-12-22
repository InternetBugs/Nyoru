"""Local SSH handoff acceptance test. Only print fixed, non-sensitive diagnostics."""

import argparse
import asyncio
from contextlib import AsyncExitStack, suppress
from http.client import HTTPConnection
import json
import os
from pathlib import Path
import re
import sys
import tempfile
from uuid import uuid4


ROOT = Path(__file__).resolve().parents[2]
FIXTURE = ROOT / "tests/fixtures/ssh_server.py"
PIPE, NULL = asyncio.subprocess.PIPE, asyncio.subprocess.DEVNULL
WAIT = 15
LIMIT = 16 * 1024 * 1024
LOOPBACK = "127.0.0.1"
WRITES = {
    "add_host", "grant", "revoke", "approve_memory", "open", "exec", "input",
    "takeover", "handoff", "claim", "accept", "remember", "resize", "close",
    "set_host_group", "set_host_tags",
}
REVOKED = {"FORBIDDEN", "UNAUTHORIZED", "UNAUTHENTICATED", "REVOKED", "INVALID_TOKEN"}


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
        child.stdin.close()  # The fixture and MCP adapter both support EOF shutdown.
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

    async def fixture(self):
        path = self.base / "fixture.json"
        server = await self.service("fixture", "--ready-file", path, "--exit-on-stdin-close",
                                    stdin=PIPE)
        values = json.loads(await ready(server, path))
        check(values["host"] == LOOPBACK and type(values["port"]) is int
              and 0 < values["port"] <= 65535, "invalid fixture endpoint")
        return values

    async def start_worker(self):
        # A restarted Worker leaves its old socket file behind; remove it so
        # the wait below observes the new bind, not the stale file.
        if os.name != "nt":
            (self.home / "worker.sock").unlink(missing_ok=True)
        self.worker = await self.service("nyoru-worker")
        # Service::bind creates the shared pipe namespace on Windows. Do not
        # race the daemon's creation of that key or its worker startup check.
        paths = ("worker.lock", "endpoint.key") if os.name == "nt" else ("worker.sock",)
        async with asyncio.timeout(WAIT):
            while not all((self.home / name).exists() for name in paths):
                check(self.worker.returncode is None, "worker exited before IPC startup")
                await asyncio.sleep(0.04)

    async def start_daemon(self):
        path = self.base / "web.ready"
        self.daemon = await self.service("nyorud", "--web", f"{LOOPBACK}:0", "--web-ready", path)
        url = await ready(self.daemon, path)
        match = re.fullmatch(r"http://127\.0\.0\.1:([1-9][0-9]{0,4})/?", url)
        check(match and int(match[1]) <= 65535, "invalid daemon endpoint")
        self.port = int(match[1])
        # Only poll the read-only status endpoint during IPC startup.
        async with asyncio.timeout(WAIT):
            while True:
                check(self.worker.returncode is None and self.daemon.returncode is None,
                      "worker or daemon exited during startup")
                status = await self.owner({"op": "status"})
                check(status.get("code") != "RESULT_UNKNOWN", "status RESULT_UNKNOWN, stopped without retry")
                if status.get("ok") is True:
                    return
                await asyncio.sleep(0.05)

    async def owner(self, body):
        child = await self.spawn("nyoru", "rpc", "--stdin", stdin=PIPE, stdout=PIPE)
        try:
            raw, _ = await child.communicate(encode(body))
        finally:
            await stop(child)
        if not raw and body["op"] == "status":
            return {"ok": False}
        reply = json.loads(raw)
        check((child.returncode == 0) == (reply.get("ok") is True), "CLI exit status mismatch")
        return reply

    def post(self, body):
        # A direct connection never uses HTTP proxies or follows redirects.
        conn = HTTPConnection(LOOPBACK, self.port, timeout=WAIT)
        try:
            conn.request("POST", "/v1/rpc", encode(body), {
                "Authorization": "Bearer " + self.muse_token,
                "Content-Type": "application/json",
            })
            response = conn.getresponse()
            check(response.status == 200 or 400 <= response.status < 500,
                  "unexpected HTTP status")
            raw = response.read(LIMIT + 1)
            check(len(raw) <= LIMIT, "HTTP response exceeds limit")
            reply = json.loads(raw)
            check(response.status == 200 or reply.get("ok") is False, "HTTP status mismatch")
            return reply
        finally:
            conn.close()

    async def muse(self, body):
        return await asyncio.to_thread(self.post, body)


class Mcp:
    def __init__(self, child):
        self.child = child
        self.last_id = 0

    async def request(self, method, params, *, notify=False):
        message = {"jsonrpc": "2.0", "method": method, "params": params}
        if not notify:
            self.last_id += 1
            message["id"] = self.last_id
        async with asyncio.timeout(WAIT):
            self.child.stdin.write(encode(message) + b"\n")
            await self.child.stdin.drain()
            if notify:
                return
            reply = json.loads(await self.child.stdout.readline())
        check(reply.get("jsonrpc") == "2.0" and reply.get("id") == self.last_id
              and "result" in reply and "error" not in reply, "invalid MCP response")
        return reply["result"]

    async def initialize(self):
        version = "2025-11-25"
        info = await self.request("initialize", {
            "protocolVersion": version, "capabilities": {},
            "clientInfo": {"name": "nyoru-handoff-test", "version": "1"},
        })
        check(info["protocolVersion"] == version and "tools" in info["capabilities"],
              "MCP negotiation failed")
        await self.request("notifications/initialized", {}, notify=True)
        tools = {t["name"] for t in (await self.request("tools/list", {}))["tools"]}
        required = {"whoami", "prepare", "hosts", "tasks", "claim", "observe", "tail", "search",
                    "wait", "accept", "input", "memory", "remember"}
        forbidden = {"rpc", "takeover", "grant", "revoke", "add_host", "approve_memory"}
        check(required <= tools and not tools & forbidden, "unexpected MCP tool inventory")

    async def call(self, body):
        args = body.copy()
        name = args.pop("op")
        result = await self.request("tools/call", {"name": name, "arguments": args})
        item = result["content"][0]
        check(item["type"] == "text", "missing MCP text result")
        reply = json.loads(item["text"])
        check(result["isError"] is (reply.get("ok") is False), "MCP error flag mismatch")
        return reply


def metadata(data, sid, epoch, controller):
    check(data["session_id"] == sid and data["epoch"] == epoch
          and data["controller"] == controller, "wrong session, epoch or controller")
    check(type(data["seq"]) is int and data["seq"] >= 0, "invalid screen sequence")


async def observe(send, sid, until, **args):
    # Poll snapshots, never a mutating operation. Do not mix readers' cursors.
    async with asyncio.timeout(WAIT):
        while True:
            state = await rpc(send, "observe", session_id=sid, **args)
            check(state["session_id"] == sid, "observe returned another session")
            if until in state["screen"] and (until != "DONE " or state["status"] == "ended"):
                return state
            check(state["status"] == "live", "fixture ended before expected output")
            await asyncio.sleep(0.06)


def dialogue(state, stage, identity=None):
    # A terminal can soft-wrap a long line. Compare all fields, including both
    # independent random IDs, rather than accepting just a prompt or a PID.
    screen = "".join(state["screen"].split())
    match = re.match(r"START(connection=[0-9a-f]{16}marker=[0-9a-f]{24}"
                     r"pid=[1-9][0-9]*cwd=/nyoru/fixture)", screen)
    check(match and (identity is None or match[1] == identity), "SSH identity changed")
    expected = f"START{match[1]}PROMPT1"
    if stage >= 2:
        expected += "ANSWERfirst=1second=0PROMPT2"
    if stage == 3:
        expected += f"ANSWERfirst=1second=1DONE{match[1]}first=1second=1"
    check(screen == expected, "unexpected dialogue, marker or answer counts")
    check(state["status"] == ("ended" if stage == 3 else "live"), "wrong PTY status")
    return match[1]


async def setup(run, fixture, auth_kind):
    endpoint = {"host": LOOPBACK, "port": fixture["port"]}
    probe = await rpc(run.owner, "probe", **endpoint)
    pin = fixture["host_fingerprint"]
    check(probe["fingerprint"] == pin, "host fingerprint mismatch")
    auth = ({"kind": "key", "pem": fixture["client_private_key"]} if auth_kind == "key"
            else {"kind": "password", "secret": fixture["password"]})
    name = "nyoru-fixture"
    host = await rpc(run.owner, "add_host", name=name, **endpoint,
                     username=fixture["username"], fingerprint=pin, auth=auth)
    host_id = host["id"]
    tokens = {}
    for actor in ("muse", "codex"):
        grant = await rpc(run.owner, "grant", id=actor, label=actor.title(), mode="operate",
                          host_ids=[host_id], ttl_seconds=3600)
        check(grant["id"] == actor and grant["token"], "invalid instance grant")
        tokens[actor] = grant["token"]
    check(tokens["muse"] != tokens["codex"], "instance tokens must differ")
    run.muse_token = tokens["muse"]
    adapter = Mcp(await run.service("nyoru", "mcp", token=tokens["codex"], stdin=PIPE, stdout=PIPE))
    await adapter.initialize()
    for actor, send in (("owner", run.owner), ("muse", run.muse), ("codex", adapter.call)):
        who = await rpc(send, "whoami")
        check(who.get("instance_id", who.get("id")) == actor, "wrong authenticated instance")
        if actor != "owner":
            await rpc(send, "prepare", query=name)
            hosts = await rpc(send, "hosts")
            check([h["id"] for h in hosts] == [host_id], "unexpected host visibility")
    print("PASS  SSH fingerprint, owner CLI, Muse HTTP and Codex MCP identities")
    return host_id, adapter.call


async def handoff(run, host_id, codex):
    owner, muse = run.owner, run.muse
    opened = await rpc(muse, "open", host_id=host_id)
    sid, epoch = opened["session_id"], opened["epoch"]
    check(sid and type(epoch) is int and epoch > 0, "invalid new session")
    metadata(opened, sid, epoch, "muse")
    first = await observe(muse, sid, "PROMPT 1")
    metadata(first, sid, epoch, "muse")
    identity = dialogue(first, 1)
    check(first["seq"] >= opened["seq"] and first["seq"] > 0, "missing initial output")
    print("PASS  Muse opened a real SSH PTY and observed prompt 1")

    taken = await rpc(owner, "takeover", session_id=sid, epoch=epoch)
    metadata(taken, sid, epoch + 1, "owner")
    await rpc(muse, "input", session_id=sid, epoch=epoch, data="first\r", denied={"STALE_CONTROL"})
    epoch = taken["epoch"]
    unchanged = await observe(owner, sid, "PROMPT 1")
    metadata(unchanged, sid, epoch, "owner")
    dialogue(unchanged, 1, identity)
    check(unchanged["seq"] == first["seq"], "takeover caused terminal output")

    # Deliberately replay only an acknowledged request, byte for byte.
    answer = dict(session_id=sid, epoch=epoch, data="first\r", request_id=str(uuid4()))
    acknowledged = await rpc(owner, "input", **answer)
    second = await observe(owner, sid, "PROMPT 2", after=unchanged["seq"])
    metadata(second, sid, epoch, "owner")
    dialogue(second, 2, identity)
    check(second["seq"] > first["seq"], "first answer did not advance output")
    replay = await rpc(owner, "input", **answer)
    check(replay == acknowledged, "duplicate request did not return the saved result")
    print("PASS  Owner takeover, stale Muse rejected, first answer deduplicated")

    # Keep both the worker and the interactive SSH channel alive across restart.
    await stop(run.daemon)
    check(run.worker.returncode is None, "worker exited with daemon")
    await run.start_daemon()
    restored = await observe(owner, sid, "PROMPT 2")
    metadata(restored, sid, epoch, "owner")
    dialogue(restored, 2, identity)
    check(restored["seq"] == second["seq"], "unexpected output after restart or duplicate")
    result = await rpc(muse, "exec", host_id=host_id, command="pwd")
    check(result["stdout"].strip() == "/nyoru/fixture" and result["exit_code"] == 0,
          "independent exec failed")
    print("PASS  Same Worker and SSH dialogue after daemon restart, independent pwd exited 0")

    offer = await rpc(owner, "handoff", session_id=sid, epoch=epoch, to="codex",
                      note="First answer received once. Check the second prompt before input.")
    metadata(offer, sid, epoch + 1, None)
    check(offer["seq"] == second["seq"], "output changed during independent exec or handoff")
    await rpc(owner, "input", session_id=sid, epoch=epoch, data="second\r", denied={"STALE_CONTROL"})
    epoch = offer["epoch"]
    inbox = await rpc(codex, "tasks")
    check(any(task["session_id"] == sid for task in inbox), "missing Codex handoff task")
    claim = await rpc(codex, "claim", session_id=sid, epoch=epoch)
    metadata(claim, sid, epoch, None)
    check(claim["seq"] == offer["seq"], "claim changed output sequence")
    await rpc(codex, "input", session_id=sid, epoch=epoch, data="second\r", denied={"READ_ONLY"})
    await rpc(codex, "accept", session_id=sid, epoch=epoch, seq=claim["seq"],
              denied={"SNAPSHOT_REQUIRED"})
    snapshot = await observe(codex, sid, "PROMPT 2")
    metadata(snapshot, sid, epoch, None)
    dialogue(snapshot, 2, identity)
    check(snapshot["recipient"] == "codex" and snapshot["seq"] == second["seq"],
          "wrong recipient or output sequence at handoff")
    await rpc(codex, "input", session_id=sid, epoch=epoch, data="second\r", denied={"READ_ONLY"})
    await rpc(codex, "accept", session_id=sid, epoch=epoch, seq=first["seq"],
              denied={"SNAPSHOT_REQUIRED"})
    accepted = await rpc(codex, "accept", session_id=sid, epoch=epoch, seq=snapshot["seq"])
    metadata(accepted, sid, epoch + 1, "codex")
    check(accepted["seq"] == snapshot["seq"], "accept changed output sequence")
    print("PASS  MCP claim, unread and stale snapshots rejected, current snapshot accepted")

    await rpc(codex, "input", session_id=sid, epoch=accepted["epoch"], data="second\r")
    final = await observe(owner, sid, "DONE ")
    dialogue(final, 3, identity)
    check(final["seq"] > snapshot["seq"], "second answer did not advance output")
    print("PASS  Same connection, marker, PID and directory, first=1 second=1, PTY ended")


async def memory_and_revocation(run, host_id, codex):
    text = "Fixture pwd returns the isolated directory. " + uuid4().hex
    note = await rpc(codex, "remember", host_id=host_id, text=text)

    async def read_note(send):
        notes = await rpc(send, "memory", host_id=host_id)
        found = [item for item in notes if item["id"] == note["id"]]
        check(len(found) == 1 and found[0]["text"] == text, "memory ID or text mismatch")
        return found[0]

    pending = await read_note(run.owner)
    check(pending.get("approved") is False or pending.get("status") == "pending",
          "owner did not receive a pending note")
    await rpc(run.owner, "approve_memory", id=note["id"])
    approved = await read_note(run.muse)
    check(approved.get("approved") is True or approved.get("status") == "approved",
          "approved note unavailable to the other instance")
    print("PASS  Codex proposed host memory, owner approved it, Muse read it")

    await rpc(run.owner, "revoke", id="muse")
    await rpc(run.muse, "memory", host_id=host_id, denied=REVOKED)
    await read_note(codex)
    await rpc(run.owner, "revoke", id="codex")
    await rpc(codex, "memory", host_id=host_id, denied=REVOKED)
    await read_note(run.owner)
    print("PASS  Revocation enforced on HTTP and the existing MCP process")


async def run_test(options):
    suffix = ".exe" if os.name == "nt" else ""
    binaries = {}
    for name in ("nyoru", "nyoru-worker", "nyorud"):
        path = options.bin_dir.resolve() / (name + suffix)
        check(path.is_file() and os.access(path, os.X_OK), f"missing executable {name} in --bin-dir")
        binaries[name] = path
    with tempfile.TemporaryDirectory(prefix="nyoru-e2e-") as temp:
        async with AsyncExitStack() as stack:
            run = Runtime(Path(temp).resolve(), binaries, stack)
            fixture = await run.fixture()
            await run.start_worker()
            await run.start_daemon()
            host_id, codex = await setup(run, fixture, options.auth)
            await handoff(run, host_id, codex)
            await memory_and_revocation(run, host_id, codex)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bin-dir", type=Path, default=ROOT / "target/debug",
                        help="directory with nyoru, nyoru-worker and nyorud (default: target/debug)")
    parser.add_argument("--auth", choices=("key", "password"), default="key",
                        help="fixture SSH login method (default: key)")
    options = parser.parse_args()
    try:
        asyncio.run(run_test(options))
    except Failure as exc:
        print(f"FAIL  {exc}", file=sys.stderr)
    except TimeoutError:
        print("FAIL  timeout, stopped without replaying writes", file=sys.stderr)
    except KeyboardInterrupt:
        print("STOP  interrupted", file=sys.stderr)
    except Exception as exc:
        # Exceptions can contain a response body, a credential or a path.
        print(f"FAIL  {type(exc).__name__} during isolated integration test", file=sys.stderr)
    else:
        print("PASS  Local SSH handoff complete, isolated runtime removed")
        return 0
    return 1


if __name__ == "__main__":
    sys.exit(main())
