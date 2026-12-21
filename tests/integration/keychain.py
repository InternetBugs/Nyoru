"""Windows or desktop-session system credential store acceptance."""

import argparse
import asyncio
import os
import sys
import tempfile
from contextlib import AsyncExitStack
from pathlib import Path
from uuid import uuid4

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parent))
import e2e
import peers
sys.path.pop(0)

check = e2e.check


async def rpc(send, op, *, deny=None, **args):
    if op in {"add_host", "unlock", "lock", "forget_host", "shutdown", "circle_unlock"}:
        args.setdefault("request_id", str(uuid4()))
    async with asyncio.timeout(e2e.WAIT):
        reply = await send({"op": op, **args})
    if deny:
        check(reply.get("ok") is False and reply.get("code") == deny,
              f"{op} did not return the expected denial")
        return None
    if op == "add_host" and reply.get("code") == "KEYCHAIN_UNAVAILABLE":
        print("BLOCK  System credential store unavailable in this desktop session")
        return None
    check(reply.get("ok") is True and "data" in reply,
          f"{op} did not succeed: {reply.get('code')}")
    return reply["data"]


async def run_test(options):
    suffix = ".exe" if os.name == "nt" else ""
    binaries = {name: options.bin_dir.resolve() / (name + suffix)
                for name in ("nyoru", "nyoru-worker", "nyorud")}
    check(all(path.is_file() and os.access(path, os.X_OK) for path in binaries.values()),
          "missing Nyoru executable in --bin-dir")
    with tempfile.TemporaryDirectory(prefix="nyoru-keychain-") as temp:
        async with AsyncExitStack() as stack:
            run = e2e.Runtime(Path(temp).resolve(), binaries, stack)
            fixture = await run.fixture()
            await run.start_worker()
            await run.start_daemon()
            await rpc(run.owner, "probe", host=e2e.LOOPBACK, port=fixture["port"])
            host = await rpc(
                run.owner,
                "add_host",
                name="system-keychain-fixture",
                host=e2e.LOOPBACK,
                port=fixture["port"],
                username=fixture["username"],
                fingerprint=fixture["host_fingerprint"],
                auth={"kind": "key", "pem": fixture["client_private_key"]},
                system_keychain=True,
            )
            if host is None:
                print("BLOCK  System credential store unavailable in this desktop session")
                return 0
            check(host.get("keychain") is True and host.get("unlocked") is True,
                  "host was not marked as a system-keychain credential")
            hid = host["id"]
            first_hosts = await run.owner({"op": "hosts"})
            check(first_hosts.get("ok") is True, f"hosts failed: {first_hosts.get('code')} worker={run.worker.returncode}")
            check(first_hosts["data"][0]["unlocked"] is True,
                  "hosts could not read the newly added keychain host")
            await rpc(run.owner, "lock", host_id=hid)
            check(run.worker.returncode is None, "Worker exited after system-keychain lock")
            locked_reply = await run.owner({"op": "hosts"})
            check(locked_reply.get("ok") is True,
                  f"hosts after lock failed: {locked_reply.get('code')} worker={run.worker.returncode}")
            locked = locked_reply["data"][0]
            check(locked["unlocked"] is False and locked.get("keychain") is True,
                  "lock did not clear the in-memory key while retaining the keychain marker")
            await rpc(run.owner, "unlock", host_id=hid)
            unlocked_reply = await run.owner({"op": "hosts"})
            check(unlocked_reply.get("ok") is True,
                  f"hosts after unlock failed: {unlocked_reply.get('code')} worker={run.worker.returncode}")
            unlocked = unlocked_reply["data"][0]
            check(unlocked["unlocked"] is True, "system keychain unlock did not restore the credential")

            await rpc(run.owner, "shutdown")
            await asyncio.wait_for(run.worker.wait(), e2e.WAIT)
            await e2e.stop(run.daemon)
            await run.start_worker()
            await run.start_daemon()
            restored_reply = await run.owner({"op": "hosts"})
            check(restored_reply.get("ok") is True,
                  f"hosts after restart failed: {restored_reply.get('code')} worker={run.worker.returncode}")
            restored = restored_reply["data"][0]
            check(restored["unlocked"] is True and restored.get("keychain") is True,
                  "Worker restart did not restore the system credential")
            await rpc(run.owner, "forget_host", host_id=hid)
            check(not await rpc(run.owner, "hosts"), "forgotten keychain host remained in the catalog")

            temporary = await rpc(
                run.owner, "add_host", name="circle-vault", host=e2e.LOOPBACK,
                port=fixture["port"], username=fixture["username"], fingerprint=fixture["host_fingerprint"],
                auth={"kind": "key", "pem": fixture["client_private_key"]},
            )
            check(not (await rpc(run.owner, "circle_info"))["auto_unlock"], "auto unlock default")
            try:
                await rpc(run.owner, "circle_unlock", enabled=True)
                await peers.restart_worker_only(run)
                check((await rpc(run.owner, "hosts"))[0]["unlocked"], "per-device automatic unlock failed")
                stored = b"".join(path.read_bytes() for path in run.home.glob("workspace.sqlite3*"))
                check(fixture["client_private_key"].encode() not in stored, "plain credential in database")
            finally:
                await rpc(run.owner, "circle_unlock", enabled=False)
            await peers.restart_worker_only(run)
            check(not (await rpc(run.owner, "hosts"))[0]["unlocked"], "auto unlock persisted after disable")
            await rpc(run.owner, "forget_host", host_id=temporary["id"])
            print("PASS  Per-device vault restored after restart, disabling cleared the stored credential")
    print("PASS  Platform keychain entry survives lock and Worker restart, then is removed with the host")


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--bin-dir", type=Path, default=e2e.ROOT / "target/debug")
    try:
        return asyncio.run(run_test(parser.parse_args())) or 0
    except e2e.Failure as exc:
        print(f"FAIL  {exc}", file=sys.stderr)
    except TimeoutError:
        print("FAIL  Timeout", file=sys.stderr)
    return 1


if __name__ == "__main__":
    sys.exit(main())
