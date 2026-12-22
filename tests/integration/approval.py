"""Run local Worker per-item approval checks with the e2e fixture and debug binaries.

Use the fixture venv with python -I tests/integration/approval.py. One approval
item is expired early by editing the isolated workspace database. No user data,
service logs or reply bodies are printed.
"""

import argparse
import asyncio
import os
import sqlite3
from contextlib import AsyncExitStack
from copy import copy
from pathlib import Path
import sys
import tempfile
from uuid import uuid4

# Isolated Python (-I) omits the script directory. Load the sibling helper only.
sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parent))
import e2e
sys.path.pop(0)

check = e2e.check
# Session control stays outside the queue; only these two need a fresh receipt.
EXTRA_WRITES = {"share", "private"}


async def rpc(send, op, *, deny=None, **args):
    if op in EXTRA_WRITES:
        args.setdefault("request_id", str(uuid4()))

    async def checked(body):
        result = await send(body)
        if result.get("ok") is False:
            check(set(result) <= {"ok", "code", "message"}, f"{op} denial returned extra data")
        return result

    return await e2e.rpc(checked, op, denied={deny} if deny else (), **args)


async def agent(run, name, mode, host, ttl=3600):
    grant = await rpc(run.owner, "grant", id=name, label=name, mode=mode,
                      host_ids=[host], ttl_seconds=ttl)
    # Keep each HTTP identity independent without switching a shared token.
    client = copy(run)
    client.muse_token = grant["token"]

    async def send(body):
        client.port = run.port  # The daemon binds a fresh ephemeral port on restart.
        return await client.muse(body)

    who = await rpc(send, "whoami")
    check(who["instance_id"] == name and who["role"] == mode, "wrong grant identity")
    return send


async def queue_and_approve(run, host):
    approver = await agent(run, "gate", "approve", host)
    request = "req-" + uuid4().hex
    queued = await rpc(approver, "exec", host_id=host, command="pwd", request_id=request)
    check(queued["pending"] is True and queued["request_id"] == request
          and queued["expires"] > 0, "queued exec reply malformed")
    again = await rpc(approver, "exec", host_id=host, command="pwd", request_id=request)
    check(again == queued, "pending re-poll changed the queued reply")

    ref = f"gate/{request}"
    listed = await rpc(run.owner, "approval_list")
    item = next((i for i in listed["items"] if i["request_id"] == ref), None)
    check(item is not None and item["op"] == "exec" and item["agent"] == "gate"
          and item["host_id"] == host and item["session_id"] is None
          and item["request"]["command"] == "pwd"
          and item["request"]["request_id"] == request,
          "approval item missing or snapshot incomplete")
    check(item["expires"] > item["created"], "approval item has no validity window")

    decided = await rpc(run.owner, "approval_decide", request_id=ref, decision="approve")
    check(decided["exit_code"] == 0 and decided["stdout"].strip() == "/nyoru/fixture",
          "approved exec did not run on the target host")
    fetched = await rpc(approver, "exec", host_id=host, command="pwd", request_id=request)
    check(fetched == decided, "agent re-poll did not replay the recorded result")
    replay = await rpc(run.owner, "approval_decide", request_id=ref, decision="approve")
    check(replay == decided, "repeated approval decision did not replay")
    empty = await rpc(run.owner, "approval_list")
    check(all(i["request_id"] != ref for i in empty["items"]),
          "decided item still listed as pending")

    # Reads stay direct and the approval face stays owner-only.
    check(await rpc(approver, "memory", host_id=host) == [], "read op queued instead of running")
    await rpc(approver, "approval_list", deny="FORBIDDEN")
    await rpc(approver, "approval_decide", request_id=ref, decision="deny", deny="FORBIDDEN")
    await rpc(run.owner, "approval_decide", request_id="gate/missing", decision="approve",
              deny="NOT_FOUND")
    await rpc(run.owner, "approval_decide", request_id=ref, decision="maybe",
              deny="INVALID_ARGUMENT")
    print("PASS  Queued exec listed with its snapshot, approved once, replayed by both faces")


async def queue_and_deny(run, host):
    approver = await agent(run, "gatekeeper", "approve", host)
    request = "req-" + uuid4().hex
    text = "fixture-note-" + uuid4().hex
    queued = await rpc(approver, "remember", host_id=host, text=text, request_id=request)
    check(queued["pending"] is True, "queued remember reply malformed")
    ref = f"gatekeeper/{request}"
    denied = await rpc(run.owner, "approval_decide", request_id=ref, decision="deny")
    check(denied == {"request_id": request, "denied": True}, "denial reply malformed")
    replay = await rpc(run.owner, "approval_decide", request_id=ref, decision="deny")
    check(replay == denied, "repeated denial did not replay")
    await rpc(approver, "remember", host_id=host, text=text, request_id=request,
              deny="APPROVAL_DENIED")
    check(await rpc(run.owner, "memory", host_id=host) == [], "denied remember still created a note")
    print("PASS  Denied remember replayed its denial and wrote nothing")


async def queue_and_revoke(run, host):
    approver = await agent(run, "revoked", "approve", host)
    request = "req-" + uuid4().hex
    await rpc(approver, "exec", host_id=host, command="pwd", request_id=request)
    ref = f"revoked/{request}"
    await rpc(run.owner, "revoke", id="revoked")
    listed = await rpc(run.owner, "approval_list")
    check(any(i["request_id"] == ref for i in listed["items"]),
          "revoked grant hid its pending item")
    await rpc(run.owner, "approval_decide", request_id=ref, decision="approve",
              deny="APPROVAL_STALE")
    await rpc(approver, "whoami", deny="FORBIDDEN")
    after = await rpc(run.owner, "approval_list")
    check(all(i["request_id"] != ref for i in after["items"]),
          "stale item still listed as pending")
    print("PASS  Revoked grant blocked approval and the item settled as stale")


async def queue_and_expire(run, host):
    approver = await agent(run, "sleeper", "approve", host)
    request = "req-" + uuid4().hex
    await rpc(approver, "exec", host_id=host, command="pwd", request_id=request)
    ref = f"sleeper/{request}"
    # Move only this disposable item past its validity window.
    db = sqlite3.connect(run.home / "workspace.sqlite3", timeout=e2e.WAIT)
    try:
        db.execute("UPDATE approvals SET expires=1 WHERE agent='sleeper' AND request=?",
                   (request,))
        db.commit()
    finally:
        db.close()
    await rpc(run.owner, "approval_decide", request_id=ref, decision="approve",
              deny="APPROVAL_EXPIRED")
    await rpc(run.owner, "approval_decide", request_id=ref, decision="approve",
              deny="APPROVAL_EXPIRED")
    await rpc(approver, "exec", host_id=host, command="pwd", request_id=request,
              deny="APPROVAL_EXPIRED")
    print("PASS  Expired approval item refused and replayed its refusal")


async def session_boundary(run, host):
    approver = await agent(run, "typer", "approve", host)
    opened = await rpc(run.owner, "open", host_id=host)
    sid, epoch = opened["session_id"], opened["epoch"]
    identity = e2e.dialogue(await e2e.observe(run.owner, sid, "PROMPT 1"), 1)

    # Session control follows the existing rules, not the approval queue.
    await rpc(approver, "observe", session_id=sid, deny="FORBIDDEN")
    offer = await rpc(run.owner, "handoff", session_id=sid, epoch=epoch, to="typer",
                      note="fixture")
    claim = await rpc(approver, "claim", session_id=sid, epoch=offer["epoch"])
    snapshot = await rpc(approver, "observe", session_id=sid)
    accepted = await rpc(approver, "accept", session_id=sid, epoch=offer["epoch"],
                         seq=snapshot["seq"])
    e2e.metadata(accepted, sid, epoch + 2, "typer")

    request = "req-" + uuid4().hex
    queued = await rpc(approver, "input", session_id=sid, epoch=accepted["epoch"],
                       data="first\r", request_id=request)
    check(queued["pending"] is True, "queued input reply malformed")
    ref = f"typer/{request}"
    listed = await rpc(run.owner, "approval_list")
    item = next((i for i in listed["items"] if i["request_id"] == ref), None)
    check(item is not None and item["op"] == "input" and item["session_id"] == sid,
          "input approval item missing its target session")
    await rpc(run.owner, "approval_decide", request_id=ref, decision="approve")
    second = await e2e.observe(run.owner, sid, "PROMPT 2")
    e2e.dialogue(second, 2, identity)

    # Private sessions produce no approval items, only the standing refusal.
    private = await rpc(run.owner, "private", session_id=sid, epoch=second["epoch"])
    e2e.metadata(private, sid, second["epoch"] + 1, "owner")
    request = "req-" + uuid4().hex
    await rpc(approver, "input", session_id=sid, epoch=private["epoch"],
               data="second\r", request_id=request, deny="FORBIDDEN")
    after = await rpc(run.owner, "approval_list")
    check(all(i["request_id"] != f"typer/{request}" for i in after["items"]),
          "private session produced an approval item")
    await rpc(run.owner, "close", session_id=sid, epoch=private["epoch"])
    print("PASS  Session control ran directly, queued input executed, private session refused")


async def control_boundary(run, host):
    steward = await agent(run, "steward", "approve", host)
    before = len(await rpc(run.owner, "sessions"))
    request = "req-" + uuid4().hex
    queued = await rpc(steward, "open", host_id=host, request_id=request)
    check(queued["pending"] is True, "queued open reply malformed")
    check(len(await rpc(run.owner, "sessions")) == before,
          "unapproved open created a session")
    ref = f"steward/{request}"
    listed = await rpc(run.owner, "approval_list")
    item = next((i for i in listed["items"] if i["request_id"] == ref), None)
    check(item is not None and item["op"] == "open" and item["host_id"] == host,
          "open approval item missing or wrong host")
    opened = await rpc(run.owner, "approval_decide", request_id=ref, decision="approve")
    sid, epoch = opened["session_id"], opened["epoch"]
    replay = await rpc(run.owner, "approval_decide", request_id=ref, decision="approve")
    check(replay == opened, "repeated open approval did not replay")
    sessions = await rpc(run.owner, "sessions")
    check(any(s["session_id"] == sid for s in sessions),
          "approved open did not create a session")

    request = "req-" + uuid4().hex
    queued = await rpc(steward, "set_host_tags", host_id=host,
                       tags="prod, edge", request_id=request)
    check(queued["pending"] is True, "queued set_host_tags reply malformed")
    ref = f"steward/{request}"
    item = next((i for i in (await rpc(run.owner, "approval_list"))["items"]
                 if i["request_id"] == ref), None)
    check(item is not None and item["op"] == "set_host_tags"
          and item["request"]["tags"] == "prod, edge",
          "set_host_tags approval item missing or snapshot incomplete")
    await rpc(run.owner, "approval_decide", request_id=ref, decision="approve")
    host_row = next(h for h in await rpc(run.owner, "hosts") if h["id"] == host)
    check(host_row["tags"] == "prod,edge", "approved set_host_tags did not update tags")

    request = "req-" + uuid4().hex
    queued = await rpc(steward, "close", session_id=sid, epoch=epoch, request_id=request)
    check(queued["pending"] is True, "queued close reply malformed")
    ref = f"steward/{request}"
    item = next((i for i in (await rpc(run.owner, "approval_list"))["items"]
                 if i["request_id"] == ref), None)
    check(item is not None and item["op"] == "close" and item["session_id"] == sid,
          "close approval item missing or wrong session")
    closed = await rpc(run.owner, "approval_decide", request_id=ref, decision="approve")
    check(closed["session_id"] == sid and closed["status"] == "ended",
          "approved close did not end the session")
    print("PASS  Open, host tags and close queued for approval and applied once")


async def output_ops(run, host, codex):
    opened = await rpc(run.owner, "open", host_id=host)
    sid, epoch = opened["session_id"], opened["epoch"]
    state = await e2e.observe(run.owner, sid, "PROMPT 1")
    tail = await rpc(run.owner, "tail", session_id=sid, lines=2)
    check(tail["session_id"] == sid and 1 <= len(tail["lines"]) <= 2
          and any("PROMPT 1" in line for line in tail["lines"]),
          "tail did not return the latest screen lines")
    found = await rpc(run.owner, "search", session_id=sid, query="prompt", max_results=1)
    check(found["total_matches"] >= 1 and len(found["matches"]) == 1
          and "PROMPT 1" in found["matches"][-1]["text"]
          and found["matches"][-1]["line"] >= 1,
          "search did not find the prompt line")
    await rpc(run.owner, "share", session_id=sid, epoch=epoch, to="codex")
    via_mcp = await rpc(codex, "tail", session_id=sid, lines=2)
    check(via_mcp["session_id"] == sid, "MCP connector tail failed")
    await rpc(codex, "search", session_id=sid, query="PROMPT")
    await rpc(codex, "wait", session_id=sid, after=state["seq"], timeout_ms=100)

    seq = state["seq"]
    quiet = await rpc(run.owner, "wait", session_id=sid, after=seq, timeout_ms=250)
    check(quiet["changed"] is False and quiet["timed_out"] is True and quiet["seq"] == seq,
          "wait on a quiet session did not time out")
    pending = asyncio.create_task(
        rpc(run.owner, "wait", session_id=sid, after=seq, timeout_ms=5000))
    await asyncio.sleep(0.1)
    await rpc(run.owner, "input", session_id=sid, epoch=epoch, data="first\r")
    woke = await pending
    check(woke["changed"] is True and woke["timed_out"] is False
          and "ANSWER first=1" in woke["screen"],
          "wait did not wake on new output")
    await rpc(run.owner, "tail", session_id=sid, lines=0, deny="INVALID_ARGUMENT")
    await rpc(run.owner, "search", session_id=sid, query="", deny="INVALID_ARGUMENT")
    await rpc(run.owner, "wait", session_id=sid, timeout_ms=100, deny="INVALID_ARGUMENT")
    await rpc(run.owner, "wait", session_id=sid, after=seq, timeout_ms=60001,
              deny="INVALID_ARGUMENT")
    await rpc(run.owner, "close", session_id=sid, epoch=epoch)
    print("PASS  tail, search and wait read output and woke on new output")


async def other_modes(run, host):
    operator = await agent(run, "classic", "operate", host)
    result = await rpc(operator, "exec", host_id=host, command="pwd")
    check(result["exit_code"] == 0 and result["stdout"].strip() == "/nyoru/fixture"
          and "pending" not in result, "operate exec did not run directly")
    observer = await agent(run, "watcher", "observe", host)
    await rpc(observer, "exec", host_id=host, command="pwd", deny="FORBIDDEN")
    listed = await rpc(run.owner, "approval_list")
    check(listed["items"] == [], "observe or operate modes queued work")
    print("PASS  Operate executed directly and observe stayed read-only without queueing")


async def run_test(options):
    suffix = ".exe" if os.name == "nt" else ""
    binaries = {name: options.bin_dir.resolve() / (name + suffix)
                for name in ("nyoru", "nyoru-worker", "nyorud")}
    check(all(path.is_file() and os.access(path, os.X_OK) for path in binaries.values()),
          "missing Nyoru executable in --bin-dir")
    with tempfile.TemporaryDirectory(prefix="nyoru-approval-") as temp:
        async with AsyncExitStack() as stack:
            run = e2e.Runtime(Path(temp).resolve(), binaries, stack)
            fixture = await run.fixture()
            await run.start_worker()
            await run.start_daemon()
            host, codex = await e2e.setup(run, fixture, options.auth)
            await queue_and_approve(run, host)
            await queue_and_deny(run, host)
            await queue_and_revoke(run, host)
            await queue_and_expire(run, host)
            await session_boundary(run, host)
            await control_boundary(run, host)
            await output_ops(run, host, codex)
            await other_modes(run, host)
    print("PASS  Temporary runtimes removed")
    return 0


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bin-dir", type=Path, default=e2e.ROOT / "target/debug")
    parser.add_argument("--auth", choices=("key", "password"), default="key")
    try:
        return asyncio.run(run_test(parser.parse_args()))
    except e2e.Failure as exc:
        print(f"FAIL  {exc}", file=sys.stderr)
    except TimeoutError:
        print("FAIL  Timeout, no write was retried", file=sys.stderr)
    except KeyboardInterrupt:
        print("STOP  Interrupted", file=sys.stderr)
    except Exception as exc:
        print(f"FAIL  {type(exc).__name__} during isolated approval test", file=sys.stderr)
    return 1


if __name__ == "__main__":
    sys.exit(main())
