"""Exercise the local SSH key library with synthetic keys and a loopback server."""
import argparse
import asyncio
from contextlib import AsyncExitStack, closing
import json
import os
import sqlite3
from pathlib import Path
import tempfile
from uuid import uuid4

import asyncssh
import e2e
from e2e import check, rpc


async def exercise(run):
    fixture = await run.fixture()
    await run.start_worker()
    await run.start_daemon()
    owner = run.owner
    original = uuid4().hex
    private = asyncssh.import_private_key(fixture["client_private_key"])
    pem = private.export_private_key("openssh", passphrase=original).decode()

    async def write(op, **args):
        return await rpc(owner, op, request_id=uuid4().hex, **args)

    generated = await write("ssh_key_generate", name="new")
    public = asyncssh.import_public_key(generated["public_key"])
    check(generated["algorithm"] == "ssh-ed25519" and
          public.get_fingerprint("sha256") == generated["fingerprint"], "bad public key")
    rsa = asyncssh.generate_private_key("ssh-rsa")
    imported = await write("ssh_key_import", name="rsa",
                           pem=rsa.export_private_key("openssh").decode())
    check(imported["algorithm"] == "ssh-rsa" and imported["fingerprint"] == rsa.get_fingerprint(),
          "RSA key type or fingerprint mismatch")
    await write("ssh_key_delete", key_id=imported["id"])
    certified = asyncssh.generate_private_key(private.get_algorithm())
    certificate = private.generate_user_certificate(
        certified.convert_to_public(), "fixture", principals=[fixture["username"]]
    ).export_certificate().decode()
    await write("ssh_key_import", pem=fixture["client_private_key"], public_key=generated["public_key"],
                denied={"SSH_PUBLIC_KEY_INVALID"})
    await write("ssh_key_import", pem=fixture["client_private_key"], certificate=certificate,
                denied={"SSH_CERTIFICATE_INVALID"})
    await write("ssh_key_import", pem=pem, denied={"SSH_KEY_PASSPHRASE_REQUIRED"})
    await write("ssh_key_import", name="test", pem=pem, passphrase="wrong",
                denied={"SSH_KEY_INVALID"})
    key = await write("ssh_key_import", name="test", pem=pem, passphrase=original,
                      public_key=fixture["client_public_key"] + " local comment")
    check(key["fingerprint"] == fixture["client_fingerprint"], "wrong imported key")
    await write("ssh_key_import", name="duplicate", pem=fixture["client_private_key"],
                denied={"SSH_KEY_EXISTS"})
    await write("ssh_key_rename", key_id=key["id"], name="dev")
    keys = await rpc(owner, "ssh_key_list")
    check(len(keys) == 2 and keys[0]["name"] == "dev", "wrong key list")
    check(all(value not in json.dumps(keys) for value in (original, "PRIVATE KEY", "wrapped", "sealed", "revision")),
          "credential exposed by listing")
    print("PASS  Generate, encrypted import, wrong passphrase, duplicates and public metadata")

    endpoint = dict(host=e2e.LOOPBACK, port=fixture["port"], username=fixture["username"],
                    fingerprint=fixture["host_fingerprint"])
    auth = dict(kind="saved_key", key_id=key["id"])
    await write("add_host", name="invalid", **endpoint, auth={**auth, "key_id": "missing"},
                denied={"NOT_FOUND"})
    check(not await rpc(owner, "hosts"), "unknown key created a host")
    target = dict(host=endpoint["host"], port=endpoint["port"], jump=[])
    first = await write("add_host", name="one", **target, username=endpoint["username"], auth=auth)
    check(first["unlocked"] and not first["fingerprint"], "expected a saved login awaiting verification")
    check(not (await rpc(owner, "prepare"))["hosts"][0]["can_open"], "unverified host advertised as ready")
    await write("open", host_id=first["id"], denied={"FINGERPRINT_UNSET"})
    await rpc(owner, "probe", host=e2e.LOOPBACK, jump=[first["id"]], denied={"FINGERPRINT_UNSET"})
    probe = await rpc(owner, "probe", **target)
    check(probe["fingerprint"] == fixture["host_fingerprint"], "unexpected server key")
    await write("edit_host", host_id=first["id"], fingerprint=probe["fingerprint"],
                probed_target={**target, "host": "other.test"}, denied={"HOST_CHANGED"})
    await write("edit_host", host_id=first["id"], fingerprint=probe["fingerprint"], probed_target=target)
    await write("edit_host", host_id=first["id"], fingerprint=key["fingerprint"], denied={"FINGERPRINT_CHANGED"})
    session = await write("open", host_id=first["id"])
    await e2e.observe(owner, session["session_id"], "PROMPT 1")
    await write("close", session_id=session["session_id"], epoch=session["epoch"])
    print("PASS  Saved login blocked until the matching host was verified, then reused for SSH")
    second = await write("add_host", name="two", **endpoint, auth={"kind": "agent"})
    updated = await write("edit_host", host_id=second["id"], auth=auth, group="开发环境")
    check(updated["group"] == "开发环境", "group name did not round-trip")
    await write("ssh_key_delete", key_id=key["id"], denied={"SSH_KEY_IN_USE"})
    check((await rpc(owner, "ssh_key_list"))[0]["host_count"] == 2, "wrong usage count")
    directory = run.base / "backups"
    directory.mkdir()
    backup = dict(dir=str(directory), passphrase=uuid4().hex)
    manual = await write("backup_export", ids=[first["id"]], **backup)
    check(manual["count"] == 1, "selected host missing from backup")
    await write("backup_export", keep=1, denied={"BACKUP_NO_CREDENTIALS"}, **backup)
    check(Path(manual["path"]).is_file(), "empty backup displaced selected credentials")
    grant = await write("grant", id="viewer", label="viewer", mode="operate",
                        host_ids=[first["id"]], ttl_seconds=600)
    run.muse_token = grant["token"]
    await rpc(run.muse, "ssh_key_list", denied={"FORBIDDEN"})
    await rpc(run.muse, "ssh_key_delete", key_id=key["id"], request_id=uuid4().hex,
              denied={"FORBIDDEN"})
    check("ssh_key_id" not in (await rpc(run.muse, "hosts"))[0], "agent saw local association")
    # Only the CA is trusted directly, so the second key must present its certificate.
    cert_key = await write("ssh_key_import", pem=certified.export_private_key().decode(),
                           certificate=certificate)
    check(cert_key["name"] and cert_key["public_key"] == certified.export_public_key().decode().strip(),
          "missing automatic key name or derived public key")
    await write("shutdown")
    await asyncio.wait_for(run.worker.wait(), e2e.WAIT)
    await e2e.stop(run.daemon)
    data = (run.home / "workspace.sqlite3").read_bytes()
    check(all(secret.encode() not in data for secret in (original, "PRIVATE KEY", certificate.split()[1])),
          "unencrypted credentials on disk")
    with closing(sqlite3.connect(run.home / "workspace.sqlite3")) as db:
        encrypted = db.execute("SELECT sealed,wrapped FROM ssh_keys JOIN ssh_key_wrappings USING(revision)").fetchall()
        check(len(encrypted) == 3 and len({wrapped for _, wrapped in encrypted}) == 3,
              "missing independent device-wrapped keys")
    await run.start_worker()
    await run.start_daemon()
    session = await write("quick_open", **endpoint, auth={**auth, "key_id": cert_key["id"]})
    await e2e.observe(owner, session["session_id"], "PROMPT 1")
    await write("close", session_id=session["session_id"], epoch=session["epoch"])
    await write("ssh_key_delete", key_id=cert_key["id"])
    print("PASS  Matched public key and SSH user certificate, then signed in with it after restart")
    hosts = await rpc(owner, "hosts")
    check(len(hosts) == 2 and all(h["ssh_key_id"] == key["id"] and h["unlocked"] and not h.get("ssh_key_legacy")
                                  for h in hosts), "key bindings did not survive restart")
    for host in hosts:
        await write("lock", host_id=host["id"])
    await write("unlock", host_id=first["id"], auth=auth)
    await write("open", host_id=second["id"], denied={"CREDENTIAL_REQUIRED"})
    for op, args in [("open", {"host_id": first["id"]}), ("quick_open", {**endpoint, "auth": auth})]:
        trace = uuid4().hex
        session = await write(op, connection_id=trace, **args)
        log = await rpc(owner, "connection_log", connection_id=trace)
        check([entry["step"] for entry in log] == ["handshake", "authenticate", "terminal"],
              "SSH stages out of order")
        check(not await rpc(owner, "connection_log", connection_id=trace, viewer="other"),
              "connection stages visible to another window")
        await rpc(run.muse, "connection_log", connection_id=trace, denied={"FORBIDDEN"})
        await e2e.observe(owner, session["session_id"], "PROMPT 1")
        await write("close", session_id=session["session_id"], epoch=session["epoch"])
    await write("edit_host", host_id=second["id"], auth={"kind": "agent"}, clear_saved_credential=True)
    await write("forget_host", host_id=first["id"])
    await write("ssh_key_delete", key_id=key["id"])
    check(len(await rpc(owner, "ssh_key_list")) == 1, "wrong remaining keys")
    print("PASS  Host binding, access control, restart, independent unlock, real SSH PTYs and removal")

    # Older key libraries used the same age envelope as a passphrase-protected host.
    phrase = uuid4().hex
    old = await write("add_host", name="legacy", **endpoint, vault_passphrase=phrase,
                      auth={"kind": "key", "pem": fixture["client_private_key"]})
    await write("shutdown")
    await asyncio.wait_for(run.worker.wait(), e2e.WAIT)
    await e2e.stop(run.daemon)
    with closing(sqlite3.connect(run.home / "workspace.sqlite3")) as db, db:
        db.execute("DELETE FROM ssh_keys")
        db.execute("ALTER TABLE ssh_keys DROP COLUMN revision")
        db.execute("INSERT INTO ssh_keys SELECT ?,?,?,?,?,sealed FROM hosts WHERE id=?",
                   (key["id"], key["name"], key["algorithm"], key["fingerprint"], key["public_key"], old["id"]))
        db.execute("INSERT INTO host_ssh_keys VALUES(?,?)", (second["id"], key["id"]))
    await run.start_worker()
    await run.start_daemon()
    check((await rpc(owner, "ssh_key_list"))[0].get("legacy"), "missing legacy key hint")
    check(any(h["id"] == second["id"] and h.get("ssh_key_legacy") for h in await rpc(owner, "hosts")),
          "missing legacy host hint")
    await write("unlock", host_id=second["id"], auth={**auth, "passphrase": "wrong"}, denied={"UNLOCK_FAILED"})
    await write("unlock", host_id=second["id"], auth={**auth, "passphrase": phrase})
    check(not (await rpc(owner, "ssh_key_list"))[0].get("legacy"), "legacy key not migrated")
    await write("lock", host_id=second["id"])
    await write("unlock", host_id=second["id"], auth=auth)
    session = await write("open", host_id=second["id"])
    await e2e.observe(owner, session["session_id"], "PROMPT 1")
    await write("close", session_id=session["session_id"], epoch=session["epoch"])
    print("PASS  Old database, rejected wrong password and one-time migration with existing binding")


async def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--bin-dir", type=Path, default=e2e.ROOT / "target/debug")
    directory = parser.parse_args().bin_dir.resolve()
    suffix = ".exe" if os.name == "nt" else ""
    binaries = {name: directory / (name + suffix) for name in ("nyoru", "nyoru-worker", "nyorud")}
    with tempfile.TemporaryDirectory(prefix="nyoru-keys-") as temp:
        async with AsyncExitStack() as stack:
            await exercise(e2e.Runtime(Path(temp).resolve(), binaries, stack))


if __name__ == "__main__":
    asyncio.run(main())
