"""A02 preflight using the actual JS SDK, MCP adapter and disposable SSH fixture."""

import asyncio
from contextlib import AsyncExitStack
import json
import os
from pathlib import Path
import sys
import tempfile
from uuid import uuid4

sys.path.insert(0, str(Path(__file__).resolve().parent))
import e2e
from e2e import ROOT, WAIT, check, rpc
sys.path.pop(0)


async def preflight(runtime, task, expected=None):
    env = dict(runtime.env, NYORU_ORIGIN=f"http://127.0.0.1:{runtime.port}",
               NYORU_TOKEN=runtime.muse_token, NYORU_TEST_TASK=task)
    process = await asyncio.create_subprocess_exec(
        "node", ROOT / "scripts/agent-check.mjs", env=env, cwd=runtime.base,
        stdout=e2e.PIPE, stderr=e2e.NULL,
    )
    try:
        async with asyncio.timeout(WAIT):
            raw, _ = await process.communicate()
    finally:
        await e2e.stop(process)
    report = json.loads(raw)
    if expected:
        check(process.returncode == 1 and report == {"ok": False, "code": expected},
              "unexpected preflight denial")
    else:
        check(process.returncode == 0 and report.get("visible") and report.get("ok")
              and report.get("instance_id") == "muse" and report.get("version")
              and set(report) == {"ok", "visible", "instance_id", "version"},
              "unsafe or invalid preflight report")


async def exercise(runtime, host, codex):
    opened = await rpc(runtime.muse, "open", host_id=host)
    sid, epoch = opened["session_id"], opened["epoch"]
    await e2e.observe(runtime.muse, sid, "PROMPT 1")
    await rpc(runtime.owner, "share", session_id=sid, epoch=epoch, to="codex", request_id=uuid4().hex)
    await preflight(runtime, uuid4().hex, "NOT_FOUND")
    await preflight(runtime, sid)
    check((await rpc(codex, "whoami"))["instance_id"] == "codex", "wrong MCP identity")
    check(any(t["session_id"] == sid for t in await rpc(codex, "tasks")), "MCP missing task")
    print("PASS  SDK and MCP read the same synthetic task with distinct identities")
    await rpc(runtime.owner, "revoke", id="muse")
    await preflight(runtime, sid, "FORBIDDEN")
    check(any(t["session_id"] == sid for t in await rpc(codex, "tasks")), "revocation leaked")
    e2e.dialogue(await e2e.observe(runtime.owner, sid, "PROMPT 1"), 1)
    print("PASS  Revoked HTTP identity refused, MCP still reads, SSH still waiting")


async def run():
    suffix = ".exe" if os.name == "nt" else ""
    binaries = {name: ROOT / "target/debug" / (name + suffix)
                for name in ("nyoru", "nyoru-worker", "nyorud")}
    with tempfile.TemporaryDirectory(prefix="nyoru-a02-") as temp:
        async with AsyncExitStack() as stack:
            runtime = e2e.Runtime(Path(temp).resolve(), binaries, stack)
            fixture = await runtime.fixture()
            await runtime.start_worker()
            await runtime.start_daemon()
            host, codex = await e2e.setup(runtime, fixture, "key")
            await exercise(runtime, host, codex)


if __name__ == "__main__":
    try:
        asyncio.run(run())
    except e2e.Failure as exc:
        sys.exit(f"FAIL  {exc}")
    except Exception as exc:
        sys.exit(f"FAIL  {type(exc).__name__} in isolated Agent preflight")
