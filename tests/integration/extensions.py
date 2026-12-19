"""Permission-bounded extension surface (Q43, milestone 3): op-bounded identities.

An extension is an external-program identity reusing the agent verifier
mechanism: the owner creates it with an allowed_ops boundary, and the
issued token may only call ops inside that boundary. Calls outside the
boundary are FORBIDDEN, disabling the extension refuses every call with
EXTENSION_DISABLED until it is re-enabled, and removing it revokes the
token outright. Boundaries must be non-empty known ops (unknown or
duplicated entries are refused with INVALID_ARGUMENT), and the
management ops stay owner-only: agent tokens get FORBIDDEN. No SSH
fixture is started.

Use the fixture venv with python -I tests/integration/extensions.py.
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
# e2e.WRITES covers the CLI naming face; extension management writes are
# op-face operations that must carry a request_id receipt.
WRITES = e2e.WRITES | {"extension_add", "extension_enable", "extension_remove"}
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
    # Argument-error cases inspect the full reply envelope.
    async with asyncio.timeout(e2e.WAIT):
        return await send(body)


async def add_host(run, name):
    host = await rpc(run.owner, "add_host", name=name, host=e2e.LOOPBACK,
                     port=22, username="ext", fingerprint=FINGERPRINT,
                     auth={"kind": "password", "secret": "unused"})
    return host["id"]


def token_face(run, token):
    """An HTTP face bound to one token (extension or agent)."""
    face = copy(run)
    face.muse_token = token

    async def send(body):
        face.port = run.port
        return await face.muse(body)

    return send


async def boundary(run):
    """The issued token calls ops inside its boundary and nothing else."""
    made = await rpc(run.owner, "extension_add", name="export-sync",
                     allowed_ops=["whoami", "hosts", "sessions"])
    check(made["id"].startswith("ext-") and made["token"],
          "extension_add did not issue an ext- id and a token")
    send = token_face(run, made["token"])

    who = await rpc(send, "whoami")
    check(who["id"] == made["id"] and who["role"] == "operate",
          "the extension token does not resolve to its ext- identity")
    check(await rpc(send, "hosts") == [],
          "boundary op hosts was not callable with an empty host grant")
    await rpc(send, "sessions")
    await rpc(send, "agents", deny="FORBIDDEN")
    await rpc(send, "memory", deny="FORBIDDEN")
    await rpc(send, "extension_list", deny="FORBIDDEN")
    print("PASS  Extension token calls boundary ops only; management stays owner-only")
    return made


async def validation(run):
    """Boundaries must be non-empty known ops without duplicates."""
    await rpc(run.owner, "extension_add", name="bad", allowed_ops=["hosts", "not_an_op"],
              deny="INVALID_ARGUMENT")
    await rpc(run.owner, "extension_add", name="bad", allowed_ops=[], deny="INVALID_ARGUMENT")
    await rpc(run.owner, "extension_add", name="bad", allowed_ops=["hosts", "hosts"],
              deny="INVALID_ARGUMENT")
    reply = await raw(run.owner, {"op": "extension_add", "name": "bad",
                                  "allowed_ops": "hosts", "request_id": str(uuid4())})
    check(reply.get("ok") is False and reply.get("code") == "INVALID_ARGUMENT",
          "non-array allowed_ops was not refused")

    made = await rpc(run.owner, "extension_add", name="export-readonly",
                     allowed_ops=["hosts"])
    items = {x["id"]: x for x in (await rpc(run.owner, "extension_list"))["items"]}
    item = items.get(made["id"])
    check(item is not None and item["name"] == "export-readonly"
          and item["allowed_ops"] == ["hosts"] and item["enabled"] is True
          and type(item["created"]) is int,
          "extension_list did not report name/allowed_ops/enabled/created")
    await rpc(run.owner, "extension_remove", id=made["id"])
    print("PASS  Unknown, empty, duplicated and non-array boundaries refused; list reports metadata")


async def toggling(run):
    """A disabled extension refuses every op until it is re-enabled."""
    made = await rpc(run.owner, "extension_add", name="export-toggle",
                     allowed_ops=["whoami"])
    send = token_face(run, made["token"])
    await rpc(send, "whoami")
    await rpc(run.owner, "extension_enable", id=made["id"], enabled=False)
    await rpc(send, "whoami", deny="EXTENSION_DISABLED")
    await rpc(run.owner, "extension_enable", id=made["id"], enabled=True)
    await rpc(send, "whoami")
    await rpc(run.owner, "extension_enable", id="ext-none", enabled=True, deny="NOT_FOUND")
    reply = await raw(run.owner, {"op": "extension_enable", "id": made["id"],
                                  "request_id": str(uuid4())})
    check(reply.get("ok") is False and reply.get("code") == "INVALID_ARGUMENT",
          "extension_enable without a boolean enabled was not refused")
    print("PASS  EXTENSION_DISABLED while disabled, restored after enable; unknown ids NOT_FOUND")
    return made


async def removal(run, made):
    """Removing an extension revokes its token immediately."""
    send = token_face(run, made["token"])
    await rpc(send, "whoami")
    await rpc(run.owner, "extension_remove", id=made["id"])
    await rpc(send, "whoami", deny="FORBIDDEN")
    items = (await rpc(run.owner, "extension_list"))["items"]
    check(not any(x["id"] == made["id"] for x in items),
          "extension_remove left the row in extension_list")
    await rpc(run.owner, "extension_remove", id=made["id"], deny="NOT_FOUND")
    print("PASS  Removed extension token is FORBIDDEN; the row is gone; repeat remove NOT_FOUND")


async def agent_face(run):
    """Management ops are owner-only: agent tokens get FORBIDDEN."""
    host_id = await add_host(run, "ext-witness")
    grant = await rpc(run.owner, "grant", id="codex-ext", label="codex-ext",
                      mode="operate", host_ids=[host_id], ttl_seconds=3600)
    send = token_face(run, grant["token"])
    await rpc(send, "whoami")
    await rpc(send, "extension_list", deny="FORBIDDEN")
    await rpc(send, "extension_add", name="rogue", allowed_ops=["hosts"],
              deny="FORBIDDEN")
    await rpc(send, "extension_enable", id="ext-any", enabled=True, deny="FORBIDDEN")
    await rpc(send, "extension_remove", id="ext-any", deny="FORBIDDEN")
    print("PASS  Agent tokens are FORBIDDEN on all four management ops")


async def run_test(options):
    suffix = ".exe" if os.name == "nt" else ""
    binaries = {name: options.bin_dir.resolve() / (name + suffix)
                for name in ("nyoru", "nyoru-worker", "nyorud")}
    check(all(path.is_file() and os.access(path, os.X_OK) for path in binaries.values()),
          "missing Nyoru executable in --bin-dir")
    with tempfile.TemporaryDirectory(prefix="nyoru-extensions-") as temp:
        async with AsyncExitStack() as stack:
            run = e2e.Runtime(Path(temp).resolve(), binaries, stack)
            await run.start_worker()
            await run.start_daemon()
            made = await boundary(run)
            await validation(run)
            toggle = await toggling(run)
            await removal(run, made)
            await removal(run, toggle)
            await agent_face(run)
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
        print("FAIL  unexpected error during isolated extensions test", file=sys.stderr)
    return 1


if __name__ == "__main__":
    sys.exit(main())
