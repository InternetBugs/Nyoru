"""Three real Workers, one disposable SSH server and loopback-only networking."""
import argparse
import asyncio
from contextlib import AsyncExitStack, closing
import os
from pathlib import Path
import sqlite3
import sys
import tempfile
from uuid import uuid4

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parent))
from peers import start, restart_worker_only, Runtime, ROOT, check, Failure, observe, dialogue
from e2e import PIPE, rpc


async def call(node, op, denied=(), **fields):
    result = await node.owner(dict(op=op, request_id=uuid4().hex, **fields))
    if denied:
        check(result.get("code") in denied, f"{op} expected rejection")
        return
    check(result.get("ok"), f"{op} failed ({result.get('code')})")
    return result["data"]


async def until(node, op, predicate, message, **kwargs):
    try:
        async with asyncio.timeout(32):
            while True:
                value = await call(node, op, **kwargs)
                if predicate(value):
                    return value
                await asyncio.sleep(.24)
    except TimeoutError:
        raise Failure(f"timed out waiting for {message}") from None


async def pair(issuer, client, admin, count, *, address=None):
    options = ["--address", address] if address else []
    process = await issuer.spawn("nyoru", "pair", *options, stdout=PIPE)
    raw, _ = await process.communicate()
    check(process.returncode == 0 and raw.startswith(b"nyoru://pair/"), "CLI invite failed")
    link = raw.decode().strip()
    await call(client, "circle_prepare", link=link)
    join = await call(client, "circle_join", link=link)
    other = await until(issuer, "circle_info", lambda s: s["pending"], "issuer pending")
    applicant, receiver = join["pending"], other["pending"]
    check(applicant["code"] == receiver["code"], "confirmation mismatch")
    await call(issuer, "circle_confirm", code="invalid", attempt=receiver["attempt"], denied={"CIRCLE_EXPIRED"})
    for node, request in ((client, applicant), (issuer, receiver)):
        await call(node, "circle_confirm", code=request["code"], attempt=request["attempt"],
                   manage_here=node is admin, admin=False)
    for node in (issuer, client):
        await until(node, "circle_info", lambda s: len(s["devices"]) == count, "membership")
    check((await call(admin, "circle_info"))["admin"], "incorrect initial role")
    await call(client, "circle_join", link=link, denied={"CIRCLE_USED", "FORBIDDEN"})


async def saved_passwords(a, b, c, fixture):
    endpoint = dict(host="127.0.0.1", port=fixture["port"], username=fixture["username"],
                    fingerprint=fixture["host_fingerprint"])
    auth = {"kind": "password", "secret": fixture["password"]}
    saved = await call(a, "add_host", **endpoint, name="saved", auth=auth, save_credential=True)
    once = await call(a, "add_host", **endpoint, name="once", auth=auth, save_credential=False)
    sid, oid = saved["id"], once["id"]
    check(saved.get("saved_login") and not saved["keychain"] and not saved["protected"], "save mode")
    copies = []
    for node in (a, b, c):
        profiles = await until(node, "hosts", lambda hs: any(h["id"] == oid for h in hs) and
                               any(h["id"] == sid and h.get("saved_login") and h["unlocked"] for h in hs),
                               "saved login replication")
        check(next(h for h in profiles if h["id"] == oid)["unlocked"] == (node is a), "temporary password shared")
        check(fixture["password"] not in str(profiles), "password in host metadata")
        db = sqlite3.connect(node.home / "workspace.sqlite3")
        try:
            copies.append(db.execute("SELECT sealed,wrapped FROM saved_logins WHERE id=?", (sid,)).fetchone())
            check(not db.execute("SELECT 1 FROM saved_logins WHERE id=? AND sealed IS NOT NULL", (oid,)).fetchone(),
                  "temporary password stored")
        finally:
            db.close()
        check(all(fixture["password"].encode() not in p.read_bytes() for p in node.home.glob("workspace.sqlite3*")),
              "cleartext password in SQLite")
    check(len({cipher for cipher, _ in copies}) == 1 and len({key for _, key in copies}) == 3,
          "expected one encrypted login and independent device wrapping")
    backup = await call(a, "backup_export", dir=str(a.base), passphrase=uuid4().hex)
    check(backup["count"] == 1, "automatic backup included temporary password")
    await call(c, "circle_settings", mode="offline")
    await restart_worker_only(c)
    check(any(h["id"] == sid and h["unlocked"] for h in await call(c, "hosts")), "offline restore failed")
    await call(c, "lock", host_id=sid)
    await call(c, "unlock", host_id=sid)
    session = await call(c, "open", host_id=sid)
    await observe(c.owner, session["session_id"], "PROMPT 1")
    await call(c, "close", session_id=session["session_id"], epoch=session["epoch"])
    await call(a, "edit_host", host_id=sid, auth=auth, save_credential=False, clear_saved_credential=True)
    await call(c, "circle_settings", mode="online")
    for node in (b, c):
        await until(node, "hosts", lambda hs: any(h["id"] == sid and not h.get("saved_login") and
                    not h["unlocked"] for h in hs), "clear saved password")
    await restart_worker_only(a)
    profiles = await call(a, "hosts")
    check(all(not h["unlocked"] for h in profiles if h["id"] in (sid, oid)), "temporary login restored")
    await call(a, "unlock", host_id=oid, auth=auth, save_credential=True)
    await until(b, "hosts", lambda hs: any(h["id"] == oid and h.get("saved_login") and h["unlocked"]
                for h in hs), "remember password on next login")
    print("PASS  per-login keys, offline restart, SSH login and password opt-out", flush=True)


async def saved_keys(a, b, c, fixture):
    endpoint = dict(host="127.0.0.1", port=fixture["port"], username=fixture["username"],
                    fingerprint=fixture["host_fingerprint"])
    key = await call(a, "ssh_key_import", pem=fixture["client_private_key"])
    auth = dict(kind="saved_key", key_id=key["id"])
    copies = []
    for node in (a, b, c):
        await until(node, "ssh_key_list", lambda keys: any(k["id"] == key["id"] for k in keys), "unbound key")
        with closing(sqlite3.connect(node.home / "workspace.sqlite3")) as db:
            copies.append(db.execute("SELECT sealed,wrapped FROM ssh_keys JOIN ssh_key_wrappings USING(revision) "
                                     "WHERE id=?", (key["id"],)).fetchone())
        check(all(b"PRIVATE KEY" not in p.read_bytes() for p in node.home.glob("workspace.sqlite3*")),
              "private key in SQLite")
    check(len({cipher for cipher, _ in copies}) == 1 and len({wrap for _, wrap in copies}) == 3,
          "expected independent SSH key protection on each device")
    await call(a, "ssh_key_delete", key_id=key["id"])
    item = "key/" + key["id"]
    deleted = await until(b, "circle_bin", lambda rows: any(v["item"] == item for v in rows), "key deletion")
    await call(b, "circle_restore", item=item, digest=next(v["digest"] for v in deleted if v["item"] == item))
    host = await call(b, "add_host", **endpoint, name="saved-key", auth=auth)
    await until(c, "hosts", lambda hs: any(h["id"] == host["id"] and h["unlocked"] for h in hs), "key binding")
    await call(c, "lock", host_id=host["id"])
    await call(b, "edit_host", host_id=host["id"], name="renamed")
    hosts = await until(c, "hosts", lambda hs: any(h["name"] == "renamed" for h in hs), "renamed host")
    check(not next(h for h in hosts if h["id"] == host["id"])["unlocked"], "lost manual lock")
    await call(c, "circle_settings", mode="offline")
    await restart_worker_only(c)
    session = await call(c, "open", host_id=host["id"])
    await observe(c.owner, session["session_id"], "PROMPT 1")
    await call(c, "close", session_id=session["session_id"], epoch=session["epoch"])
    print("PASS  Unbound SSH key replication, independent wrapping, manual lock and offline SSH", flush=True)


async def exercise(a, b, c):
    fixture = await a.fixture()
    for node in (a, b, c):
        await start(node)
    address = {"host": "127.0.0.1", "port": fixture["port"]}
    host = await call(a, "add_host", **address, username=fixture["username"], name="isolated",
                      fingerprint=fixture["host_fingerprint"], auth={"kind": "key", "pem": fixture["client_private_key"]})
    target = host["id"]
    duplicate = await call(b, "add_host", **address, username=fixture["username"], name="isolated",
                           fingerprint=fixture["host_fingerprint"], auth={"kind": "key", "pem": fixture["client_private_key"]})
    check(duplicate["id"] == target, "same verified login has different IDs")
    snippet = await call(b, "snippet_save", name="circle-test", body="pwd")
    cancelled = await call(a, "circle_invite")
    await call(b, "circle_join", link=cancelled["link"])
    await call(a, "circle_cancel")
    await until(b, "circle_info", lambda s: not s["pending"], "cancelled invitation")
    await call(b, "circle_join", link=cancelled["link"], denied={"PEER_UNREACHABLE"})
    grant = await call(a, "grant", id="sample", label="read-only", host_ids=[target], mode="observe")
    await call(b, "circle_settings", automatic=False)
    await pair(a, b, a, 2)
    aid, bid, cid = [(await call(n, "circle_info"))["id"] for n in (a, b, c)]
    await call(b, "circle_invite", denied={"FORBIDDEN"})
    await call(a, "circle_role", id=aid, admin=False, denied={"LAST_ADMIN"})
    await until(b, "hosts", lambda hosts: any(h["id"] == target and h["unlocked"] for h in hosts), "sync")
    await until(a, "snippet_list", lambda data: len(data["snippets"]) == 1, "snippets")
    rules = await until(b, "circle_rules", lambda r: len(r["agents"]) == 1, "agent rule")
    check(rules["agents"][0]["host_ids"] == [target] and grant["token"] not in str(rules), "agent scope")
    check(not await call(b, "agents"), "remote grant became a local identity")
    await call(a, "revoke", id="sample")
    await until(b, "circle_rules", lambda r: r["agents"][0]["revoked"], "grant revocation")
    summary = await call(b, "device_status")
    check("pending" not in summary and all("addresses" not in d for d in summary["devices"]), "web status")
    print("PASS  one link, bilateral verification, roles and two-way replication", flush=True)
    check(len(await call(b, "hosts")) == 1 and not await call(b, "circle_bin"), "duplicate login after sync")
    await call(b, "circle_settings", mode="paused")
    await call(b, "lock", host_id=target)
    await call(a, "snippet_save", id=snippet["id"], name="circle-test", body="pwd -L")
    await call(b, "snippet_save", id=snippet["id"], name="circle-test", body="pwd -P")
    await call(a, "circle_preferences", id="favorite." + target, value=True)
    await asyncio.sleep(2.3)
    check(not await call(b, "circle_preferences_get"), "paused preferences leaked")
    await call(b, "circle_settings", mode="online")
    await until(b, "circle_preferences_get", lambda p: p.get("favorite." + target), "favorites")
    versions = await until(b, "circle_bin", lambda rows: len(rows) == 2, "both conflicting snapshots")
    check(all(v["reason"] == "conflict" for v in versions), "conflict not preserved")
    check(not (await call(b, "hosts"))[0]["unlocked"], "manual lock lost")
    await call(b, "circle_restore", item=versions[0]["item"], digest=versions[0]["digest"])
    await call(b, "snippet_delete", id=snippet["id"])
    deleted = await until(a, "circle_bin", lambda rows: any(v["reason"] == "deleted" for v in rows), "deletion")
    saved = next(v for v in deleted if v["reason"] == "deleted")
    await call(a, "circle_restore", item=saved["item"], digest=saved["digest"])
    await until(b, "snippet_list", lambda v: len(v["snippets"]) == 1, "restoration")
    await call(b, "unlock", host_id=target, auth={"kind": "key", "pem": fixture["client_private_key"]})
    private = await call(a, "add_host", name="agent", host="example.invalid", username="test",
                         auth={"kind": "agent"}, vault_passphrase=uuid4().hex)
    await call(a, "lock", host_id=private["id"])
    locked = await until(b, "hosts", lambda hs: any(h["id"] == private["id"] for h in hs), "metadata")
    local_only = next(h for h in locked if h["id"] == private["id"])
    check(not local_only["protected"] and not local_only["unlocked"], "agent authentication migrated")
    print("PASS  cancel, pause, lock, local authentication, concurrent edits and restoration", flush=True)
    own = await call(c, "add_host", name="local", host="own.invalid", username="owner", auth={"kind": "agent"})
    await call(c, "circle_settings", automatic=False)
    await pair(a, c, a, 3)
    await until(b, "circle_info", lambda info: len(info["devices"]) == 3 and
                all(d["online"] for d in info["devices"]), "third device")
    await until(c, "hosts", lambda hosts: any(h["id"] == target and h["unlocked"] for h in hosts), "credential")
    await until(c, "circle_info", lambda s: any(d["id"] == bid and d["via"] == aid for d in s["devices"]), "relay")
    await call(b, "circle_settings", automatic=True)
    await call(c, "circle_settings", automatic=True)
    await until(c, "circle_info", lambda s: any(d["id"] == bid and d["online"] and not d["via"]
                for d in s["devices"]), "direct connection after relay")
    print("PASS  forwarded TLS between two unreachable members and return to direct", flush=True)
    await call(a, "circle_settings", mode="offline")
    await until(b, "circle_info", lambda s: not next(d for d in s["devices"] if d["id"] == aid)["online"], "offline")
    await until(c, "circle_info", lambda s: any(d["id"] == bid and d["online"] and not d["via"]
                for d in s["devices"]), "peer readiness")
    print("PASS  third member joins once and learns both devices", flush=True)

    async def remote(body):
        return await call(c, "circle_rpc", id=bid, request=body)
    await rpc(remote, "circle_info", denied={"FORBIDDEN"})
    opened = await rpc(remote, "open", host_id=target)
    sid = opened["session_id"]
    prompt = await observe(remote, sid, "PROMPT 1")
    identity = dialogue(prompt, 1)
    dialogue(await observe(b.owner, sid, "PROMPT 1"), 1, identity)
    args = dict(session_id=sid, epoch=opened["epoch"], data="first\r", request_id=uuid4().hex)
    receipt = await rpc(remote, "input", **args)
    check(receipt == await rpc(remote, "input", **args), "duplicate input")
    dialogue(await observe(remote, sid, "PROMPT 2"), 2, identity)
    await call(b, "input", session_id=sid, epoch=opened["epoch"], data="busy", follow=True, denied={"INPUT_BUSY"})
    taken = await call(b, "takeover", session_id=sid, epoch=opened["epoch"])
    await asyncio.sleep(1.9)
    followed = await rpc(remote, "input", session_id=sid, epoch=taken["epoch"], data="next", follow=True)
    check(followed["epoch"] > taken["epoch"], "input did not acquire a new lease")
    await call(b, "private", session_id=sid, epoch=followed["epoch"])
    await rpc(remote, "observe", session_id=sid, denied={"FORBIDDEN"})
    await rpc(remote, "takeover", session_id=sid, epoch=opened["epoch"], denied={"FORBIDDEN"})
    print("PASS  independent SSH after admin disconnect, one input, private session isolated", flush=True)
    await call(a, "circle_settings", mode="online")
    await restart_worker_only(c)
    await call(c, "unlock", host_id=own["id"], auth={"kind": "agent"})
    await until(c, "circle_info", lambda s: all(d["online"] for d in s["devices"]), "restart")
    await call(a, "circle_recovery", devices=[bid, cid], required=2)
    for node in (b, c):
        await until(node, "circle_info", lambda s: s["required"] == 2, "recovery rules")
    await call(b, "circle_approve_recovery", id=bid)
    await call(b, "circle_restore_admin", id=bid, denied={"RECOVERY_QUORUM"})
    await call(c, "circle_approve_recovery", id=bid)
    await until(b, "circle_info", lambda s: len(s["approvals"].get(bid, [])) == 2, "second approval")
    await call(b, "circle_restore_admin", id=bid)
    await until(a, "circle_info", lambda s: any(d["id"] == bid and d["admin"] for d in s["devices"]), "role")
    await call(c, "circle_settings", mode="offline")
    await call(a, "circle_remove", id=cid, clear=True)
    await until(b, "circle_info", lambda s: len(s["devices"]) == 2, "propagation")
    await call(a, "circle_settings", mode="offline")
    await call(c, "circle_settings", mode="online")
    await until(c, "circle_info", lambda s: not s["joined"], "revocation")
    remaining = await call(c, "hosts")
    check(len(remaining) == 1 and remaining[0]["id"] == own["id"] and remaining[0]["unlocked"],
          "cleanup must only discard imported records")
    await until(b, "circle_info", lambda s: s["removed"].get(cid) == "cleared", "receipt")
    await call(a, "circle_settings", mode="online")
    await until(a, "circle_info", lambda s: s["removed"].get(cid) == "cleared", "forwarded receipt")
    await until(b, "circle_info", lambda s: len(s["devices"]) == 2, "propagation")
    print("PASS  restart, admin change, revocation and confirmed cleanup", flush=True)
    await call(b, "circle_leave")
    await until(a, "circle_info", lambda s: len(s["devices"]) == 1, "confirmed departure")
    check(any(h["id"] == target for h in await call(b, "hosts")), "leaving erased local data")
    check(not (await call(a, "circle_leave"))["joined"], "sole member could not leave")
    temporary = (await call(c, "circle_settings", automatic=False))["candidates"][0]
    await pair(c, b, b, 2, address=temporary)
    member = next(d for d in (await call(b, "circle_info"))["devices"] if d["id"] == cid)
    check(not member["addresses"], "one-time invite address leaked into the membership list")
    await until(c, "hosts", lambda hs: any(h["id"] == target for h in hs), "new circle")
    check(not (await call(b, "circle_rules"))["agents"], "previous circle grants were retained")
    print("PASS  confirmed departure, retained data and new circle membership", flush=True)


async def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--saved-passwords", action="store_true")
    parser.add_argument("--saved-keys", action="store_true")
    parser.add_argument("--bin-dir", type=Path, default=ROOT / "target/integration-build/debug")
    options = parser.parse_args()
    base = options.bin_dir.resolve()
    binaries = {name: base / (name + (".exe" if os.name == "nt" else ""))
                for name in ("nyoru", "nyoru-worker", "nyorud")}
    with tempfile.TemporaryDirectory(prefix="nyoru-circle-") as temp:
        async with AsyncExitStack() as stack:
            nodes = []
            for letter in "abc":
                path = Path(temp) / letter
                path.mkdir(mode=0o700)
                node = Runtime(path, binaries, stack)
                node.env["NYORU_CIRCLE_LOOPBACK"] = "1"
                node.env["COMPUTERNAME"] = letter
                nodes.append(node)
            if options.saved_passwords or options.saved_keys:
                for node in nodes:
                    await start(node)
                a, b, c = nodes
                await pair(a, b, a, 2)
                await pair(a, c, a, 3)
                scenario = saved_keys if options.saved_keys else saved_passwords
                await scenario(a, b, c, await a.fixture())
            else:
                await exercise(*nodes)


if __name__ == "__main__":
    try:
        asyncio.run(main())
    except Failure as error:
        sys.exit(f"FAIL  {error}")
