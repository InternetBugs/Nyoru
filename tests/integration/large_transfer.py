"""Resumable chunked SFTP upload and download over the Worker API."""

import argparse
import asyncio
import base64
import hashlib
import os
import sqlite3
import sys
import tempfile
from contextlib import AsyncExitStack
from pathlib import Path
from uuid import uuid4

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parent))
import e2e
sys.path.pop(0)

check = e2e.check
WRITES = {"file_upload", "file_transfer_start", "file_transfer_chunk",
          "file_transfer_finish", "file_transfer_cancel", "unlock", "shutdown"}
CHUNK = 300 * 1024


async def rpc(send, op, *, deny=None, **args):
    if op in WRITES:
        args.setdefault("request_id", str(uuid4()))
    async with asyncio.timeout(e2e.WAIT):
        result = await send({"op": op, **args})
    check(result.get("code") != "RESULT_UNKNOWN", f"{op} RESULT_UNKNOWN, stopped without retry")
    if deny:
        codes = (deny,) if isinstance(deny, str) else tuple(deny)
        check(result.get("ok") is False and result.get("code") in codes,
              f"{op} denial code mismatch: {result.get('code')}")
        return None
    check(result.get("ok") is True and "data" in result,
          f"{op} did not succeed: {result.get('code')}")
    return result["data"]


def b64(data):
    return base64.b64encode(data).decode()


async def restart(run, *, crash=False, edit=None):
    if crash:
        run.worker.kill()
    else:
        await rpc(run.owner, "shutdown")
    await asyncio.wait_for(run.worker.wait(), e2e.WAIT)
    await e2e.stop(run.daemon)
    if edit:
        with sqlite3.connect(run.home / "workspace.sqlite3") as db:
            edit(db)
        db.close()
    await run.start_worker()
    await run.start_daemon()


async def run_test(options):
    suffix = ".exe" if os.name == "nt" else ""
    binaries = {name: options.bin_dir.resolve() / (name + suffix)
                for name in ("nyoru", "nyoru-worker", "nyorud")}
    check(all(path.is_file() and os.access(path, os.X_OK) for path in binaries.values()),
          "missing Nyoru executable in --bin-dir")
    with tempfile.TemporaryDirectory(prefix="nyoru-large-transfer-") as temp:
        async with AsyncExitStack() as stack:
            run = e2e.Runtime(Path(temp).resolve(), binaries, stack)
            fixture = await run.fixture()
            await run.start_worker()
            await run.start_daemon()
            host, _ = await e2e.setup(run, fixture, options.auth)
            root = Path(fixture["sftp_root"])

            payload = bytes((i * 31 + 7) % 256 for i in range(5 * 1024 * 1024 + 137))
            digest = hashlib.sha256(payload).hexdigest()
            started = await rpc(run.muse, "file_transfer_start", host_id=host,
                                path="large-upload.bin", direction="upload", size=len(payload),
                                overwrite=True, sha256=digest)
            tid = started["transfer_id"]
            check(started["chunk_size"] == 512 * 1024, "wrong transfer chunk limit")
            # Send two ranges out of order, then query the confirmed ranges before continuing.
            pieces = [(offset, payload[offset:offset + CHUNK])
                      for offset in range(0, len(payload), CHUNK)]
            first, second = pieces[0], pieces[1]
            await rpc(run.muse, "file_transfer_chunk", transfer_id=tid,
                      host_id=host, offset=second[0], data_b64=b64(second[1]))
            await rpc(run.muse, "file_transfer_chunk", transfer_id=tid,
                      host_id=host, offset=first[0], data_b64=b64(first[1]))
            status = await rpc(run.muse, "file_transfer_status", host_id=host, transfer_id=tid)
            check(len(status["confirmed"]) >= 1 and not status["complete"],
                  "status did not expose confirmed upload ranges")
            await restart(run)
            restored = await rpc(run.muse, "file_transfer_status", host_id=host, transfer_id=tid)
            check(restored["confirmed"] == status["confirmed"] and not restored["complete"],
                  "Worker restart did not restore confirmed transfer ranges")
            print("PASS  Worker restart restores the resumable upload contract and ranges")
            auth = ({"kind": "key", "pem": fixture["client_private_key"]}
                    if options.auth == "key" else
                    {"kind": "password", "secret": fixture["password"]})
            await rpc(run.muse, "file_transfer_chunk", host_id=host, transfer_id=tid,
                      offset=2 * CHUNK, data_b64=b64(b"x"), deny="CREDENTIAL_REQUIRED")
            await rpc(run.owner, "unlock", host_id=host, auth=auth)
            for offset, chunk in pieces[2:]:
                await rpc(run.muse, "file_transfer_chunk", transfer_id=tid,
                          host_id=host, offset=offset, data_b64=b64(chunk))
            finished = await rpc(run.muse, "file_transfer_finish", host_id=host, transfer_id=tid,
                                 sha256=digest)
            check(finished["complete"] and finished["size"] == len(payload),
                  "upload did not finish with the expected size")
            check((root / "large-upload.bin").read_bytes() == payload,
                  "chunked upload changed the bytes")
            check(not any(p.name.startswith(".nyoru-") for p in root.iterdir()),
                  "completed upload left a temporary part")
            print("PASS  Upload above 2 MiB uses out-of-order confirmed chunks and verified promotion")

            download = await rpc(run.muse, "file_transfer_start", host_id=host,
                                 path="large-upload.bin", direction="download", size=len(payload))
            did = download["transfer_id"]
            restored = bytearray(len(payload))
            for offset in range(0, len(payload), CHUNK):
                length = min(CHUNK, len(payload) - offset)
                piece = await rpc(run.muse, "file_transfer_chunk", transfer_id=did,
                                  host_id=host, offset=offset, length=length)
                data = base64.b64decode(piece["data_b64"])
                check(data == payload[offset:offset + length], "download chunk changed bytes")
                restored[offset:offset + length] = data
                if offset == 0:
                    await restart(run, crash=True)
                    progress = await rpc(run.muse, "file_transfer_status", host_id=host, transfer_id=did)
                    check(progress["confirmed"] == [[0, length]], "download progress lost on crash")
                    await rpc(run.muse, "file_transfer_status", host_id=host, transfer_id=tid,
                              deny="NOT_FOUND")
                    await rpc(run.owner, "unlock", host_id=host, auth=auth)
            await rpc(run.muse, "file_transfer_finish", host_id=host, transfer_id=did,
                      sha256=hashlib.sha256(restored).hexdigest())
            check(bytes(restored) == payload, "resumed download did not reconstruct the file")
            print("PASS  Chunked download verifies the remote version and final SHA-256")

            cancelled = await rpc(run.muse, "file_transfer_start", host_id=host,
                                  path="cancelled.bin", direction="upload", size=2 * CHUNK,
                                  overwrite=True)
            await rpc(run.muse, "file_transfer_chunk", transfer_id=cancelled["transfer_id"],
                      host_id=host, offset=0, data_b64=b64(b"x" * CHUNK))
            await rpc(run.muse, "file_transfer_cancel", host_id=host,
                      transfer_id=cancelled["transfer_id"])
            check(not (root / "cancelled.bin").exists()
                  and not any(p.name.startswith(".nyoru-") for p in root.iterdir()),
                  "cancelled upload left remote data")
            print("PASS  Cancel removes the temporary upload without creating the destination")

            pinned = await rpc(run.muse, "file_transfer_start", host_id=host,
                               path="pinned.bin", direction="upload", size=3,
                               sha256=hashlib.sha256(b"one").hexdigest())
            args = dict(host_id=host, transfer_id=pinned["transfer_id"])
            await rpc(run.muse, "file_transfer_chunk", **args, offset=0, data_b64=b64(b"two"))
            await rpc(run.muse, "file_transfer_finish", **args, deny="TRANSFER_HASH_MISMATCH",
                      sha256=hashlib.sha256(b"two").hexdigest())
            check(not (root / "pinned.bin").exists(), "finish replaced the original hash")
            await rpc(run.muse, "file_transfer_cancel", **args)
            print("PASS  Finish cannot override the SHA-256 supplied at start")

            await rpc(run.muse, "file_upload", host_id=host, path="conflict.bin",
                      content_b64=b64(b"old-version"))
            current = await rpc(run.muse, "file_read", host_id=host, path="conflict.bin")
            conflict = await rpc(run.muse, "file_transfer_start", host_id=host,
                                 path="conflict.bin", direction="upload", size=3,
                                 overwrite=True, expected_version=current["version"])
            await rpc(run.muse, "file_upload", host_id=host, path="conflict.bin",
                      content_b64=b64(b"new-version-with-a-different-size"))
            await rpc(run.muse, "file_transfer_chunk", host_id=host,
                      transfer_id=conflict["transfer_id"], offset=0, data_b64=b64(b"new"))
            await rpc(run.muse, "file_transfer_finish", host_id=host,
                      transfer_id=conflict["transfer_id"], sha256=hashlib.sha256(b"new").hexdigest(),
                      deny="SFTP_CONFLICT")
            check((root / "conflict.bin").read_bytes() == b"new-version-with-a-different-size",
                  "version conflict overwrote the newer remote file")
            await rpc(run.muse, "file_transfer_cancel", host_id=host,
                      transfer_id=conflict["transfer_id"])
            print("PASS  Expected-version conflict preserves the newer remote file")

            await rpc(run.muse, "file_upload", host_id=host, path="replace.bin",
                      content_b64=b64(b"before"))
            replacement = b"after-transfer-with-a-different-size"
            replaced = await rpc(run.muse, "file_transfer_start", host_id=host,
                                 path="replace.bin", direction="upload", size=len(replacement),
                                 overwrite=True)
            await rpc(run.muse, "file_transfer_chunk", host_id=host,
                      transfer_id=replaced["transfer_id"], offset=0, data_b64=b64(replacement))
            await rpc(run.muse, "file_transfer_finish", host_id=host,
                      transfer_id=replaced["transfer_id"],
                      sha256=hashlib.sha256(replacement).hexdigest())
            check((root / "replace.bin").read_bytes() == replacement,
                  "overwrite transfer did not replace the destination")
            print("PASS  Completed upload replaces an existing destination only after verification")

            await rpc(run.muse, "file_upload", host_id=host, path="race.bin",
                      content_b64=b64(b"before-race"))
            race = await rpc(run.muse, "file_transfer_start", host_id=host,
                             path="race.bin", direction="upload", size=3,
                             overwrite=True)
            await rpc(run.muse, "file_transfer_chunk", host_id=host,
                      transfer_id=race["transfer_id"], offset=0, data_b64=b64(b"new"))
            await rpc(run.muse, "file_upload", host_id=host, path="race.bin",
                      content_b64=b64(b"changed-during-transfer"))
            await rpc(run.muse, "file_transfer_finish", host_id=host,
                      transfer_id=race["transfer_id"], sha256=hashlib.sha256(b"new").hexdigest(),
                      deny="SFTP_CONFLICT")
            check((root / "race.bin").read_bytes() == b"changed-during-transfer",
                  "an overwrite transfer replaced a file changed after it started")
            await rpc(run.muse, "file_transfer_cancel", host_id=host,
                      transfer_id=race["transfer_id"])
            print("PASS  Overwrite transfer refuses a destination changed after start")

            await rpc(run.muse, "file_transfer_start", host_id=host,
                      path="../escape.bin", direction="download", size=1,
                      deny="INVALID_ARGUMENT")
            print("PASS  Transfer paths reject traversal before SSH I/O")

            active = {}
            for name in ("missing", "short", "unconfirmed", "pending", "damaged"):
                job = await rpc(run.muse, "file_transfer_start", host_id=host,
                                path=name, direction="upload", size=6)
                active[name] = dict(host_id=host, transfer_id=job["transfer_id"])
                await rpc(run.muse, "file_transfer_chunk", **active[name],
                          offset=0, data_b64=b64(b"abc"))

            def part(name):
                return root / (".nyoru-" + active[name]["transfer_id"] + ".part")

            def interrupted(db):
                part("missing").unlink()
                part("short").write_bytes(b"a")
                # Simulate remote write before SQLite ack, then interrupted final rename.
                part("unconfirmed").write_bytes(b"abcdef")
                part("pending").write_bytes(b"abcdef")
                part("pending").rename(root / "pending")
                db.execute("UPDATE transfers SET committing=1, ranges='[[0,6]]' WHERE path='pending'")
                db.execute("UPDATE transfers SET ranges='broken' WHERE path='damaged'")

            await restart(run, crash=True, edit=interrupted)
            await rpc(run.owner, "unlock", host_id=host, auth=auth)
            for stale in (did, cancelled["transfer_id"], active["damaged"]["transfer_id"]):
                await rpc(run.muse, "file_transfer_status", host_id=host, transfer_id=stale,
                          deny="NOT_FOUND")
            for name, code in (("missing", "SFTP_NOT_FOUND"), ("short", "SFTP_CONFLICT")):
                await rpc(run.muse, "file_transfer_chunk", **active[name],
                          offset=3, data_b64=b64(b"def"), deny=code)
                await rpc(run.muse, "file_transfer_cancel", **active[name])
            await rpc(run.muse, "file_transfer_chunk", **active["unconfirmed"],
                      offset=3, data_b64=b64(b"def"))
            await rpc(run.muse, "file_transfer_finish", **active["unconfirmed"],
                      sha256=hashlib.sha256(b"abcdef").hexdigest())
            pending = await rpc(run.muse, "file_transfer_status", **active["pending"])
            check(pending["result_unknown"] and not pending["complete"], "unknown commit lost")
            reply = await run.muse(dict(op="file_transfer_finish", request_id=uuid4().hex,
                                        **active["pending"]))
            check(reply.get("code") == "RESULT_UNKNOWN" and (root / "pending").read_bytes() == b"abcdef",
                  "uncertain rename was retried")
            print("PASS  Crash recovery isolates corrupt rows, lost parts and uncertain promotion")
    print("PASS  Temporary runtimes removed")


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--bin-dir", type=Path, default=e2e.ROOT / "target/debug")
    parser.add_argument("--auth", choices=("key", "password"), default="key")
    try:
        return asyncio.run(run_test(parser.parse_args())) or 0
    except e2e.Failure as exc:
        print(f"FAIL  {exc}", file=sys.stderr)
    except TimeoutError:
        print("FAIL  Timeout, no write was retried", file=sys.stderr)
    except KeyboardInterrupt:
        print("STOP  Interrupted", file=sys.stderr)
    return 1


if __name__ == "__main__":
    sys.exit(main())
