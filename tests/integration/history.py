"""Run local screen-history checks with the e2e fixture and debug binaries.

Use the fixture venv with python -I tests/integration/history.py. The B09 flow
pushes more lines than the session history keeps, joins during a Chinese
fullscreen and follows the normal screen back incrementally. No user data,
service logs, reply bodies or terminal output are printed.
"""

import argparse
import asyncio
from contextlib import AsyncExitStack
from copy import copy
import json
import os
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
EXTRA_WRITES = {"share", "unshare"}
FLOOD = 10_200  # The normal screen keeps 10,000 history lines.


class Runtime(e2e.Runtime):
    """Fixture with the B09 history overflow, fullscreen and Chinese options."""

    async def fixture(self):
        path = self.base / "fixture.json"
        server = await self.service("fixture", "--ready-file", path, "--exit-on-stdin-close",
                                    "--flood", str(FLOOD), "--alternate-screen", "--chinese",
                                    stdin=e2e.PIPE)
        values = json.loads(await e2e.ready(server, path))
        check(values["host"] == e2e.LOOPBACK and type(values["port"]) is int
              and 0 < values["port"] <= 65535, "invalid fixture endpoint")
        return values


async def rpc(send, op, *, deny=None, **args):
    if op in EXTRA_WRITES:
        args.setdefault("request_id", str(uuid4()))

    async def checked(body):
        result = await send(body)
        if result.get("ok") is False:
            check(set(result) <= {"ok", "code", "message"}, f"{op} denial returned extra data")
        return result

    return await e2e.rpc(checked, op, denied={deny} if deny else (), **args)


async def agent(run, host, name, mode, ttl=3600):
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


async def observe_from(send, sid, after, until):
    # Incremental follow-up from one reader's own cursor, never a mutation.
    async with asyncio.timeout(e2e.WAIT):
        while True:
            state = await rpc(send, "observe", session_id=sid, after=after)
            check(state["session_id"] == sid, "observe returned another session")
            if until in state["screen"] and (until != "DONE " or state["status"] == "ended"):
                return state
            check(state["status"] == "live", "fixture ended before expected output")
            await asyncio.sleep(0.06)


async def latecomer_history(run, host):
    opened = await rpc(run.muse, "open", host_id=host)
    sid, epoch = opened["session_id"], opened["epoch"]
    check(type(epoch) is int and epoch > 0, "invalid new session")
    e2e.metadata(opened, sid, epoch, "muse")

    # 1. The flood scrolls past what the session history can retain.
    live = await e2e.observe(run.muse, sid, "全屏中文界面")
    e2e.metadata(live, sid, epoch, "muse")
    check(live["status"] == "live", "fixture ended during the flood")
    check(live["gap"] is True, "flood did not mark the history as truncated")
    check(live["alt"] is True, "fixture did not enter the fullscreen")
    print("PASS  B09 flood exceeded the history limit, fullscreen entered with a gap flag")

    # 2. A client joining now sees the current Chinese frame, not lost history.
    late = await agent(run, host, "latecomer", "observe")
    await rpc(late, "observe", session_id=sid, deny="FORBIDDEN")
    await rpc(run.owner, "share", session_id=sid, epoch=epoch, to="latecomer")
    full = await rpc(late, "observe", session_id=sid)
    e2e.metadata(full, sid, epoch, "muse")
    check(full["status"] == "live", "fixture ended during the fullscreen")
    check(full["alt"] is True, "latecomer missed the fullscreen")
    check(full["reset"] is True and full["gap"] is True,
          "fresh reader got neither a full snapshot nor an explicit history gap")
    check("全屏中文界面" in full["screen"] and "等待输入" in full["screen"],
          "latecomer missed the current Chinese frame")
    check("LOG" not in full["screen"] and "LOG" not in full["ansi"],
          "fullscreen snapshot leaked the truncated normal-screen history")
    print("PASS  B09 latecomer got the Chinese fullscreen frame with an explicit gap")

    # 3. Once the fullscreen exits, the same reader follows incrementally.
    await rpc(run.muse, "input", session_id=sid, epoch=epoch, data="first\r")
    final = await observe_from(late, sid, full["seq"], "DONE ")
    check(final["status"] == "ended", "fixture did not end after leaving the fullscreen")
    check(final["epoch"] > epoch and final["controller"] is None,
          "ended session did not release control")
    check(final["alt"] is False and final["reset"] is True,
          "incremental read was not redrawn on the normal screen")
    check(final["gap"] is True, "redraw lost the truncated-history gap flag")
    check("DONE " in final["screen"] and "LOG 101" in final["screen"],
          "normal frame was not restored")
    check("全屏中文界面" not in final["screen"], "fullscreen leaked into the normal screen")
    check("LOG 10017" in final["ansi"] and "START" not in final["ansi"],
          "redraw replayed the wrong history window")
    cups = re.findall(r"\x1b\[\d+;\d+H", final["ansi"])
    check(cups and cups[-1] == "\x1b[3;9H", "cursor was not restored on the normal screen")
    print("PASS  B09 incremental read restored the normal screen, history and cursor")


async def run_test(options):
    suffix = ".exe" if os.name == "nt" else ""
    binaries = {name: options.bin_dir.resolve() / (name + suffix)
                for name in ("nyoru", "nyoru-worker", "nyorud")}
    check(all(path.is_file() and os.access(path, os.X_OK) for path in binaries.values()),
          "missing Nyoru executable in --bin-dir")
    with tempfile.TemporaryDirectory(prefix="nyoru-history-") as temp:
        async with AsyncExitStack() as stack:
            run = Runtime(Path(temp).resolve(), binaries, stack)
            fixture = await run.fixture()
            await run.start_worker()
            await run.start_daemon()
            host, _codex = await e2e.setup(run, fixture, options.auth)
            await latecomer_history(run, host)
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
        print(f"FAIL  {type(exc).__name__} during isolated history test", file=sys.stderr)
    return 1


if __name__ == "__main__":
    sys.exit(main())
