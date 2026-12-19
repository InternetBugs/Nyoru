"""Session recording and replay acceptance test. Only print fixed, non-sensitive diagnostics."""

import argparse
import asyncio
import base64
from contextlib import AsyncExitStack, suppress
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
FLOOD = 20000  # enough PTY output to span several recorded frames
WRITES = {
    "add_host", "grant", "revoke", "approve_memory", "open", "exec", "input",
    "takeover", "handoff", "claim", "accept", "remember", "resize", "close",
    "private", "dismiss", "recording_start", "recording_delete",
}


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
                                    "--flood", str(FLOOD), stdin=PIPE)
        values = json.loads(await ready(server, path))
        check(values["host"] == LOOPBACK and type(values["port"]) is int
              and 0 < values["port"] <= 65535, "invalid fixture endpoint")
        return values

    async def start_worker(self):
        self.worker = await self.service("nyoru-worker")
        paths = ("worker.lock", "endpoint.key") if os.name == "nt" else ("worker.sock",)
        async with asyncio.timeout(WAIT):
            while not all((self.home / name).exists() for name in paths):
                check(self.worker.returncode is None, "worker exited before IPC startup")
                await asyncio.sleep(0.04)

    async def start_daemon(self):
        # The CLI rpc route needs the local daemon up; poll read-only status only.
        path = self.base / "web.ready"
        self.daemon = await self.service("nyorud", "--web", f"{LOOPBACK}:0", "--web-ready", path)
        await ready(self.daemon, path)
        async with asyncio.timeout(WAIT):
            while True:
                check(self.worker.returncode is None and self.daemon.returncode is None,
                      "worker or daemon exited during startup")
                status = await self.cli({"op": "status"})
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


async def observe(send, sid, until):
    async with asyncio.timeout(WAIT):
        while True:
            state = await rpc(send, "observe", session_id=sid)
            check(state["session_id"] == sid, "observe returned another session")
            if until in state["screen"]:
                return state
            check(state["status"] == "live", "fixture ended before expected output")
            await asyncio.sleep(0.06)


def verify_frames(frames, minimum):
    check(len(frames) >= minimum, "too few recorded frames")
    seqs = [f["seq"] for f in frames]
    check(seqs == sorted(seqs) and len(set(seqs)) == len(seqs), "frame seq not strictly increasing")
    times = [f["t_ms"] for f in frames]
    check(times == sorted(times), "frame t_ms not nondecreasing")
    output = b"".join(base64.b64decode(f["data_b64"]) for f in frames)
    check(b"ANSWER" in output, "recorded frames missing command output")
    return len(frames)


async def run_test(options):
    suffix = ".exe" if os.name == "nt" else ""
    binaries = {}
    for name in ("nyoru", "nyoru-worker", "nyorud"):
        path = options.bin_dir.resolve() / (name + suffix)
        check(path.is_file() and os.access(path, os.X_OK), f"missing executable {name} in --bin-dir")
        binaries[name] = path
    with tempfile.TemporaryDirectory(prefix="nyoru-record-") as temp:
        async with AsyncExitStack() as stack:
            run = Runtime(Path(temp).resolve(), binaries, stack)
            owner, agent = run.cli, None
            fixture = await run.fixture()
            await run.start_worker()
            await run.start_daemon()

            probe = await rpc(owner, "probe", host=LOOPBACK, port=fixture["port"])
            pin = fixture["host_fingerprint"]
            check(probe["fingerprint"] == pin, "host fingerprint mismatch")
            host = await rpc(owner, "add_host", name="nyoru-fixture", host=LOOPBACK,
                             port=fixture["port"], username=fixture["username"],
                             fingerprint=pin,
                             auth={"kind": "key", "pem": fixture["client_private_key"]})
            host_id = host["id"]
            grant = await rpc(owner, "grant", id="codex", label="Codex", mode="operate",
                              host_ids=[host_id], ttl_seconds=3600)
            check(grant["token"], "invalid instance grant")
            agent_token = grant["token"]
            agent = lambda body: run.cli(body, token=agent_token)  # noqa: E731

            # 1. 默认不录：无 record 的会话不产生任何录像目录。
            plain = await rpc(owner, "open", host_id=host_id)
            sid_b, epoch_b = plain["session_id"], plain["epoch"]
            await observe(owner, sid_b, "PROMPT 1")
            check(not (run.home / "recordings").exists(), "recordings created without record:true")
            await rpc(owner, "recording_read", session_id=sid_b, denied={"NOT_FOUND"})
            print("PASS  open without record leaves no recording directory")

            # 2. 录制中开录（recording_start）同样只录输出帧。
            started = await rpc(owner, "recording_start", session_id=sid_b)
            check(started["recording"] is True, "recording_start did not report recording")
            await rpc(owner, "input", session_id=sid_b, epoch=epoch_b, data="first\r")
            await observe(owner, sid_b, "PROMPT 2")
            await asyncio.sleep(0.1)
            page_b = await rpc(owner, "recording_read", session_id=sid_b)
            check(page_b["meta"]["frames"] == len(page_b["frames"]),
                  "meta frame count does not match returned frames")
            count_b = verify_frames(page_b["frames"], 1)
            check(count_b == page_b["meta"]["frames"], "unexpected frame count for started session")
            print("PASS  recording_start on a live session recorded only output frames")

            # 3. open record:true 多帧、seq 单调、t_ms 递增、帧含命令输出。
            recorded = await rpc(owner, "open", host_id=host_id, record=True)
            sid_a, epoch_a = recorded["session_id"], recorded["epoch"]
            check(recorded["recording"] is True, "open did not report recording")
            await observe(owner, sid_a, "PROMPT 1")
            await rpc(owner, "input", session_id=sid_a, epoch=epoch_a, data="first\r")
            await observe(owner, sid_a, "PROMPT 2")
            await asyncio.sleep(0.1)
            page_a = await rpc(owner, "recording_read", session_id=sid_a)
            meta_a = page_a["meta"]
            check(meta_a["session_id"] == sid_a and meta_a["host_id"] == host_id,
                  "recording meta points at another session")
            check(type(meta_a["cols"]) is int and type(meta_a["rows"]) is int
                  and meta_a["cols"] > 0 and meta_a["rows"] > 0, "invalid meta geometry")
            count_a = verify_frames(page_a["frames"], 3)
            check(count_a >= 3, "recorded session produced too few frames")
            check(meta_a["truncated"] is False, "recording unexpectedly truncated")
            print("PASS  recorded session produced monotonic frames with command output")

            # 4. after_seq 分页：从中间断点续读，帧序不重叠不遗漏。
            pivot = page_a["frames"][2]["seq"]
            rest = await rpc(owner, "recording_read", session_id=sid_a, after_seq=pivot)
            check(len(rest["frames"]) > 0, "after_seq returned no continuation")
            check(all(f["seq"] > pivot for f in rest["frames"]),
                  "after_seq returned frames at or before the cursor")
            merged = page_a["frames"][:3] + rest["frames"]
            check([f["seq"] for f in merged] == sorted(f["seq"] for f in merged),
                  "merged pages lost frame order")
            check(len(merged) == len({f["seq"] for f in merged}), "merged pages overlap")
            check(rest["last_seq"] == merged[-1]["seq"], "last_seq does not match the final frame")
            print("PASS  recording_read first page and after_seq pagination stay disjoint")

            # 5. agent 面：open record 与录像管理全部拒绝。
            await rpc(agent, "open", host_id=host_id, record=True, denied={"FORBIDDEN"})
            await rpc(agent, "recording_list", denied={"FORBIDDEN"})
            await rpc(agent, "recording_start", session_id=sid_a, denied={"FORBIDDEN"})
            print("PASS  agent-side open record and recording ops rejected FORBIDDEN")

            # 6. 私密会话拒录。
            plain_c = await rpc(owner, "open", host_id=host_id)
            sid_c, epoch_c = plain_c["session_id"], plain_c["epoch"]
            await observe(owner, sid_c, "PROMPT 1")
            private = await rpc(owner, "private", session_id=sid_c, epoch=epoch_c)
            await rpc(owner, "recording_start", session_id=sid_c, denied={"PRIVATE_RECORDING"})
            print("PASS  private session rejected recording with PRIVATE_RECORDING")

            # 7. 录制中切 private：立即停录，后续输出不入帧。
            listing = await rpc(owner, "recording_list")
            check(any(m["session_id"] == sid_a for m in listing["recordings"]),
                  "recording_list does not list the recorded session")
            went_private = await rpc(owner, "private", session_id=sid_a, epoch=epoch_a)
            await asyncio.sleep(0.1)
            listing = await rpc(owner, "recording_list")
            meta = next(m for m in listing["recordings"] if m["session_id"] == sid_a)
            check(meta["ended_reason"] == "private", "meta does not record the private stop")
            await rpc(owner, "input", session_id=sid_a, epoch=went_private["epoch"],
                      data="second\r")
            await observe(owner, sid_a, "DONE ")
            await asyncio.sleep(0.2)
            after = await rpc(owner, "recording_read", session_id=sid_a)
            check(after["meta"]["frames"] == count_a,
                  "output after the private stop leaked into the recording")
            check(len([f for f in after["frames"] if f["seq"] > merged[-1]["seq"]]) == 0,
                  "new frames appeared after the recording ended")
            print("PASS  switching private stopped the recording; later output never recorded")

            # 8. 删除录像：列表清空，会话本身不受影响。
            for sid in (sid_a, sid_b):
                deleted = await rpc(owner, "recording_delete", session_id=sid)
                check(deleted["deleted"] is True, "recording_delete did not confirm")
            listing = await rpc(owner, "recording_list")
            check(listing["recordings"] == [], "recording_list not empty after deletes")
            still = await observe(owner, sid_b, "PROMPT 2")
            check(still["status"] == "live", "recording_delete disturbed the live session")
            print("PASS  recording_delete removed recordings and emptied the list")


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
        print("PASS  Session recording, private stop, pagination and cleanup complete")
        return 0
    return 1


if __name__ == "__main__":
    sys.exit(main())
