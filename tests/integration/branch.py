"""Run local Worker branch-session checks with the e2e fixture and debug binaries.

Use the fixture venv with python -I tests/integration/branch.py. A branch is a
second independent SSH process on the same host with shared lineage. No user
data, service logs or reply bodies are printed.
"""

import argparse
import asyncio
import os
from contextlib import AsyncExitStack
from copy import copy
from pathlib import Path
import re
import sys
import tempfile
from uuid import uuid4

# Isolated Python (-I) omits the script directory. Load the sibling helper only.
sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parent))
import e2e
sys.path.pop(0)

check = e2e.check
# branch is a write op outside the e2e receipt set; it needs a fresh receipt.
EXTRA_WRITES = {"branch"}


async def rpc(send, op, *, deny=None, **args):
    if op in EXTRA_WRITES:
        args.setdefault("request_id", "req-" + uuid4().hex)

    async def checked(body):
        result = await send(body)
        if result.get("ok") is False:
            check(set(result) <= {"ok", "code", "message"},
                  f"{op} denial returned extra data")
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


def pid_of(identity):
    # dialogue() strips spaces, so the identity arrives as one packed token.
    match = re.search(r"pid=([1-9][0-9]*)", identity)
    check(match, "fixture identity is missing its process id")
    return int(match[1])


async def item_of(send, sid, **fields):
    listed = await rpc(send, "sessions")
    match = next((s for s in listed if s["session_id"] == sid), None)
    check(match is not None, "sessions list lost a known session")
    for key, value in fields.items():
        check(match[key] == value, f"sessions item has wrong {key}")
    return match


async def independence(run, host):
    owner, muse = run.owner, run.muse
    opened = await rpc(muse, "open", host_id=host)
    sid, epoch = opened["session_id"], opened["epoch"]
    e2e.metadata(opened, sid, epoch, "muse")
    check(opened["parent"] is None and opened["children"] == [],
          "a fresh session must not claim lineage")
    first = await e2e.observe(muse, sid, "PROMPT 1")
    identity = e2e.dialogue(first, 1)
    check(pid_of(identity) > 0, "parent identity is missing its pid")
    print("PASS  Root SSH session opened without lineage")

    # Branch after a resize: the child inherits the parent's current size only.
    await rpc(muse, "resize", session_id=sid, epoch=epoch, cols=100, rows=30)
    sized = await e2e.observe(muse, sid, "PROMPT 1")
    check(sized["cols"] == 100 and sized["rows"] == 30, "resize did not take effect")
    branched = await rpc(muse, "branch", session_id=sid)
    child, child_epoch = branched["session_id"], branched["epoch"]
    e2e.metadata(branched, child, child_epoch, "muse")
    check(child != sid, "branch reused the parent session id")
    check(branched["parent"] == sid, "branch lost its parent lineage")
    check(branched["children"] == [], "a fresh branch must not have children")
    check(branched["cols"] == 100 and branched["rows"] == 30,
          "branch did not inherit the parent terminal size")
    print("PASS  Branch opened with parent lineage and the current terminal size")

    child_first = await e2e.observe(muse, child, "PROMPT 1")
    child_identity = e2e.dialogue(child_first, 1)
    check(child_identity != identity, "branch reused the parent SSH connection")
    check(pid_of(child_identity) != pid_of(identity),
          "branch shares the parent shell process")
    print("PASS  Branch runs an independent SSH process and connection")

    # Lineage is queryable from both faces, in lists and in single fetches.
    for send in (owner, muse):
        await item_of(send, sid, parent=None, children=[child])
        await item_of(send, child, parent=sid, children=[])
        detail = await rpc(send, "session", session_id=child)
        check(detail["parent"] == sid and detail["children"] == []
              and detail["cols"] == 100, "session detail lost the branch lineage")
    print("PASS  Lineage visible through sessions and session for owner and agent")

    # Closing the parent leaves the branch fully usable.
    await rpc(muse, "close", session_id=sid, epoch=epoch)
    dead = await rpc(muse, "observe", session_id=sid)
    check(dead["status"] == "ended", "closed parent is still live")
    detail = await rpc(owner, "session", session_id=sid)
    check(detail["children"] == [child], "ended parent lost its branch list")
    answer = await rpc(muse, "input", session_id=child, epoch=child_epoch, data="first\r")
    e2e.metadata(answer, child, child_epoch, "muse")
    second = await e2e.observe(muse, child, "PROMPT 2")
    e2e.dialogue(second, 2, child_identity)
    print("PASS  Branch stayed usable after the parent session closed")
    return sid, child, child_epoch, child_identity


async def observe_mode_denied(run, host, child):
    observer = await agent(run, "watcher", "observe", host)
    # The observer never joined the session, so both the visibility rule and the
    # write-face rule must refuse the branch with the same denial.
    await rpc(observer, "branch", session_id=child, deny="FORBIDDEN")
    await rpc(observer, "branch", session_id="missing", deny="FORBIDDEN")
    print("PASS  Observe grant cannot branch another instance's session")


async def approval_flow(run, host):
    approver = await agent(run, "gate", "approve", host)
    # Open runs directly for approve grants, so gate owns a session it can branch.
    opened = await rpc(approver, "open", host_id=host)
    gsid, gepoch = opened["session_id"], opened["epoch"]
    e2e.metadata(opened, gsid, gepoch, "gate")
    e2e.dialogue(await e2e.observe(approver, gsid, "PROMPT 1"), 1)
    await rpc(approver, "resize", session_id=gsid, epoch=gepoch, cols=100, rows=30)

    request = "req-" + uuid4().hex
    queued = await rpc(approver, "branch", session_id=gsid, request_id=request)
    check(queued["pending"] is True and queued["request_id"] == request
          and queued["expires"] > 0, "queued branch reply malformed")
    again = await rpc(approver, "branch", session_id=gsid, request_id=request)
    check(again == queued, "pending re-poll changed the queued reply")

    ref = f"gate/{request}"
    listed = await rpc(run.owner, "approval_list")
    item = next((i for i in listed["items"] if i["request_id"] == ref), None)
    check(item is not None and item["op"] == "branch" and item["agent"] == "gate"
          and item["session_id"] == gsid and item["request"]["session_id"] == gsid
          and item["request"]["request_id"] == request,
          "branch approval item missing or snapshot incomplete")
    check(item["expires"] > item["created"], "branch approval has no validity window")

    decided = await rpc(run.owner, "approval_decide", request_id=ref, decision="approve")
    grand, grand_epoch = decided["session_id"], decided["epoch"]
    e2e.metadata(decided, grand, grand_epoch, "gate")
    check(grand != gsid and decided["parent"] == gsid and decided["children"] == [],
          "approved branch lost its lineage")
    check(decided["cols"] == 100, "approved branch lost the inherited terminal size")
    fetched = await rpc(approver, "branch", session_id=gsid, request_id=request)
    check(fetched == decided, "agent re-poll did not replay the recorded branch")
    replay = await rpc(run.owner, "approval_decide", request_id=ref, decision="approve")
    check(replay == decided, "repeated approval decision did not replay")
    empty = await rpc(run.owner, "approval_list")
    check(all(i["request_id"] != ref for i in empty["items"]),
          "decided branch still listed as pending")
    await item_of(run.owner, gsid, parent=None, children=[grand])
    print("PASS  Queued branch listed, approved once and replayed by both faces")

    denied_request = "req-" + uuid4().hex
    await rpc(approver, "branch", session_id=gsid, request_id=denied_request)
    denied = await rpc(run.owner, "approval_decide",
                       request_id=f"gate/{denied_request}", decision="deny")
    check(denied == {"request_id": denied_request, "denied": True},
          "branch denial reply malformed")
    await rpc(approver, "branch", session_id=gsid, request_id=denied_request,
              deny="APPROVAL_DENIED")
    await item_of(run.owner, gsid, parent=None, children=[grand])
    print("PASS  Denied branch replayed its denial and created nothing")

    # Closing the approved branch leaves its own parent session usable.
    await rpc(approver, "close", session_id=grand, epoch=grand_epoch)
    ended = await rpc(approver, "observe", session_id=grand)
    check(ended["status"] == "ended", "closed branch is still live")
    detail = await rpc(run.owner, "session", session_id=gsid)
    check(detail["children"] == [grand], "closed branch vanished from its parent")
    survived = await e2e.observe(approver, gsid, "PROMPT 1")
    check(survived["status"] == "live", "branch close ended its parent session")
    print("PASS  Closing a branch left its parent session live")


async def branch_close_is_independent(run, muse, child, child_epoch, child_identity):
    # Muse closes its own second branch, then the parent still finishes.
    extra = await rpc(muse, "branch", session_id=child)
    twin, twin_epoch = extra["session_id"], extra["epoch"]
    e2e.metadata(extra, twin, twin_epoch, "muse")
    twin_state = await e2e.observe(muse, twin, "PROMPT 1")
    twin_identity = e2e.dialogue(twin_state, 1)
    check(pid_of(twin_identity) != pid_of(child_identity),
          "second branch shares the parent shell process")
    await rpc(muse, "close", session_id=twin, epoch=twin_epoch)
    detail = await rpc(run.owner, "session", session_id=child)
    check(detail["children"] == [twin], "closed branch vanished from its parent")
    await rpc(muse, "input", session_id=child, epoch=child_epoch, data="second\r")
    final = await e2e.observe(muse, child, "DONE ")
    e2e.dialogue(final, 3, child_identity)
    print("PASS  Parent session stayed usable after its branch closed")


async def run_test(options):
    suffix = ".exe" if os.name == "nt" else ""
    binaries = {name: options.bin_dir.resolve() / (name + suffix)
                for name in ("nyoru", "nyoru-worker", "nyorud")}
    check(all(path.is_file() and os.access(path, os.X_OK) for path in binaries.values()),
          "missing Nyoru executable in --bin-dir")
    with tempfile.TemporaryDirectory(prefix="nyoru-branch-") as temp:
        async with AsyncExitStack() as stack:
            run = e2e.Runtime(Path(temp).resolve(), binaries, stack)
            fixture = await run.fixture()
            await run.start_worker()
            await run.start_daemon()
            host, _ = await e2e.setup(run, fixture, options.auth)
            sid, child, child_epoch, child_identity = await independence(run, host)
            await observe_mode_denied(run, host, child)
            await approval_flow(run, host)
            await branch_close_is_independent(run, run.muse, child, child_epoch, child_identity)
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
        print(f"FAIL  {type(exc).__name__} during isolated branch test", file=sys.stderr)
    return 1


if __name__ == "__main__":
    sys.exit(main())
