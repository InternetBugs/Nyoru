"""Local terminal acceptance test: local_open PTY sessions, no SSH fixture started."""

import argparse
import asyncio
from contextlib import AsyncExitStack
import os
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

WRITES = {"local_open", "input", "resize", "close", "dismiss"}


async def rpc(send, op, **args):
    if op in WRITES:
        args.setdefault("request_id", str(uuid4()))
    return await e2e.rpc(send, op, **args)


async def open_local(send, request_id=None, *, shell="default"):
    args = {"shell": shell, "cols": 92, "rows": 30}
    if request_id is not None:
        args["request_id"] = request_id
    return await rpc(send, "local_open", **args)


async def snapshot(send, sid):
    state = await rpc(send, "observe", session_id=sid)
    check(state["session_id"] == sid, "observe returned another session")
    check(state["kind"] == "local", "local session lost its kind marker")
    return state


async def wait_screen(send, sid, marker, occurrences):
    async with asyncio.timeout(e2e.WAIT):
        while True:
            state = await snapshot(send, sid)
            if state["screen"].count(marker) >= occurrences:
                return state
            check(state["status"] == "live", "local PTY ended before expected output")
            await asyncio.sleep(0.06)


async def wait_ended(send, sid):
    async with asyncio.timeout(e2e.WAIT):
        while True:
            state = await snapshot(send, sid)
            if state["status"] == "ended":
                return state
            await asyncio.sleep(0.06)


async def echo(send, sid, epoch, marker):
    # The shell echoes the typed line, then the output: the marker must appear twice.
    await rpc(send, "input", session_id=sid, epoch=epoch, data=f"echo {marker}\r")
    return await wait_screen(send, sid, marker, 2)


async def listing(run):
    owner = run.owner
    request_id = str(uuid4())
    opened = await open_local(owner, request_id)
    replay = await open_local(owner, request_id)
    sid, epoch = opened["session_id"], opened["epoch"]
    check(sid and type(epoch) is int and epoch > 0, "invalid local_open reply")
    check(replay == opened, "duplicate local_open did not return the saved result")
    check(opened["kind"] == "local" and opened["host_id"] == "local",
          "local session markers missing")
    check(opened["status"] == "live" and opened["controller"] == "owner",
          "local session is not live for the owner")
    sessions = await rpc(owner, "sessions")
    local = [s for s in sessions if s["session_id"] == sid]
    check(len(local) == 1 and local[0]["kind"] == "local" and local[0]["host_id"] == "local",
          "sessions list does not show exactly one marked local session")
    print("PASS  local_open created one live session, replay reused the receipt")
    return sid, epoch


async def dialogue(run, sid, epoch):
    owner = run.owner
    marker = "nyoru-local-" + uuid4().hex[:12]
    first = await echo(owner, sid, epoch, marker)
    await rpc(owner, "resize", session_id=sid, epoch=epoch, cols=80, rows=24)
    followup = "nyoru-local-" + uuid4().hex[:12]
    second = await echo(owner, sid, epoch, followup)
    check(second["seq"] > first["seq"], "output did not advance after resize")
    print("PASS  echo roundtrip worked and the session survived a resize")


async def concurrency(run, sid):
    owner = run.owner
    other = await open_local(owner)
    sid2, epoch2 = other["session_id"], other["epoch"]
    check(sid2 != sid and other["kind"] == "local", "invalid second local session")
    marker = "nyoru-local-" + uuid4().hex[:12]
    await echo(owner, sid2, epoch2, marker)
    first, second = await snapshot(owner, sid), await snapshot(owner, sid2)
    check(marker in second["screen"] and marker not in first["screen"],
          "concurrent local sessions leaked output into each other")
    return sid2, epoch2


async def teardown(run, sid, epoch, sid2, epoch2):
    owner = run.owner
    await rpc(owner, "close", session_id=sid, epoch=epoch)
    closed = await wait_ended(owner, sid)
    check(closed["status"] == "ended", "close did not end the first local session")
    await rpc(owner, "input", session_id=sid2, epoch=epoch2, data="exit\r")
    exited = await wait_ended(owner, sid2)
    check(exited["status"] == "ended", "second local PTY did not end after exit")
    print("PASS  close terminated one process, exit ended the other PTY")
    for ended in (sid, sid2):
        await rpc(owner, "dismiss", session_id=ended)
    sessions = await rpc(owner, "sessions")
    check(sessions == [], "sessions were not cleared after dismiss")
    print("PASS  ended local sessions dismissed, sessions list is empty")


async def run_test(options):
    suffix = ".exe" if os.name == "nt" else ""
    binaries = {name: options.bin_dir.resolve() / (name + suffix)
                for name in ("nyoru", "nyoru-worker", "nyorud")}
    check(all(path.is_file() and path.stat().st_mode & 0o111 for path in binaries.values()),
          "missing Nyoru executable in --bin-dir")
    with tempfile.TemporaryDirectory(prefix="nyoru-local-") as temp:
        async with AsyncExitStack() as stack:
            run = e2e.Runtime(Path(temp).resolve(), binaries, stack)
            await run.start_worker()
            await run.start_daemon()
            sid, epoch = await listing(run)
            await dialogue(run, sid, epoch)
            sid2, epoch2 = await concurrency(run, sid)
            await teardown(run, sid, epoch, sid2, epoch2)
    print("PASS  Temporary runtimes removed")
    return 0


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bin-dir", type=Path, default=e2e.ROOT / "target/debug")
    try:
        return asyncio.run(run_test(parser.parse_args()))
    except e2e.Failure as exc:
        print(f"FAIL  {exc}", file=sys.stderr)
    except TimeoutError:
        print("FAIL  Timeout, no write was retried", file=sys.stderr)
    except KeyboardInterrupt:
        print("STOP  Interrupted", file=sys.stderr)
    except Exception:
        import traceback
        traceback.print_exc()
        print("FAIL  unexpected error during isolated local terminal test", file=sys.stderr)
    return 1


if __name__ == "__main__":
    sys.exit(main())
