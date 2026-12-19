"""Asset expiry reminders (roadmap milestone 3): owner-only expiry registry.

Reminders are saved, listed in due order and deleted through the
reminder_* ops. Writes follow the request_id journal discipline, a
duplicate save of the same host+due+title is idempotent, observe-mode
agents are refused on every reminder op, forgetting a host cascades the
deletion of its reminders, and past/future due values are stored as-is
(the server never interprets the boundary). No SSH fixture is started.

Use the fixture venv with python -I tests/integration/reminders.py.
"""

import argparse
import asyncio
from contextlib import AsyncExitStack
from copy import copy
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
# e2e.WRITES covers the CLI naming face; reminder writes and forget_host
# are op-face write operations that must carry a request_id receipt.
WRITES = e2e.WRITES | {"reminder_save", "reminder_delete", "forget_host"}
FINGERPRINT = "SHA256:" + "A" * 43


async def rpc(send, op, *, deny=None, **args):
    if op in WRITES and "request_id" not in args:
        args["request_id"] = str(uuid4())
    async with asyncio.timeout(e2e.WAIT):
        reply = await send({"op": op, **args})
    if deny:
        check(reply.get("ok") is False and reply.get("code") == deny,
              f"{op} expected {deny}, got {reply.get('code')}")
        return reply
    check(reply.get("ok") is True and "data" in reply, f"{op} did not succeed")
    return reply["data"]


async def raw(send, body):
    # Receipt and argument cases inspect the full reply envelope.
    async with asyncio.timeout(e2e.WAIT):
        return await send(body)


async def add_host(run, name):
    host = await rpc(run.owner, "add_host", name=name, host=e2e.LOOPBACK,
                     port=22, username="rem", fingerprint=FINGERPRINT,
                     auth={"kind": "password", "secret": "unused"})
    return host["id"]


async def listing(run):
    return (await rpc(run.owner, "reminder_list"))["reminders"]


async def lifecycle(run):
    """Register, list in due order, delete, and refuse a repeat delete."""
    check(await listing(run) == [], "fresh workspace already had reminders")
    host_id = await add_host(run, "rmd-host")

    now = 2000000000
    first = await rpc(run.owner, "reminder_save", host_id=host_id, title="续费域名",
                      note="example.com", due=now + 86400)
    check(first.get("id") and isinstance(first["id"], str), "reminder_save returned no id")
    second = await rpc(run.owner, "reminder_save", host_id=host_id, title="轮换密钥",
                      due=now + 3600)
    third = await rpc(run.owner, "reminder_save", host_id=host_id, title="无备注事项",
                      note="", due=now + 7200)
    check(len({first["id"], second["id"], third["id"]}) == 3,
          "distinct reminders shared an id")

    rows = await listing(run)
    check([r["id"] for r in rows] == [second["id"], third["id"], first["id"]],
          "reminder_list is not ordered by due ascending")
    check(rows[0]["title"] == "轮换密钥" and rows[0]["due"] == now + 3600
          and rows[0]["host_id"] == host_id and rows[0]["note"] == "",
          "listed reminder fields mismatch")
    check(all(isinstance(r["created"], int) and r["created"] > 0 for r in rows),
          "reminder rows lack a created timestamp")
    check(rows[2]["note"] == "example.com", "optional note was lost")

    deleted = await rpc(run.owner, "reminder_delete", id=first["id"])
    check(deleted == {"deleted": True}, "reminder_delete reply mismatch")
    await rpc(run.owner, "reminder_delete", id=first["id"], deny="NOT_FOUND")
    check(first["id"] not in [r["id"] for r in await listing(run)],
          "deleted reminder is still listed")
    print("PASS  Register → list in due order → delete → NOT_FOUND on repeat")
    return host_id


async def duplicates(run, host_id):
    """Same host+due+title is idempotent; any other field change is new."""
    body = {"op": "reminder_save", "host_id": host_id, "title": "续费域名", "due": 1999999999}
    saved = await raw(run.owner, {**body, "request_id": str(uuid4())})
    check(saved.get("ok") is True, "first duplicate save failed")
    original = saved["data"]["id"]
    # A fresh receipt with identical content: same id, no duplicate row.
    again = await raw(run.owner, {**body, "request_id": str(uuid4())})
    check(again.get("ok") is True and again["data"]["id"] == original,
          "identical reminder_save created a new id instead of returning the original")
    rows = [r for r in await listing(run) if r["title"] == "续费域名" and r["due"] == 1999999999]
    check(len(rows) == 1, "identical save duplicated the reminder row")
    # Same title, different due: a separate entry.
    other = await rpc(run.owner, "reminder_save", host_id=host_id, title="续费域名",
                      due=1999999998)
    check(other["id"] != original, "different due did not create a new reminder")
    print("PASS  Identical saves are idempotent by host+due+title; due changes make new rows")
    return original


async def journal(run, reminder_id):
    """Writes journal the request_id; replays do not rerun, missing receipts refused."""
    body = {"op": "reminder_delete", "id": reminder_id}
    receipt = str(uuid4())
    reply = await raw(run.owner, {**body, "request_id": receipt})
    check(reply.get("ok") is True, "journaled reminder_delete did not succeed")
    # Replay the same receipt: already settled, never executed again.
    settled = await raw(run.owner, {**body, "request_id": receipt})
    check(settled.get("ok") is False and settled.get("code") == "RECORDED",
          "replayed reminder_delete receipt was executed again")

    missing = await raw(run.owner, {"op": "reminder_save", "host_id": "any", "title": "x", "due": 1})
    check(missing.get("ok") is False and missing.get("code") == "INVALID_ARGUMENT",
          "reminder_save without request_id was not refused")
    print("PASS  reminder writes carry request_id receipts and never rerun")


async def observe_face(run, host_id):
    """Every reminder op is owner-only: observe grants get FORBIDDEN."""
    grant = await rpc(run.owner, "grant", id="watcher", label="watcher", mode="observe",
                      host_ids=[host_id], ttl_seconds=3600)
    client = copy(run)
    client.muse_token = grant["token"]

    async def send(body):
        client.port = run.port
        return await client.muse(body)

    who = await rpc(send, "whoami")
    check(who["role"] == "observe", "watcher grant is not observe mode")
    await rpc(send, "reminder_list", deny="FORBIDDEN")
    await rpc(send, "reminder_save", host_id=host_id, title="越权", due=1, deny="FORBIDDEN")
    await rpc(send, "reminder_delete", id="none", deny="FORBIDDEN")
    print("PASS  Observe grants are FORBIDDEN on all three reminder ops")


async def cascade(run, host_id):
    """forget_host removes the host's reminders."""
    keep = await rpc(run.owner, "reminder_save", host_id=host_id, title="保留", due=123)
    gone = await add_host(run, "rmd-doomed")
    await rpc(run.owner, "reminder_save", host_id=gone, title="随主机消失", due=456)
    check(any(r["host_id"] == gone for r in await listing(run)),
          "reminder for the doomed host is missing before forget_host")
    await rpc(run.owner, "forget_host", host_id=gone)
    rows = await listing(run)
    check(not any(r["host_id"] == gone for r in rows),
          "forget_host did not cascade reminder deletion")
    check(any(r["id"] == keep["id"] for r in rows),
          "forget_host deleted another host's reminder")
    print("PASS  forget_host cascaded the deletion of that host's reminders only")


async def boundaries(run, host_id):
    """Past and future due values are stored verbatim; the server never filters."""
    past = await rpc(run.owner, "reminder_save", host_id=host_id, title="已过期", due=1)
    far = await rpc(run.owner, "reminder_save", host_id=host_id, title="远期", due=4102444800)
    rows = {r["id"]: r for r in await listing(run)}
    check(rows[past["id"]]["due"] == 1 and rows[far["id"]]["due"] == 4102444800,
          "due values were not stored verbatim")
    for bad in ({"host_id": host_id, "title": "x", "due": "soon"},
                {"host_id": host_id, "title": "x"},
                {"host_id": host_id, "due": 5},
                {"title": "x", "due": 5},
                {"host_id": "no-such-host", "title": "x", "due": 5}):
        bad = dict(bad, request_id=str(uuid4()))
        reply = await raw(run.owner, {"op": "reminder_save", **bad})
        check(reply.get("ok") is False
              and reply.get("code") in {"INVALID_ARGUMENT", "NOT_FOUND"},
              "malformed reminder_save was not refused")
    reply = await raw(run.owner, {"op": "reminder_delete", "id": 5, "request_id": str(uuid4())})
    check(reply.get("ok") is False and reply.get("code") == "INVALID_ARGUMENT",
          "non-string reminder id was not refused")
    print("PASS  Past/future due stored verbatim; malformed arguments refused")


async def run_test(options):
    suffix = ".exe" if os.name == "nt" else ""
    binaries = {name: options.bin_dir.resolve() / (name + suffix)
                for name in ("nyoru", "nyoru-worker", "nyorud")}
    check(all(path.is_file() and os.access(path, os.X_OK) for path in binaries.values()),
          "missing Nyoru executable in --bin-dir")
    with tempfile.TemporaryDirectory(prefix="nyoru-reminders-") as temp:
        async with AsyncExitStack() as stack:
            run = e2e.Runtime(Path(temp).resolve(), binaries, stack)
            await run.start_worker()
            await run.start_daemon()
            host_id = await lifecycle(run)
            original = await duplicates(run, host_id)
            await journal(run, original)
            await observe_face(run, host_id)
            await cascade(run, host_id)
            await boundaries(run, host_id)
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
        print("FAIL  unexpected error during isolated reminders test", file=sys.stderr)
    return 1


if __name__ == "__main__":
    sys.exit(main())
