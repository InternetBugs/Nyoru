"""Q64. Use a selected restored test identity for a real isolated SSH login."""

import asyncio
from contextlib import AsyncExitStack
import os
from pathlib import Path
import secrets
import sys
import tempfile
from uuid import uuid4

sys.path.insert(0, str(Path(__file__).resolve().parent))
import e2e
from e2e import ROOT, check, rpc
sys.path.pop(0)


async def exercise(source, target, directory):
    ssh = await source.fixture()
    endpoint = dict(host=e2e.LOOPBACK, port=ssh["port"])
    observed = await rpc(source.owner, "probe", **endpoint)
    check(observed["fingerprint"] == ssh["host_fingerprint"], "fixture fingerprint mismatch")
    ids = []
    for name in ("chosen", "excluded"):
        host = await rpc(source.owner, "add_host", **endpoint, name=name,
                         username=ssh["username"], fingerprint=ssh["host_fingerprint"],
                         auth={"kind": "key", "pem": ssh["client_private_key"]})
        ids.append(host["id"])
    selected = ids[0]
    backup_key, vault_key = secrets.token_urlsafe(24), secrets.token_urlsafe(24)
    exported = await rpc(source.owner, "backup_export", request_id=uuid4().hex,
                         dir=str(directory), ids=[selected], passphrase=backup_key)
    check(exported["count"] == 1, "unexpected export count")
    await e2e.stop(source.daemon)
    await e2e.stop(source.worker)
    result = await rpc(target.owner, "backup_restore", request_id=uuid4().hex,
                       path=exported["path"], passphrase=backup_key, vault_passphrase=vault_key)
    check(result["restored"] == [selected] and not result["rejected"], "wrong restore scope")
    await e2e.stop(target.daemon)
    await e2e.stop(target.worker)
    await target.start_worker()
    await target.start_daemon()
    rows = await rpc(target.owner, "hosts")
    check([h["id"] for h in rows] == [selected] and not rows[0]["unlocked"], "wrong locked scope")
    await rpc(target.owner, "open", host_id=selected, denied={"CREDENTIAL_REQUIRED"})
    await rpc(target.owner, "unlock", host_id=selected, vault_passphrase=backup_key,
              request_id=uuid4().hex, denied={"UNLOCK_FAILED"})
    await rpc(target.owner, "unlock", host_id=selected, vault_passphrase=vault_key,
              request_id=uuid4().hex)
    session = await rpc(target.owner, "open", host_id=selected)
    e2e.dialogue(await e2e.observe(target.owner, session["session_id"], "PROMPT 1"), 1)
    print("PASS  Selected identity restored, excluded host absent, vault unlocked after restart")
    print("PASS  Restored key opened the pinned SSH fixture without the source Worker")


async def run():
    suffix = ".exe" if os.name == "nt" else ""
    binaries = {name: ROOT / "target/debug" / (name + suffix)
                for name in ("nyoru", "nyoru-worker", "nyorud")}
    with tempfile.TemporaryDirectory(prefix="nyoru-restore-") as temp:
        async with AsyncExitStack() as stack:
            nodes = []
            for name in ("source", "target"):
                base = Path(temp).resolve() / name
                base.mkdir(mode=0o700)
                runtime = e2e.Runtime(base, binaries, stack)
                await runtime.start_worker()
                await runtime.start_daemon()
                nodes.append(runtime)
            await exercise(*nodes, Path(temp).resolve())


if __name__ == "__main__":
    try:
        asyncio.run(run())
    except e2e.Failure as exc:
        sys.exit(f"FAIL  {exc}")
    except Exception as exc:
        sys.exit(f"FAIL  {type(exc).__name__} in isolated restore test")
