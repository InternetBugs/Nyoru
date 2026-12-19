"""Standalone encrypted backups (security.md Q64): export, restore, config, faces.

独立加密备份与工作区凭据互相独立：备份口令保护备份文件，恢复后按
保管口令重新密封入库。覆盖：export→restore 往返（新落库可 unlock、
凭据逐字段一致）、错误口令拒绝、web/agent 面结构性拒绝、口令过短、
DUPLICATE_ID、配置往返与记录通道、保留上限滚动删除、定时器端到端。
"""

import argparse
import asyncio
import json
import os
import re
import sys
import tempfile
from contextlib import AsyncExitStack
from copy import copy
from hashlib import pbkdf2_hmac
from pathlib import Path
from uuid import uuid4

from cryptography.hazmat.primitives.ciphers.aead import AESGCM

# Isolated Python (-I) omits the script directory. Load the sibling helper only.
sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parent))
import e2e
sys.path.pop(0)

check = e2e.check
# e2e.WRITES covers the CLI naming face; backup writes are op-face write
# operations that must carry a request_id receipt, and restore re-enters the
# write path (insert). unlock/web_login/grant/lock are scenario fixtures.
WRITES = e2e.WRITES | {"backup_export", "backup_restore", "backup_config_set",
                      "unlock", "web_login", "grant", "lock"}
VAULT = "vault-passphrase-7c31"        # workspace passphrase for sealed storage
BACKUP_PASS = "standalone-backup-pass"  # passphrase for the backup files
FINGERPRINT = "SHA256:" + "B" * 43
MAGIC = b"NYORUBKP"
NAME_RE = re.compile(r"^nyoru-backup-\d{8}T\d{6}Z\.nyoru-backup$")
TIMER_BUDGET = 180  # the daemon backup tick runs every 60 seconds


async def rpc(send, op, *, denied=(), **args):
    if op in WRITES and "request_id" not in args:
        args["request_id"] = str(uuid4())
    async with asyncio.timeout(e2e.WAIT):
        reply = await send({"op": op, **args})
    if reply.get("code") == "RESULT_UNKNOWN":
        raise e2e.Failure(f"{op} RESULT_UNKNOWN, stopped without retry")
    if denied:
        check(reply.get("ok") is False and reply.get("code") in denied,
              f"{op} expected explicit denial ({'/'.join(sorted(denied))})")
        return
    check(reply.get("ok") is True and "data" in reply, f"{op} did not succeed")
    return reply["data"]


def decrypt(path, passphrase):
    """Mirror of the worker format: magic+version+salt+nonce+AES-256-GCM."""
    blob = Path(path).read_bytes()
    check(blob[:8] == MAGIC, "backup file lacks the magic header")
    check(blob[8] == 1, "backup file version mismatch")
    salt, nonce = blob[9:25], blob[25:37]
    key = pbkdf2_hmac("sha256", passphrase.encode(), salt, 100_000, dklen=32)
    return json.loads(AESGCM(key).decrypt(nonce, blob[37:], None))


async def add_host(send, name, secret, **extra):
    host = await rpc(send, "add_host", name=name, host=e2e.LOOPBACK, port=22,
                     username="backup", fingerprint=FINGERPRINT,
                     auth={"kind": "password", "secret": secret},
                     vault_passphrase=VAULT, **extra)
    return host["id"]


async def config_defaults(owner):
    """A pristine home shows the documented defaults."""
    defaults = await rpc(owner, "backup_config_get")
    check(defaults == {"enabled": False, "dir": "", "interval_hours": 24,
                        "keep": 30, "last_run": None, "last_result": None,
                        "last_path": None}, "default backup config mismatch")


async def config_roundtrip(owner, backup_dir):
    """Set/get round trip and bounds; the record channel the timer writes with."""
    set_reply = await rpc(owner, "backup_config_set", enabled=False,
                          dir=str(backup_dir), interval_hours=12, keep=2)
    check(set_reply["enabled"] is False and set_reply["dir"] == str(backup_dir)
          and set_reply["interval_hours"] == 12 and set_reply["keep"] == 2,
          "backup_config_set reply does not echo the new config")
    check(set_reply == await rpc(owner, "backup_config_get"),
          "backup_config_get disagrees with the last set")
    for bad in ({"interval_hours": 0}, {"interval_hours": 8761}, {"keep": 0},
                {"keep": 1001}, {"enabled": "yes"}, {"dir": 5}):
        await rpc(owner, "backup_config_set", denied=("INVALID_ARGUMENT",), **bad)
    await rpc(owner, "backup_config_set", record={"result": "locked"})
    locked = await rpc(owner, "backup_config_get")
    check(locked["last_result"] == "locked" and isinstance(locked["last_run"], int)
          and locked["last_run"] > 0, "locked record was not appended")
    await rpc(owner, "backup_config_set",
              record={"result": "ok", "path": "scheduled.nyoru-backup"})
    recorded = await rpc(owner, "backup_config_get")
    check(recorded["last_result"] == "ok"
          and recorded["last_path"] == "scheduled.nyoru-backup",
          "ok record with path was not appended")
    print("PASS  Config get/set round trip, bounds refused, run records appended")


async def roundtrip(run_a, run_b, backup_dir):
    """Export in A, restore into a fresh home, unlock after a worker restart."""
    alpha = await add_host(run_a.owner, "alpha", "alpha-secret-01",
                           tags="edge", group="site-a")
    bravo = await add_host(run_a.owner, "bravo", "bravo-secret-02")
    exported = await rpc(run_a.owner, "backup_export", passphrase=BACKUP_PASS,
                         dir=str(backup_dir))
    check(exported["count"] == 2, "export count mismatch")
    path = Path(exported["path"])
    check(path.parent == backup_dir and NAME_RE.match(path.name),
          "export path is not the expected timestamped file in dir")
    payload = decrypt(path, BACKUP_PASS)
    check(payload["format"] == "nyoru-backup" and payload["version"] == 1
          and isinstance(payload["created"], int), "payload header mismatch")
    entries = {e["name"]: e for e in payload["entries"]}
    check(set(entries) == {"alpha", "bravo"}, "payload host set mismatch")
    check(entries["alpha"]["id"] == alpha and entries["alpha"]["host"] == e2e.LOOPBACK
          and entries["alpha"]["port"] == 22 and entries["alpha"]["username"] == "backup"
          and entries["alpha"]["fingerprint"] == FINGERPRINT
          and entries["alpha"]["tags"] == "edge" and entries["alpha"]["group"] == "site-a"
          and entries["alpha"]["secret"] == {"kind": "password",
                                             "secret": "alpha-secret-01"},
          "exported entry fields do not match the stored host")

    # Restore into a brand new home with a fresh vault passphrase.
    restored = await rpc(run_b.owner, "backup_restore", path=str(path),
                         passphrase=BACKUP_PASS,
                         vault_passphrase="{{SECRET_9f2q3phz}}")
    check(set(restored["restored"]) == {alpha, bravo} and restored["rejected"] == [],
          "restore did not bring both hosts in with their original ids")
    hosts = {h["name"]: h for h in await rpc(run_b.owner, "hosts")}
    check(set(hosts) == {"alpha", "bravo"} and hosts["alpha"]["protected"] is True,
          "restored hosts are not listed as protected")

    # Restart the worker: the sealed blobs must unlock in the new process.
    await e2e.stop(run_b.worker)
    await run_b.start_worker()
    await rpc(run_b.owner, "unlock", host_id=alpha,
              vault_passphrase="{{SECRET_9f2q3phz}}")
    re_export = await rpc(run_b.owner, "backup_export", passphrase=BACKUP_PASS,
                          dir=str(backup_dir), ids=[alpha])
    check(re_export["count"] == 1,
          "re-export after unlock+restart did not find the credential")
    again = decrypt(re_export["path"], BACKUP_PASS)["entries"][0]
    check(again == entries["alpha"],
          "credentials did not survive seal → restore → restart → re-export unchanged")
    print("PASS  Export → restore into a fresh home → unlock after restart, fields intact")
    return alpha, bravo, path


async def faces(run, backup_dir, host_id):
    """Agent and browser-owner faces are structurally FORBIDDEN on all ops."""
    login = await rpc(run.owner, "web_login")
    check(login["id"].startswith("web-") and login["token"], "invalid web login grant")
    browser = copy(run)
    browser.muse_token = login["token"]
    grants = await rpc(run.owner, "grant", id="muse", label="muse", mode="operate",
                       host_ids=[host_id], ttl_seconds=3600)
    run.muse_token = grants["token"]
    ops = (("backup_export", {"passphrase": BACKUP_PASS, "dir": str(backup_dir)}),
           ("backup_restore", {"path": str(backup_dir / "x"),
                               "passphrase": BACKUP_PASS}),
           ("backup_config_get", {}),
           ("backup_config_set", {}))
    # Browser-mode owner tokens must carry a viewer id (authenticate as_id).
    for face, extra in ((run.muse, {}), (browser.muse, {"viewer": str(uuid4())})):
        for op, args in ops:
            await rpc(face, op, denied=("FORBIDDEN",), **args, **extra)
    print("PASS  Agent and web faces get FORBIDDEN on all four backup ops")


async def errors(run_a, run_b, path, alpha):
    """Wrong passphrase, missing file, short passphrases, missing credentials."""
    await rpc(run_b.owner, "backup_restore", denied=("BACKUP_DECRYPT",),
              path=str(path), passphrase="wrong-passphrase")
    await rpc(run_b.owner, "backup_restore", denied=("NOT_FOUND",),
              path=str(path.with_name("absent.nyoru-backup")),
              passphrase=BACKUP_PASS)
    await rpc(run_a.owner, "backup_export", denied=("INVALID_ARGUMENT",),
              passphrase="short", dir=str(path.parent))
    await rpc(run_b.owner, "backup_restore", denied=("INVALID_ARGUMENT",),
              path=str(path), passphrase="short", vault_passphrase=VAULT)
    await rpc(run_a.owner, "backup_export", denied=("NOT_FOUND",),
              passphrase=BACKUP_PASS, dir=str(path.parent), ids=["no-such-host"])
    # A locked host has no in-memory credential and no vault offered: refuse.
    await rpc(run_a.owner, "lock", host_id=alpha)
    await rpc(run_a.owner, "backup_export", denied=("CREDENTIAL_REQUIRED",),
              passphrase=BACKUP_PASS, dir=str(path.parent), ids=[alpha])
    print("PASS  Wrong passphrase, missing file, short passphrases and missing credentials refused")


async def duplicates(run_a, run_b, path, alpha, bravo):
    """Same id or same name is DUPLICATE_ID; the rest of the batch continues."""
    again = await rpc(run_b.owner, "backup_restore", path=str(path),
                      passphrase=BACKUP_PASS, vault_passphrase="{{SECRET_9f2q3phz}}")
    check(again["restored"] == [] and {(r["id"], r["error"]) for r in again["rejected"]}
          == {(alpha, "DUPLICATE_ID"), (bravo, "DUPLICATE_ID")},
          "restoring a fully duplicated batch was not rejected entry by entry")
    # Partial: a second file pairs a new host with an already-restored name.
    charlie = await add_host(run_a.owner, "charlie", "charlie-secret-03")
    second = await rpc(run_a.owner, "backup_export", passphrase=BACKUP_PASS,
                       dir=str(path.parent), ids=[bravo, charlie])
    check(second["count"] == 2, "second export count mismatch")
    partial = await rpc(run_b.owner, "backup_restore", path=second["path"],
                        passphrase=BACKUP_PASS, vault_passphrase="{{SECRET_9f2q3phz}}")
    check(partial["restored"] == [charlie]
          and partial["rejected"] == [{"id": bravo, "error": "DUPLICATE_ID"}],
          "partial restore did not continue past the duplicate")
    names = {h["name"] for h in await rpc(run_b.owner, "hosts")}
    check(names == {"alpha", "bravo", "charlie"},
          "partial restore overwrote or removed an existing host")
    print("PASS  Duplicate id and duplicate name rejected per entry, batch continues")
    return charlie


async def retention(run_a, backup_dir):
    """Exports roll the directory to the configured keep limit, newest kept."""
    await rpc(run_a.owner, "backup_config_set", keep=2)
    made = []
    for _ in range(3):
        await asyncio.sleep(1.05)  # one-second UTC stamps must stay distinct
        made.append(Path((await rpc(run_a.owner, "backup_export",
                                    passphrase=BACKUP_PASS, dir=str(backup_dir)))["path"]).name)
    files = sorted(p.name for p in backup_dir.iterdir() if NAME_RE.match(p.name))
    check(files == sorted(made)[-2:],
          "retention did not keep exactly the newest 2 of the exported backups")
    print("PASS  Directory rolled to the newest 2 backups (keep=2)")


async def timer(run_a, timer_dir):
    """The daemon tick exports all credentials with the captured vault passphrase."""
    await rpc(run_a.owner, "backup_config_set", enabled=True, dir=str(timer_dir),
              interval_hours=1)
    # Poll the config, not the directory: the daemon records the run right
    # after writing the file, and the record is what the feature promises.
    deadline = asyncio.get_running_loop().time() + TIMER_BUDGET
    config = None
    while asyncio.get_running_loop().time() < deadline:
        await asyncio.sleep(2)
        seen = await rpc(run_a.owner, "backup_config_get")
        if seen["last_result"] == "ok":
            config = seen
            break
        if seen["last_result"] is not None:
            check(False, f"scheduled backup ended in {seen['last_result']}")
    check(config is not None, "scheduled backup did not run within the tick budget")
    path = Path(config["last_path"])
    check(config["enabled"] is True
          and path.is_file() and path.parent == timer_dir and NAME_RE.match(path.name)
          and isinstance(config["last_run"], int) and config["last_run"] > 0,
          "scheduled run was not recorded in the config")
    names = {e["name"] for e in decrypt(path, VAULT)["entries"]}
    check(names == {"alpha", "bravo", "charlie"},
          "scheduled backup did not contain every host (sealed hosts included)")
    print("PASS  Daemon tick produced a scheduled backup encrypted with the vault passphrase")


async def run_test(options):
    suffix = ".exe" if os.name == "nt" else ""
    binaries = {name: options.bin_dir.resolve() / (name + suffix)
                for name in ("nyoru", "nyoru-worker", "nyorud")}
    check(all(p.is_file() and os.access(p, os.X_OK) for p in binaries.values()),
          "missing Nyoru executable in --bin-dir")
    with tempfile.TemporaryDirectory(prefix="nyoru-backup-") as temp:
        base = Path(temp).resolve()
        backup_dir = base / "backups"
        backup_dir.mkdir()
        async with AsyncExitStack() as stack:
            run_a = e2e.Runtime(base, binaries, stack)
            await run_a.start_worker()
            await run_a.start_daemon()
            await config_defaults(run_a.owner)
            # A second, independent home proves restore works on a fresh install.
            base_b = base / "fresh-home"
            base_b.mkdir(mode=0o700)
            run_b = e2e.Runtime(base_b, binaries, stack)
            await run_b.start_worker()
            await run_b.start_daemon()
            alpha, bravo, path = await roundtrip(run_a, run_b, backup_dir)
            await faces(run_a, backup_dir, alpha)
            await errors(run_a, run_b, path, alpha)
            charlie = await duplicates(run_a, run_b, path, alpha, bravo)
            await retention(run_a, backup_dir)
            timer_dir = base / "scheduled"
            timer_dir.mkdir()
            await timer(run_a, timer_dir)
            await config_roundtrip(run_a.owner, backup_dir)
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
    return 1


if __name__ == "__main__":
    sys.exit(main())
