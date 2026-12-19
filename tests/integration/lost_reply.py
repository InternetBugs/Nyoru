"""B02. Drop an HTTP reply and deliver already queued input after a takeover."""

import asyncio
from contextlib import AsyncExitStack, ExitStack, closing
from http.client import HTTPConnection
import json
import os
from pathlib import Path
import sys
import tempfile
from uuid import uuid4

sys.path.insert(0, str(Path(__file__).resolve().parent))
import e2e
from e2e import LOOPBACK, WAIT, check, dialogue, metadata, observe, rpc
sys.path.pop(0)


def start_post(stack, run, body, *, hold=False):
    # Queue duplicates *before* the original response could be lost. Keep the
    # final byte in the caller's hands until the control generation changes.
    wire = e2e.encode(body)
    conn = stack.enter_context(closing(HTTPConnection(LOOPBACK, run.port, timeout=WAIT)))
    conn.putrequest("POST", "/v1/rpc")
    conn.putheader("Authorization", "Bearer " + run.muse_token)
    conn.putheader("Content-Type", "application/json")
    conn.putheader("Content-Length", str(len(wire)))
    conn.endheaders(wire[:-1] if hold else wire)

    def release():
        conn.send(wire[-1:])
        with conn.getresponse() as response:
            return json.loads(response.read(e2e.LIMIT))

    return release if hold else conn


async def exercise(run, host, codex):
    opened = await rpc(run.muse, "open", host_id=host)
    sid, epoch = opened["session_id"], opened["epoch"]
    identity = dialogue(await observe(run.muse, sid, "PROMPT 1"), 1)
    rid = uuid4().hex
    first = dict(op="input", session_id=sid, epoch=epoch, data="first\r", request_id=rid)
    with ExitStack() as stack:
        duplicate = start_post(stack, run, first, hold=True)
        stale = start_post(stack, run, dict(first, request_id=uuid4().hex, data="second\r"), hold=True)
        lost = start_post(stack, run, first)
        # Observe delivery independently on the owner's IPC channel. Discard
        # the original HTTP socket without consuming even the response status.
        dialogue(await observe(run.owner, sid, "PROMPT 2"), 2, identity)
        lost.close()
        receipt = await rpc(run.muse, "operation", id=rid)
        check(receipt["op"] == "input" and receipt["status"] == "RECORDED", "lost input receipt")
        await rpc(codex, "operation", id=rid, denied={"NOT_FOUND"})
        print("PASS  Lost HTTP reply resolved by the original instance's read-only receipt")

        taken = await rpc(run.owner, "takeover", session_id=sid, epoch=epoch)
        metadata(taken, sid, epoch + 1, "owner")
        saved = await asyncio.to_thread(duplicate)
        check(saved.get("ok") is True, "late duplicate did not return the saved reply")
        metadata(saved["data"], sid, epoch, "muse")
        refused = await asyncio.to_thread(stale)
        check(refused.get("code") == "STALE_CONTROL", "late old-generation input accepted")
        check(await rpc(run.muse, "operation", id=rid) == receipt, "receipt changed")
    current = await observe(run.owner, sid, "PROMPT 2")
    metadata(current, sid, epoch + 1, "owner")
    dialogue(current, 2, identity)
    await rpc(run.owner, "input", session_id=sid, epoch=epoch + 1, data="second\r")
    dialogue(await observe(run.owner, sid, "DONE "), 3, identity)
    print("PASS  Late duplicate returned old receipt, stale input refused, both answers counted once")
    note_id = uuid4().hex
    await rpc(codex, "remember", host_id=host, text="Fixture note", request_id=note_id)
    own = await rpc(codex, "operation", id=note_id)
    check(own["op"] == "remember" and own["status"] == "RECORDED", "MCP receipt unavailable")
    print("PASS  MCP can query its own operation only")


async def run():
    suffix = ".exe" if os.name == "nt" else ""
    binaries = {name: e2e.ROOT / "target/debug" / (name + suffix)
                for name in ("nyoru", "nyoru-worker", "nyorud")}
    with tempfile.TemporaryDirectory(prefix="nyoru-b02-") as temp:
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
        sys.exit(f"FAIL  {type(exc).__name__} in B02, no write retried")
