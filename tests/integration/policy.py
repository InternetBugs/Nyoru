"""Run local Worker policy checks with the e2e fixture and debug binaries.

Use the fixture venv with python -I tests/integration/policy.py. A real lease
expires during this run. No user data, service logs or reply bodies are printed.
"""

import argparse
import asyncio
from contextlib import AsyncExitStack
from copy import copy
import os
from pathlib import Path
import re
import secrets
import sys
import tempfile
from uuid import uuid4

# Isolated Python (-I) omits the script directory. Load the sibling helper only.
sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parent))
import e2e
sys.path.pop(0)

check = e2e.check
EXTRA_WRITES = {"lock", "unlock", "share", "unshare", "private", "forget_host",
                "peer_init", "peer_pair", "peer_listen", "peer_send", "peer_revoke"}


class Runtime(e2e.Runtime):
    """Keep the disposable server handle so B08 can disconnect only SSH."""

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

    return await e2e.rpc(checked, op, denied={deny} if deny else (), **args)


async def agent(run, host, name, mode, ttl=3600):
    grant = await rpc(run.owner, "grant", id=name, label=name, mode=mode,
                      host_ids=[host], ttl_seconds=ttl)
    # Keep each HTTP identity independent without switching a shared token.
    client = copy(run)
    client.muse_token = grant["token"]

    async def send(body):
        client.port = run.port  # The daemon binds a fresh ephemeral port on restart.
        return await client.muse(body)

    who = await rpc(send, "whoami")
    check(who["instance_id"] == name and who["role"] == mode, "wrong grant identity")
    return send


async def draft(run, host, codex):
    text = "fixture-note-" + uuid4().hex
    note = await rpc(codex, "remember", host_id=host, text=text)
    for send in (codex, run.owner):
        notes = await rpc(send, "memory", host_id=host)
        check(len(notes) == 1 and notes[0]["id"] == note["id"] and notes[0]["text"] == text
              and notes[0]["status"] == "pending", "initial draft state")
    check(await rpc(run.muse, "memory", host_id=host) == [], "draft leaked through memory")
    context = await rpc(run.muse, "prepare", query="nyoru-fixture")
    check(len(context["hosts"]) == 1 and context["hosts"][0]["memory"] == [],
          "draft leaked through prepare")
    await rpc(run.muse, "approve_memory", id=note["id"], deny="FORBIDDEN")
    await rpc(run.owner, "approve_memory", id=note["id"])
    approved = await rpc(run.muse, "memory", host_id=host)
    check(len(approved) == 1 and approved[0]["id"] == note["id"]
          and approved[0]["text"] == text and approved[0]["status"] == "approved"
          and approved[0]["reviewer"] == "owner", "approved note missing or wrong reviewer")
    print("PASS  Draft hidden in memory and prepare until owner approval")


async def hidden(send, sid, cursor):
    for op in ("sessions", "tasks", "prepare"):
        result = await rpc(send, op, **({"query": "nyoru-fixture"} if op == "prepare" else {}))
        check(sid.encode() not in e2e.encode(result), f"hidden session exposed through {op}")
    await rpc(send, "observe", session_id=sid, deny="FORBIDDEN")
    await rpc(send, "observe", session_id=sid, after=cursor, deny="FORBIDDEN")


async def sharing(run, host, codex):
    owner = run.owner
    viewer = await agent(run, host, "viewer", "observe")
    ctx = await rpc(viewer, "prepare", query="nyoru-fixture")
    check(ctx["hosts"][0]["can_open"] is False, "observe grant advertised write access")
    await rpc(viewer, "open", host_id=host, deny="FORBIDDEN")
    await rpc(viewer, "exec", host_id=host, command="pwd", deny="FORBIDDEN")
    initial_request = str(uuid4())
    opened = await rpc(run.muse, "open", host_id=host, request_id=initial_request)
    check(await rpc(run.muse, "open", host_id=host, request_id=initial_request) == opened,
          "authorized duplicate open did not return the same receipt")
    sid, epoch = opened["session_id"], opened["epoch"]
    state = await e2e.observe(owner, sid, "PROMPT 1")
    identity = e2e.dialogue(state, 1)
    ref = dict(session_id=sid, epoch=epoch)
    await hidden(viewer, sid, 0)
    await rpc(owner, "share", **ref, to="viewer")
    view = await rpc(viewer, "observe", session_id=sid)
    e2e.dialogue(view, 1, identity)
    check(view["can_write"] is False, "shared viewer can write")
    for op, args in (("takeover", {}), ("claim", {}), ("accept", {"seq": view["seq"]}),
                     ("resize", {"cols": 88, "rows": 25}), ("input", {"data": "first\r"})):
        await rpc(viewer, op, **ref, **args, deny="FORBIDDEN")
    await rpc(run.muse, "handoff", **ref, to="viewer", note="fixture", deny="RECIPIENT_DENIED")
    await rpc(owner, "unshare", **ref, to="viewer")
    await hidden(viewer, sid, view["seq"])
    same = await rpc(owner, "observe", session_id=sid)
    e2e.metadata(same, sid, epoch, "muse")
    check(all(same[k] == view[k] for k in ("cols", "rows", "seq", "screen")),
          "viewer changed terminal state")
    print("PASS  B04 observe grant, sharing, unsharing and controller-only input/resize")

    await rpc(owner, "share", **ref, to="viewer")
    offer = await rpc(run.muse, "handoff", **ref, to="codex", note="fixture handoff")
    await rpc(codex, "claim", session_id=sid, epoch=offer["epoch"])
    before = await rpc(codex, "observe", session_id=sid)
    e2e.dialogue(before, 1, identity)
    private = await rpc(owner, "private", session_id=sid, epoch=offer["epoch"])
    e2e.metadata(private, sid, offer["epoch"] + 1, "owner")
    check(private["private"] and private["recipient"] is None and private["claimed_by"] is None
          and not private["note"], "private mode retained offer or note")
    ref["epoch"] = private["epoch"]
    await rpc(owner, "input", **ref, data="first\r")
    after = await e2e.observe(owner, sid, "PROMPT 2")
    e2e.dialogue(after, 2, identity)
    for send in (viewer, run.muse, codex):
        await hidden(send, sid, before["seq"])
    await rpc(run.muse, "open", host_id=host, request_id=initial_request, deny="FORBIDDEN")
    await rpc(codex, "accept", session_id=sid, epoch=offer["epoch"], seq=before["seq"],
              deny="FORBIDDEN")
    await rpc(owner, "share", **ref, to="viewer", deny="FORBIDDEN")
    await rpc(owner, "handoff", **ref, to="codex", note="fixture", deny="PRIVATE")
    await rpc(owner, "close", **ref)
    print("PASS  B04 private mode clears the claim and hides full and incremental snapshots")


async def revocation(run, host):
    controller = await agent(run, host, "controller", "operate")
    opened = await rpc(controller, "open", host_id=host)
    sid, epoch = opened["session_id"], opened["epoch"]
    before = await e2e.observe(controller, sid, "PROMPT 1")
    identity = e2e.dialogue(before, 1)
    await rpc(run.owner, "revoke", id="controller")
    await rpc(controller, "observe", session_id=sid, deny="FORBIDDEN")
    await rpc(controller, "input", session_id=sid, epoch=epoch, data="first\r", deny="FORBIDDEN")
    released = await rpc(run.owner, "observe", session_id=sid)
    e2e.metadata(released, sid, epoch + 1, None)
    check("controller" not in released["participants"], "revoked instance still participating")
    e2e.dialogue(released, 1, identity)
    taken = await rpc(run.owner, "takeover", session_id=sid, epoch=released["epoch"])
    request = str(uuid4())
    ref = dict(session_id=sid, epoch=taken["epoch"], request_id=request)
    await rpc(run.owner, "input", **ref, data="first\r")
    second = await e2e.observe(run.owner, sid, "PROMPT 2")
    await rpc(run.owner, "input", **ref, data="second\r", deny="REQUEST_CONFLICT")
    outcome = await rpc(run.owner, "operation", id=request)
    check(outcome["op"] == "input" and outcome["status"] == "RECORDED", "lost original receipt")
    await rpc(run.muse, "operation", id=request, deny="NOT_FOUND")
    current = await rpc(run.owner, "observe", session_id=sid)
    check(current["seq"] == second["seq"], "request conflict changed the terminal")
    e2e.dialogue(current, 2, identity)
    await rpc(run.owner, "input", session_id=sid, epoch=taken["epoch"], data="second\r")
    e2e.dialogue(await e2e.observe(run.owner, sid, "DONE "), 3, identity)
    print("PASS  Active controller revoked, owner continued, request conflict preserved one answer")
    return controller, request


async def deletion_conflict(run, host):
    # B07 subset. Only the selected profile crosses loopback, never a credential.
    base = run.base / "receiver"
    base.mkdir(mode=0o700)
    async with AsyncExitStack() as stack:
        peer = e2e.Runtime(base, run.binaries, stack)
        await peer.start_worker()
        await peer.start_daemon()
        sender, receiver = run.owner, peer.owner
        workspace = uuid4().hex
        left = await rpc(sender, "peer_init", workspace=workspace)
        right = await rpc(receiver, "peer_init", workspace=workspace)
        for node, other in ((sender, right), (receiver, left)):
            await rpc(node, "peer_pair", host_id=host, invite=other["invite"], credential=False)

        async def send_profile(version):
            listener = await rpc(receiver, "peer_listen", kind="sync", bind="127.0.0.1:0")
            addr = listener["addr"]
            check(re.fullmatch(r"127\.0\.0\.1:[1-9][0-9]{0,4}", addr)
                  and int(addr.split(":")[1]) <= 65535, "non-loopback sync endpoint")
            async with asyncio.timeout(e2e.WAIT):
                return await sender(dict(op="peer_send", host_id=host, addr=addr,
                                         version=version, credential=False, request_id=uuid4().hex))

        initial = await send_profile(1)
        check(initial["ok"] and initial["data"]["credential"] is False, "initial sync failed")
        rows = await rpc(receiver, "hosts")
        check(len(rows) == 1 and rows[0]["id"] == host and not rows[0]["unlocked"],
              "wrong receiver catalog")
        await rpc(receiver, "forget_host", host_id=host)
        check(await rpc(receiver, "hosts") == [], "local deletion did not apply")
        update = await send_profile(2)
        state = await rpc(receiver, "peer_info")
        rows = await rpc(receiver, "hosts")
        await rpc(sender, "peer_revoke")
        await rpc(receiver, "peer_revoke")
        check(not rows, "B07 newer snapshot silently restored the deleted host")
        check(update["ok"] is False and update.get("code") in {"FORBIDDEN", "PEER_CONFLICT"}
              and state["last_sync"].get("ok") is False, "B07 missing conflict decision")
    print("PASS  B07 receiver deletion survived a later profile update")


async def lease_and_expiry(run, host):
    muse, owner = run.muse, run.owner
    opened = await rpc(muse, "open", host_id=host)
    sid, epoch = opened["session_id"], opened["epoch"]
    identity = e2e.dialogue(await e2e.observe(muse, sid, "PROMPT 1"), 1)
    await rpc(muse, "input", session_id=sid, epoch=epoch, data="first\r")
    second = await e2e.observe(owner, sid, "PROMPT 2")
    e2e.dialogue(second, 2, identity)
    expired = await agent(run, host, "short-grant", "operate", ttl=6)
    result = await rpc(expired, "exec", host_id=host, command="pwd")
    check(result["exit_code"] == 0, "short grant never authorized SSH")
    await rpc(muse, "heartbeat", session_id=sid, epoch=epoch)
    print("WAIT  B05 allows the 30-second controller lease to expire")
    # No connection or request from the current holder during the lease wait.
    await asyncio.sleep(29)
    async with asyncio.timeout(10):
        while True:
            released = await rpc(owner, "session", session_id=sid)
            if released["controller"] is None:
                break
            await asyncio.sleep(0.2)
    e2e.metadata(released, sid, epoch + 1, None)
    e2e.dialogue(await rpc(owner, "observe", session_id=sid), 2, identity)
    taken = await rpc(owner, "takeover", session_id=sid, epoch=released["epoch"])
    await rpc(muse, "heartbeat", session_id=sid, epoch=epoch, deny="STALE_CONTROL")
    await rpc(muse, "input", session_id=sid, epoch=taken["epoch"], data="second\r", deny="READ_ONLY")
    await rpc(owner, "input", session_id=sid, epoch=taken["epoch"], data="second\r")
    e2e.dialogue(await e2e.observe(owner, sid, "DONE "), 3, identity)
    await rpc(expired, "whoami", deny="FORBIDDEN")
    await rpc(expired, "open", host_id=host, deny="FORBIDDEN")
    print("PASS  B05 lease expired without stopping SSH and B06 expired grant refused new work")
    return expired


async def fixture_host(run, fixture, name, auth_kind, **options):
    auth = ({"kind": "key", "pem": fixture["client_private_key"]} if auth_kind == "key"
            else {"kind": "password", "secret": fixture["password"]})
    fields = dict(name=name, host=e2e.LOOPBACK, port=fixture["port"], username=fixture["username"],
                  fingerprint=fixture["host_fingerprint"], auth=auth)
    return await rpc(run.owner, "add_host", **(fields | options))


async def pin_checks(run, fixture, auth_kind):
    wrong = fixture["client_fingerprint"]
    check(wrong != fixture["host_fingerprint"], "fixture offered identical key fingerprints")
    host = await fixture_host(run, fixture, "wrong-pin", auth_kind, fingerprint=wrong)
    hid = host["id"]
    await rpc(run.owner, "open", host_id=hid, deny="FINGERPRINT_CHANGED")
    rows = await rpc(run.owner, "sessions")
    check(all(s["host_id"] != hid for s in rows), "wrong pin created a PTY")
    print("PASS  Wrong host fingerprint refused before PTY creation")

    request = str(uuid4())
    async with asyncio.timeout(e2e.WAIT):
        reply = await run.owner(dict(op="exec", host_id=hid, command="pwd", request_id=request))
    check(reply["ok"] is False and "data" not in reply, "exec did not cleanly reject the wrong pin")
    status = await rpc(run.owner, "operation", id=request)
    check(reply.get("code") == status["status"], "exec error and journal differ")
    check(reply.get("code") != "RESULT_UNKNOWN",
          "exec with a pre-auth fingerprint mismatch incorrectly reported RESULT_UNKNOWN")
    check(reply.get("code") == "FINGERPRINT_CHANGED", "wrong exec fingerprint unclear")
    print("PASS  Wrong exec fingerprint recorded as FINGERPRINT_CHANGED")


async def vault(run, fixture, auth_kind):
    phrase = secrets.token_urlsafe(24)
    host = await fixture_host(run, fixture, "sealed-fixture", auth_kind, vault_passphrase=phrase)
    check(host["protected"] and host["unlocked"], "sealed fixture host not unlocked initially")
    hid = host["id"]
    await rpc(run.owner, "lock", host_id=hid)
    await locked(run, hid)
    await rpc(run.owner, "unlock", host_id=hid, vault_passphrase=secrets.token_urlsafe(24),
              deny="UNLOCK_FAILED")
    await locked(run, hid)
    await rpc(run.owner, "unlock", host_id=hid, vault_passphrase=phrase)
    print("PASS  Manual lock blocked new PTY and exec until correct unlock")
    return hid, phrase


async def locked(run, host):
    hosts = await rpc(run.owner, "hosts")
    row = next(h for h in hosts if h["id"] == host)
    check(row["protected"] is True and row["unlocked"] is False, "protected host not locked")
    await rpc(run.owner, "open", host_id=host, deny="CREDENTIAL_REQUIRED")
    await rpc(run.owner, "exec", host_id=host, command="pwd", deny="CREDENTIAL_REQUIRED")


async def worker_restart(run, fixture, auth_kind, host, phrase, receipt, revoked, expired):
    owner = run.owner
    opened = await rpc(owner, "open", host_id=host)
    sid, epoch = opened["session_id"], opened["epoch"]
    before = await e2e.observe(owner, sid, "PROMPT 1")
    identity = e2e.dialogue(before, 1)
    await e2e.stop(run.daemon)
    await run.start_daemon()
    state = await e2e.observe(owner, sid, "PROMPT 1")
    e2e.metadata(state, sid, epoch, "owner")
    check(state["seq"] == before["seq"], "daemon restart changed the terminal cursor")
    e2e.dialogue(state, 1, identity)
    print("PASS  Daemon restart retained the live Worker, SSH identity and snapshot")

    # Accept one TCP connection but withhold the SSH greeting. The operation is
    # pending before any SSH authentication or command is possible.
    connections, accepted = [], asyncio.Event()

    def hold(_reader, writer):
        connections.append(writer)
        accepted.set()

    listener = await asyncio.start_server(hold, e2e.LOOPBACK, 0)
    async with listener:
        port = listener.sockets[0].getsockname()[1]
        blocked = await fixture_host(run, fixture, "stalled-fixture", auth_kind, port=port)
        request = str(uuid4())
        task = asyncio.create_task(owner(dict(op="exec", host_id=blocked["id"], command="pwd",
                                              request_id=request)))
        try:
            async with asyncio.timeout(e2e.WAIT):
                await accepted.wait()
                pending = await rpc(owner, "operation", id=request)
                check(pending["op"] == "exec" and pending["status"] == "RESULT_UNKNOWN"
                      and not task.done(), "operation was not durably reserved before Worker loss")
                await e2e.stop(run.worker)
                lost = await task
                check(lost["ok"] is False and lost["code"] == "RESULT_UNKNOWN" and "data" not in lost,
                      "Worker loss did not return an unknown result")
                await run.start_worker()
                # Only poll readiness, never resend the interrupted operation.
                while (await owner({"op": "status"})).get("ok") is not True:
                    check(run.worker.returncode is None, "restarted Worker exited")
                    await asyncio.sleep(0.06)
                check(await rpc(owner, "operation", id=request) == pending,
                      "unknown journal entry changed after restart")
                known = await rpc(owner, "operation", id=receipt)
                check(known["status"] == "RECORDED", "known receipt lost after restart")
                check(len(connections) == 1, "interrupted operation connected again")
        finally:
            task.cancel()
            await asyncio.gather(task, return_exceptions=True)
            for writer in connections:
                writer.close()
            await asyncio.gather(*(w.wait_closed() for w in connections), return_exceptions=True)

    await rpc(owner, "observe", session_id=sid, deny="FORBIDDEN")
    check(not await rpc(owner, "sessions"), "Worker restart advertised a lost PTY as live")
    await rpc(revoked, "whoami", deny="FORBIDDEN")
    await rpc(expired, "whoami", deny="FORBIDDEN")
    await locked(run, host)
    await rpc(owner, "unlock", host_id=host, vault_passphrase=phrase)
    opened = await rpc(owner, "open", host_id=host)
    new = opened["session_id"]
    check(new != sid, "new connection reused the lost PTY ID")
    after = await e2e.observe(owner, new, "PROMPT 1")
    check(e2e.dialogue(after, 1) != identity, "new connection reused the old SSH identity")
    print("PASS  B08 Worker loss kept the unknown receipt and reopening required vault unlock")
    print("PASS  B06 expired and revoked grants remained denied after Worker restart")
    await ssh_disconnect(run, new, opened["epoch"])


async def ssh_disconnect(run, sid, epoch):
    await e2e.stop(run.ssh_server)
    async with asyncio.timeout(e2e.WAIT):
        while True:
            lost = await rpc(run.owner, "session", session_id=sid)
            if lost["status"] == "ended" and lost["controller"] is None:
                break
            await asyncio.sleep(0.06)
    check(lost["epoch"] > epoch and not lost["can_write"], "dead SSH retained write control")
    await rpc(run.owner, "input", session_id=sid, epoch=lost["epoch"], data="second\r", deny="ENDED")
    print("PASS  B08 SSH disconnect marked the PTY ended and blocked further input")


async def run_test(options):
    suffix = ".exe" if os.name == "nt" else ""
    binaries = {name: options.bin_dir.resolve() / (name + suffix)
                for name in ("nyoru", "nyoru-worker", "nyorud")}
    check(all(path.is_file() and os.access(path, os.X_OK) for path in binaries.values()),
          "missing Nyoru executable in --bin-dir")
    failures = []
    with tempfile.TemporaryDirectory(prefix="nyoru-policy-") as temp:
        async with AsyncExitStack() as stack:
            run = Runtime(Path(temp).resolve(), binaries, stack)
            fixture = await run.fixture()
            await run.start_worker()
            await run.start_daemon()
            host, codex = await e2e.setup(run, fixture, options.auth)
            await draft(run, host, codex)
            await sharing(run, host, codex)
            revoked, receipt = await revocation(run, host)

            # Independent checks use separate hosts or runtimes. Report both
            # regressions even when one fails. Neither operation is retried.
            for test, args in ((pin_checks, (fixture, options.auth)), (deletion_conflict, (host,))):
                try:
                    await test(run, *args)
                except e2e.Failure as exc:
                    print(f"FAIL  {exc}", file=sys.stderr)
                    failures.append(test.__name__)

            lease = asyncio.create_task(lease_and_expiry(run, host))
            try:
                sealed, phrase = await vault(run, fixture, options.auth)
                expired = await lease
            finally:
                lease.cancel()
                await asyncio.gather(lease, return_exceptions=True)
            await worker_restart(run, fixture, options.auth, sealed, phrase, receipt, revoked, expired)
    print("PASS  Temporary runtimes removed")
    return 1 if failures else 0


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
    except Exception as exc:
        print(f"FAIL  {type(exc).__name__} during isolated policy test", file=sys.stderr)
    return 1


if __name__ == "__main__":
    sys.exit(main())
