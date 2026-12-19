"""Full file management over SFTP: mkdir, rename, delete, upload, download.

Runs the same fixture as sftp.py and prints only fixed PASS lines.
"""

import argparse
import asyncio
import base64
import json
import os
import sys
import tempfile
from contextlib import AsyncExitStack
from copy import copy
from pathlib import Path
from uuid import uuid4

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parent))
import e2e
sys.path.pop(0)

check = e2e.check
WRITES = {"grant", "file_write", "file_mkdir", "file_rename", "file_delete",
          "file_upload"}

LIMIT = 2 * 1024 * 1024


class Runtime(e2e.Runtime):
    """Plain runtime; nothing extra to keep alive here."""


async def rpc(send, op, *, deny=None, **args):
    if op in WRITES:
        args.setdefault("request_id", str(uuid4()))
    async with asyncio.timeout(e2e.WAIT):
        result = await send({"op": op, **args})
    check(result.get("code") != "RESULT_UNKNOWN", f"{op} RESULT_UNKNOWN, stopped without retry")
    codes = (deny,) if isinstance(deny, str) else (deny or ())
    if codes:
        check(result.get("ok") is False and result.get("code") in codes,
              f"{op} expected {'/'.join(codes)} but got {result.get('code')}: "
              f"{result.get('message')}")
        check(set(result) <= {"ok", "code", "message"}, f"{op} denial returned extra data")
        return None
    check(result.get("ok") is True and "data" in result,
          f"{op} did not succeed: {result.get('code')}: {result.get('message')}")
    return result["data"]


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


def unb64(raw: str) -> bytes:
    return base64.b64decode(raw)


async def add_host(run, fixture, name):
    await rpc(run.owner, "probe", host=e2e.LOOPBACK, port=fixture["port"])
    return await rpc(run.owner, "add_host", name=name, host=e2e.LOOPBACK,
                     port=fixture["port"], username=fixture["username"],
                     fingerprint=fixture["host_fingerprint"],
                     auth={"kind": "key", "pem": fixture["client_private_key"]})


async def mkdir_rename_delete(run, root, host):
    made = await rpc(run.muse, "file_mkdir", host_id=host, path="full-dir")
    check(made["created"] is True, "file_mkdir did not report created")
    check((root / "full-dir").is_dir(), "mkdir did not create the directory")

    renamed = await rpc(run.muse, "file_rename", host_id=host, path="full-dir",
                        to="full-dir-2")
    check(renamed["renamed"] is True, "file_rename did not report renamed")
    check(not (root / "full-dir").exists() and (root / "full-dir-2").is_dir(),
          "rename did not move the directory")

    # Empty directory deletes; a non-empty one is refused with NOT_EMPTY.
    deleted = await rpc(run.muse, "file_delete", host_id=host, path="full-dir-2")
    check(deleted["deleted"] is True, "file_delete did not report deleted")
    check(not (root / "full-dir-2").exists(), "empty directory was not removed")

    await rpc(run.muse, "file_mkdir", host_id=host, path="full-keep")
    await rpc(run.muse, "file_write", host_id=host, path="full-keep/inside.txt",
              data=b64(b"kept\n"))
    await rpc(run.muse, "file_delete", host_id=host, path="full-keep", deny="NOT_EMPTY")
    check((root / "full-keep" / "inside.txt").is_file(),
          "non-empty delete removed content despite NOT_EMPTY")

    await rpc(run.muse, "file_delete", host_id=host, path="full-keep/inside.txt")
    await rpc(run.muse, "file_delete", host_id=host, path="full-keep")
    check(not (root / "full-keep").exists(), "emptied directory was not removed")
    print("PASS  mkdir, rename and delete round-trip; non-empty delete refused with NOT_EMPTY")


async def missing_paths(run, root, host):
    await rpc(run.muse, "file_mkdir", host_id=host, path="full-miss/sub",
              deny=("NOT_FOUND", "SFTP_NOT_FOUND", "SFTP_FAILED", "SFTP_PERMISSION"))
    await rpc(run.muse, "file_delete", host_id=host, path="full-missing.txt",
              deny=("NOT_FOUND", "SFTP_NOT_FOUND"))
    await rpc(run.muse, "file_rename", host_id=host, path="full-missing.txt",
              to="full-else.txt", deny=("NOT_FOUND", "SFTP_NOT_FOUND"))
    await rpc(run.muse, "file_upload", host_id=host, path="full-missing/deep.bin",
              content_b64=b64(b"x"), deny=("NOT_FOUND", "SFTP_NOT_FOUND", "SFTP_FAILED"))
    await rpc(run.muse, "file_download", host_id=host, path="full-missing.txt",
              deny=("NOT_FOUND", "SFTP_NOT_FOUND"))
    print("PASS  Missing paths are refused with NOT_FOUND family codes")


async def upload_download(run, root, host):
    # Non-UTF-8 bytes survive the base64 round trip untouched.
    payload = bytes(range(256)) + "你好，Nyoru 上传测试。\n".encode() + b"\x00\xff\xfe"
    uploaded = await rpc(run.muse, "file_upload", host_id=host, path="updown.bin",
                        content_b64=b64(payload))
    check(uploaded["written"] == len(payload), "file_upload reported the wrong size")
    check((root / "updown.bin").read_bytes() == payload, "uploaded bytes did not land")
    back = await rpc(run.muse, "file_download", host_id=host, path="updown.bin")
    check(back["size"] == len(payload)
          and base64.b64decode(back["content_b64"]) == payload,
          "downloaded bytes differ from the uploaded payload")

    # Optional expected marker: stale markers refuse, current ones pass.
    await rpc(run.muse, "file_upload", host_id=host, path="updown.bin",
              content_b64=b64(b"stale"), expected="9:1", deny="SFTP_CONFLICT")
    check((root / "updown.bin").read_bytes() == payload,
          "conflicting upload changed the file")
    await rpc(run.muse, "file_upload", host_id=host, path="fresh.bin",
              content_b64=b64(b"fresh\n"))
    await rpc(run.muse, "file_upload", host_id=host, path="fresh.bin",
              content_b64=b64(b"again\n"))
    check((root / "fresh.bin").read_bytes() == b"again\n",
          "upload without expected did not overwrite")
    print("PASS  upload and download round-trip binary bytes and conflict on stale markers")


async def size_limits(run, root, host):
    big = b"x" * (LIMIT + 1)
    await rpc(run.muse, "file_upload", host_id=host, path="too-big.bin",
              content_b64=b64(big), deny="INVALID_ARGUMENT")
    check(not (root / "too-big-bin").exists(), "oversized upload landed on the server")
    await rpc(run.muse, "file_upload", host_id=host, path="boundary.bin",
              content_b64=b64(big[:LIMIT]))
    check((root / "boundary.bin").stat().st_size == LIMIT, "2 MiB upload was refused")
    boundary = await rpc(run.muse, "file_download", host_id=host, path="boundary.bin")
    check(boundary["size"] == LIMIT and unb64(boundary["content_b64"]) == big[:LIMIT],
          "2 MiB download was truncated or corrupted")
    # file_download refuses files above 2 MiB; put one straight into the
    # chroot since no allowed op can place a file that large.
    with open(root / "oversized.bin", "wb") as handle:
        handle.write(big)
    await rpc(run.muse, "file_download", host_id=host, path="oversized.bin",
              deny="FILE_TOO_LARGE")
    # Exactly 2 MiB via the CLI proves the raised transport cap does not
    # truncate requests that stay inside the business limit.
    reply = await cli_rpc(run, {"op": "file_upload", "host_id": host, "path": "cli.bin",
                                "content_b64": b64(big[:LIMIT]), "request_id": str(uuid4())})
    check(reply.get("ok") is True and reply["data"]["written"] == LIMIT,
          "2 MiB CLI upload was refused or truncated")
    with open(root / "cli.bin", "rb") as handle:
        check(handle.read() == big[:LIMIT], "2 MiB CLI upload changed the bytes")
    print("PASS  Uploads above 2 MiB are INVALID_ARGUMENT, downloads report FILE_TOO_LARGE")


async def cli_rpc(run, body):
    child = await run.spawn("nyoru", "rpc", "--stdin", token=run.muse_token,
                            stdin=e2e.PIPE, stdout=e2e.PIPE)
    try:
        raw, _ = await child.communicate(e2e.encode(body))
    finally:
        await e2e.stop(child)
    reply = json.loads(raw)
    check((child.returncode == 0) == (reply.get("ok") is True), "CLI exit status mismatch")
    return reply


async def authorization(run, fixture, host):
    viewer = await agent(run, host, "sftp-full-viewer", "observe")
    for op, args in (("file_list", {}),
                     ("file_download", {"path": "hello.txt"}),
                     ("file_mkdir", {"path": "denied-dir"}),
                     ("file_rename", {"path": "hello.txt", "to": "moved.txt"}),
                     ("file_delete", {"path": "hello.txt"}),
                     ("file_upload", {"path": "denied.txt", "content_b64": b64(b"no")})):
        await rpc(viewer, op, host_id=host, deny="FORBIDDEN", **args)
    check((fixture_path(fixture) / "hello.txt").is_file(), "observe grant changed the tree")

    editor = await agent(run, host, "sftp-full-editor", "operate")
    made = await rpc(editor, "file_mkdir", host_id=host, path="editor-dir")
    check(made["created"] is True, "operate grant could not mkdir")
    print("PASS  Observe grants are refused FORBIDDEN; operate grants can write")


def fixture_path(fixture):
    return Path(fixture["sftp_root"])


async def boundary(run, root, fixture, host):
    secret = run.base / "outside-full-secret.txt"
    secret.write_bytes(b"outside\n")
    refused = ("INVALID_ARGUMENT", "NOT_FOUND", "SFTP_NOT_FOUND", "SFTP_PERMISSION",
               "SFTP_FAILED")
    await rpc(run.muse, "file_mkdir", host_id=host, path="../escape-dir", deny=refused)
    await rpc(run.muse, "file_rename", host_id=host, path="hello.txt",
              to="../escaped.txt", deny=refused)
    check((root / "hello.txt").is_file(), "boundary rename removed the source file")
    check(not (run.base / "escaped.txt").exists(), "rename escaped the chroot")
    await rpc(run.muse, "file_delete", host_id=host, path="../outside-full-secret.txt",
              deny=refused)
    check(secret.read_bytes() == b"outside\n", "boundary delete removed an outside file")
    await rpc(run.muse, "file_download", host_id=host, path=str(secret), deny=refused)
    print("PASS  New ops cannot escape the SFTP chroot")


async def run_test(options):
    suffix = ".exe" if os.name == "nt" else ""
    binaries = {name: options.bin_dir.resolve() / (name + suffix)
               for name in ("nyoru", "nyoru-worker", "nyorud")}
    check(all(path.is_file() and os.access(path, os.X_OK) for path in binaries.values()),
          "missing Nyoru executable in --bin-dir")
    with tempfile.TemporaryDirectory(prefix="nyoru-sftp-full-") as temp:
        async with AsyncExitStack() as stack:
            run = Runtime(Path(temp).resolve(), binaries, stack)
            fixture = await run.fixture()
            await run.start_worker()
            await run.start_daemon()
            host, codex = await e2e.setup(run, fixture, options.auth)
            root = Path(fixture["sftp_root"])
            check((root / "hello.txt").is_file(), "fixture did not seed the SFTP root")
            await mkdir_rename_delete(run, root, host)
            await missing_paths(run, root, host)
            await upload_download(run, root, host)
            await size_limits(run, root, host)
            await authorization(run, fixture, host)
            await boundary(run, root, fixture, host)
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
        print("FAIL  unexpected error during isolated full SFTP test", file=sys.stderr)
    return 1


if __name__ == "__main__":
    sys.exit(main())
