"""Run local SFTP checks with the e2e fixture and debug binaries.

Use the fixture venv with python -I tests/integration/sftp.py. A disposable
SFTP chroot serves the directory, read and write checks. The fixture dies mid
write for the unknown-outcome check. No user data is printed.
"""

import argparse
import asyncio
import base64
from contextlib import AsyncExitStack
from copy import copy
import json
import os
from pathlib import Path
import secrets
import subprocess
import sys
import tempfile
from uuid import uuid4

# Isolated Python (-I) omits the script directory. Load the sibling helper only.
sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parent))
import e2e
sys.path.pop(0)

check = e2e.check
EXTRA_WRITES = {"file_write", "lock", "unlock"}

HELLO = b"Hello from the fixture\n"
CHINESE = "你好，Nyoru SFTP 测试。\n"


class Runtime(e2e.Runtime):
    """Keep the disposable server handle so the mid-write kill can reach it."""

    async def service(self, name, *args, **kwargs):
        child = await super().service(name, *args, **kwargs)
        if name == "fixture":
            self.ssh_server = child
        return child


async def rpc(send, op, *, deny=None, **args):
    if op in EXTRA_WRITES:
        args.setdefault("request_id", str(uuid4()))

    async def checked(body):
        result = await send(body)
        if result.get("ok") is False:
            check(set(result) <= {"ok", "code", "message"}, f"{op} denial returned extra data")
        return result

    codes = (deny,) if isinstance(deny, str) else (deny or ())
    return await e2e.rpc(checked, op, denied=codes, **args)


async def agent(run, host, name, mode):
    grant = await rpc(run.owner, "grant", id=name, label=name, mode=mode,
                      host_ids=[host], ttl_seconds=3600)
    client = copy(run)
    client.muse_token = grant["token"]

    async def send(body):
        client.port = run.port
        return await client.muse(body)

    return send


def b64(raw: bytes) -> str:
    return base64.b64encode(raw).decode()


async def add_host(run, fixture, name):
    await rpc(run.owner, "probe", host=e2e.LOOPBACK, port=fixture["port"])
    return await rpc(run.owner, "add_host", name=name, host=e2e.LOOPBACK,
                     port=fixture["port"], username=fixture["username"],
                     fingerprint=fixture["host_fingerprint"],
                     auth={"kind": "key", "pem": fixture["client_private_key"]})


async def listing_and_reads(run, host, codex):
    listing = await rpc(run.muse, "file_list", host_id=host, path=".")
    entries = {entry["name"]: entry for entry in listing["entries"]}
    check(sorted(entries) == ["hello.txt", "sub", "中文.txt"],
          "unexpected directory listing")
    check(entries["hello.txt"]["is_dir"] is False and entries["hello.txt"]["size"] == len(HELLO),
          "hello.txt has wrong attributes")
    check(entries["sub"]["is_dir"] is True, "sub is not a directory")
    check(entries["中文.txt"]["size"] == len(CHINESE.encode()),
          "中文.txt has wrong size")

    hello = await rpc(run.muse, "file_read", host_id=host, path="hello.txt")
    check(base64.b64decode(hello["data"]) == HELLO and hello["size"] == len(HELLO),
          "text file did not round-trip")
    chinese = await rpc(run.muse, "file_read", host_id=host, path="中文.txt")
    check(base64.b64decode(chinese["data"]).decode() == CHINESE,
          "Chinese UTF-8 content did not round-trip")
    nested = await rpc(codex, "file_read", host_id=host, path="sub/nested.txt")
    check(base64.b64decode(nested["data"]) == b"nested file\n",
          "MCP agent could not read a nested file")
    listing = await rpc(codex, "file_list", host_id=host, path="sub")
    check([entry["name"] for entry in listing["entries"]] == ["nested.txt"],
          "MCP agent could not list a nested directory")
    print("PASS  file_list and file_read round-trip text, UTF-8 and nested paths")


async def write_roundtrip(run, root, host):
    payload = "Nyoru 写入测试 \x00\r\n\xff".encode()
    written = await rpc(run.muse, "file_write", host_id=host, path="written.txt",
                       data=b64(payload))
    check(written["size"] == len(payload), "file_write reported the wrong size")
    back = await rpc(run.muse, "file_read", host_id=host, path="written.txt")
    check(base64.b64decode(back["data"]) == payload, "written bytes did not round-trip")
    check((root / "written.txt").read_bytes() == payload,
          "SFTP write did not land in the chroot")

    await rpc(run.muse, "file_write", host_id=host, path="written.txt",
              data=b64(b"new"), deny="SFTP_FILE_EXISTS")
    check((root / "written.txt").read_bytes() == payload, "refused write still changed the file")
    await rpc(run.muse, "file_write", host_id=host, path="written.txt",
              data=b64(b"replaced"), overwrite=True)
    replaced = await rpc(run.muse, "file_read", host_id=host, path="written.txt")
    check(base64.b64decode(replaced["data"]) == b"replaced", "overwrite did not replace")

    body = {"op": "file_write", "host_id": host, "path": "receipt.txt",
            "data": b64(b"once"), "request_id": str(uuid4())}
    first = await run.muse(dict(body))
    check(first.get("ok") is True, "receipt write failed")
    second = await run.muse(dict(body))
    check(first == second, "duplicate request_id did not return the original receipt")
    journal = await rpc(run.muse, "operation", id=body["request_id"])
    check(journal["op"] == "file_write" and journal["status"] == "RECORDED",
          "receipt write was not recorded")
    print("PASS  file_write round-trips bytes, refuses without overwrite and replays receipts")


async def concurrent_edit(run, root, host):
    # A reads version v1, B writes v2, A's write with v1 must be refused.
    await rpc(run.muse, "file_write", host_id=host, path="shared.txt",
              data=b64(b"editor A draft\n"))
    first = await rpc(run.muse, "file_read", host_id=host, path="shared.txt")
    v1 = first["version"]
    check(isinstance(v1, str) and v1, "file_read did not return a version marker")

    b_data = b"editor B rewrote everything\n"
    await rpc(run.muse, "file_write", host_id=host, path="shared.txt",
              data=b64(b_data), overwrite=True)
    v2 = (await rpc(run.muse, "file_read", host_id=host, path="shared.txt"))["version"]
    check(v2 != v1, "concurrent write did not change the version marker")

    await rpc(run.muse, "file_write", host_id=host, path="shared.txt",
              data=b64(b"editor A stale\n"), overwrite=True,
              expected_version=v1, deny="SFTP_CONFLICT")
    check((root / "shared.txt").read_bytes() == b_data,
          "conflicting write changed the file content")

    await rpc(run.muse, "file_write", host_id=host, path="shared.txt",
              data=b64(b"editor A fresh\n"), overwrite=True, expected_version=v2)
    check((root / "shared.txt").read_bytes() == b"editor A fresh\n",
          "write with the current version did not land")

    # Omitting expected_version keeps the old unconditional behavior.
    await rpc(run.muse, "file_write", host_id=host, path="shared.txt",
              data=b64(b"unconditional\n"), overwrite=True)
    check((root / "shared.txt").read_bytes() == b"unconditional\n",
          "write without expected_version was not unconditional")
    print("PASS  Concurrent edits conflict on stale versions and pass on fresh ones")


async def boundary(run, root, host):
    # The chroot never resolves outside its own tree, relative or absolute.
    secret = run.base / "outside-secret.txt"
    secret.write_bytes(b"outside the chroot\n")
    refused = ("SFTP_NOT_FOUND", "SFTP_PERMISSION", "SFTP_FAILED")
    await rpc(run.muse, "file_read", host_id=host, path="../outside-secret.txt", deny=refused)
    await rpc(run.muse, "file_read", host_id=host, path=str(secret), deny=refused)
    await rpc(run.muse, "file_list", host_id=host, path=str(run.base), deny=refused)
    await rpc(run.muse, "file_write", host_id=host, path=str(secret), data=b64(b"x"), deny=refused)
    check(secret.read_bytes() == b"outside the chroot\n", "boundary write escaped the chroot")
    print("PASS  Paths outside the SFTP root were refused")


async def authorization(run, fixture, host):
    viewer = await agent(run, host, "sftp-viewer", "observe")
    for op, args in (("file_list", {}), ("file_read", {"path": "hello.txt"}),
                     ("file_write", {"path": "denied.txt", "data": b64(b"no")})):
        await rpc(viewer, op, host_id=host, deny="FORBIDDEN", **args)
    other = await add_host(run, fixture, "nyoru-fixture-b")
    outsider = await agent(run, other["id"], "sftp-outsider", "operate")
    for op, args in (("file_list", {}), ("file_read", {"path": "hello.txt"}),
                     ("file_write", {"path": "denied.txt", "data": b64(b"no")})):
        await rpc(outsider, op, host_id=host, deny="FORBIDDEN", **args)
    print("PASS  Observe grants and other hosts' agents cannot use file ops")


async def locked_credentials(run, fixture):
    phrase = secrets.token_urlsafe(24)
    sealed = await rpc(run.owner, "add_host", name="sealed-fixture", host=e2e.LOOPBACK,
                      port=fixture["port"], username=fixture["username"],
                      fingerprint=fixture["host_fingerprint"],
                      auth={"kind": "key", "pem": fixture["client_private_key"]},
                      vault_passphrase=phrase)
    hid = sealed["id"]
    check(sealed["protected"] and sealed["unlocked"], "sealed fixture host not unlocked initially")
    holder = await agent(run, hid, "vault-agent", "operate")
    await rpc(run.owner, "lock", host_id=hid)
    await rpc(holder, "file_list", host_id=hid, path=".", deny="CREDENTIAL_REQUIRED")
    await rpc(holder, "file_read", host_id=hid, path="hello.txt", deny="CREDENTIAL_REQUIRED")
    await rpc(holder, "file_write", host_id=hid, path="locked.txt", data=b64(b"x"),
              deny="CREDENTIAL_REQUIRED")
    await rpc(run.owner, "unlock", host_id=hid, vault_passphrase=secrets.token_urlsafe(24),
              deny="UNLOCK_FAILED")
    await rpc(run.owner, "unlock", host_id=hid, vault_passphrase=phrase)
    listing = await rpc(holder, "file_list", host_id=hid, path=".")
    check("hello.txt" in {entry["name"] for entry in listing["entries"]},
          "sealed host did not recover file access after unlock")
    print("PASS  Locked credentials blocked file ops until the vault unlock")


async def disconnect_unknown(run):
    # A second fixture stalls every SFTP write so the kill lands mid write.
    path = run.base / "fixture-disconnect.json"
    server = await run.service("fixture", "--ready-file", path, "--exit-on-stdin-close",
                               "--sftp-write-delay", "3", stdin=subprocess.PIPE)
    run.ssh_server2 = server
    values = json.loads(await e2e.ready(server, path))
    host = await add_host(run, values, "disconnect-fixture")
    big = b64(bytes(256 * 1024))
    request = str(uuid4())
    task = asyncio.create_task(run.owner(
        dict(op="file_write", host_id=host["id"], path="big.bin", data=big, request_id=request)))
    await asyncio.sleep(0.5)
    await e2e.stop(run.ssh_server2)
    lost = await task
    check(lost.get("ok") is False and lost.get("code") == "RESULT_UNKNOWN" and "data" not in lost,
          "mid-write disconnect did not report RESULT_UNKNOWN")
    journal = await rpc(run.owner, "operation", id=request)
    check(journal["status"] == "RESULT_UNKNOWN", "journal did not keep the unknown outcome")
    print("PASS  Disconnect during file_write returned RESULT_UNKNOWN without retries")


async def run_test(options):
    suffix = ".exe" if os.name == "nt" else ""
    binaries = {name: options.bin_dir.resolve() / (name + suffix)
                for name in ("nyoru", "nyoru-worker", "nyorud")}
    check(all(path.is_file() and os.access(path, os.X_OK) for path in binaries.values()),
          "missing Nyoru executable in --bin-dir")
    with tempfile.TemporaryDirectory(prefix="nyoru-sftp-") as temp:
        async with AsyncExitStack() as stack:
            run = Runtime(Path(temp).resolve(), binaries, stack)
            fixture = await run.fixture()
            await run.start_worker()
            await run.start_daemon()
            host, codex = await e2e.setup(run, fixture, options.auth)
            root = Path(fixture["sftp_root"])
            check((root / "hello.txt").is_file(), "fixture did not seed the SFTP root")
            await listing_and_reads(run, host, codex)
            await write_roundtrip(run, root, host)
            await concurrent_edit(run, root, host)
            await boundary(run, root, host)
            await authorization(run, fixture, host)
            await locked_credentials(run, fixture)
            await disconnect_unknown(run)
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
    except Exception:
        import traceback
        traceback.print_exc()
        print(f"FAIL  unexpected error during isolated SFTP test", file=sys.stderr)
    return 1


if __name__ == "__main__":
    sys.exit(main())
