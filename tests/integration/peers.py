"""Loopback pairing, credential selection and restricted SSH through two real Workers.

Run from the repository root with the fixture Python environment, for example
target/ssh-fixture-venv/Scripts/python.exe -I -B tests/integration/peers.py
"""

import asyncio
from contextlib import AsyncExitStack
import argparse
import os
from pathlib import Path
import sys
import tempfile
from uuid import uuid4

# Reuse the isolated fixture, CLI stdin transport and exact PTY dialogue checks.
sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parent))
from e2e import Failure, ROOT, Runtime, WAIT, check, dialogue, observe, rpc, stop


BIND = "127.0.0.1:0"
FORBIDDEN = {"FORBIDDEN"}


async def local(node, op, **args):
    if (op.startswith("peer_") and op != "peer_info") or op in {"web_login", "shutdown", "unlock"}:
        args.setdefault("request_id", uuid4().hex)
    return await rpc(node.owner, op, **args)


async def start(node):
    await node.start_worker()
    async with asyncio.timeout(WAIT):
        while not (node.home / "owner.token").is_file():
            check(node.worker.returncode is None, "Worker stopped during startup")
            await asyncio.sleep(0.04)
        node.daemon = await node.service("nyorud")
        endpoint = "daemon.lock" if os.name == "nt" else "daemon.sock"
        while not (node.home / endpoint).exists():
            check(node.daemon.returncode is None, "Daemon stopped during startup")
            await asyncio.sleep(0.04)
    async with asyncio.timeout(WAIT):
        while True:
            check(node.worker.returncode is None and node.daemon.returncode is None,
                  "service stopped during restart")
            try:
                who = await local(node, "whoami")
                break
            except Failure:
                await asyncio.sleep(0.05)
    check(who["owner"] and who["local"], "unexpected local identity")


async def restart(node):
    await local(node, "shutdown")
    await asyncio.wait_for(node.worker.wait(), WAIT)
    await stop(node.daemon)
    await start(node)


async def restart_worker_only(node):
    await stop(node.worker)
    await node.start_worker()
    async with asyncio.timeout(WAIT):
        while True:
            check(node.daemon.returncode is None, "daemon stopped during Worker-only restart")
            try:
                who = await local(node, "whoami")
                break
            except Failure:
                await asyncio.sleep(0.05)
    check(who["owner"] and who["local"], "unexpected local identity after Worker-only restart")


async def restart_pair(w, l, host_id):
    before = {}
    for node in (w, l):
        info = await local(node, "peer_info")
        before[node] = (info["invite"]["sync"], info["invite"]["rpc"])
    await restart(w)
    await restart(l)
    for node, peer in ((w, l), (l, w)):
        info = await local(node, "peer_info")
        check(info["initialized"] and info["paired"] and info["host_id"] == host_id,
              "Worker restart did not restore the pairing record")
        check(info["invite"]["sync"] == before[node][0]
              and info["invite"]["rpc"] == before[node][1],
              "Worker restart generated a new mesh identity")
        check(info["sync_addr"] is None and info["rpc_addr"] is None,
              "Worker restart unexpectedly restored a listener")
    print("PASS  Worker restart restores the paired mesh identities and scope")


async def pair(w, l, host_id):
    workspace = uuid4().hex
    a = await local(w, "peer_init", workspace=workspace)
    b = await local(l, "peer_init", workspace=workspace)
    anchors = {invite[k] for invite in (a["invite"], b["invite"]) for k in ("sync", "rpc")}
    check(len(anchors) == 4, "expected distinct sync and RPC identities")
    for node, peer in ((w, b), (l, a)):
        status = await local(node, "peer_pair", invite=peer["invite"], host_id=host_id,
                             credential=True)
        check(status["paired"] and status["host_id"] == host_id, "wrong pairing scope")


async def sync(w, l, host_id, selected):
    listener = await local(l, "peer_listen", kind="sync", bind=BIND)
    if not selected:
        for auth in ({"kind": "agent"}, {"kind": "keyfile", "path": "fixture-only"},
                     {"kind": "keyboardinteractive", "answers": ["fixture-only"]}):
            await local(w, "unlock", host_id=host_id, auth=auth)
            for fields in ({}, {"vault_passphrase": uuid4().hex}):
                await local(w, "peer_send", addr=listener["addr"], host_id=host_id,
                            version=1, credential=True, denied=FORBIDDEN, **fields)
        print("PASS  Local-only authentication cannot cross the pairing, even sealed")
    # In the control case both devices allow a credential but the sender omits it.
    options = {"credential": True} if selected else {}
    sent = await local(w, "peer_send", addr=listener["addr"], host_id=host_id,
                       version=1, **options)
    status = await local(l, "peer_info")
    check(status["last_sync"] == {"ok": True, "data": sent}, "import not acknowledged")
    check(sent == {"host_id": host_id, "version": 1, "credential": selected},
          "wrong imported profile or credential selection")


async def reject_duplicates(w, l, target, other):
    initial = await local(l, "hosts")
    for version, sender_code, receiver_code in ((1, "PEER_REPLAY", "PEER_REPLAY"),
                                              (2, "FORBIDDEN", "DUPLICATE_ID")):
        listener = await local(l, "peer_listen", kind="sync", bind=BIND)
        await local(w, "peer_send", addr=listener["addr"], host_id=other, version=version,
                    credential=True, denied=FORBIDDEN)
        await local(w, "peer_send", addr=listener["addr"], host_id=target, version=version,
                    denied={sender_code})
        status = await local(l, "peer_info")
        check(status["last_sync"].get("code") == receiver_code,
              "wrong receiver rejection for replay or profile conflict")
        check(await local(l, "hosts") == initial, "rejected sync changed the catalog")
    print("PASS  Version replay, conflicting profile and out-of-scope credential rejected")


async def sync_after_restart(w, l, target):
    initial = await local(l, "hosts")
    listener = await local(l, "peer_listen", kind="sync", bind=BIND)
    await local(w, "peer_send", addr=listener["addr"], host_id=target,
                version=1, denied={"PEER_REPLAY"})
    check((await local(l, "peer_info"))["last_sync"].get("code") == "PEER_REPLAY",
          "Worker restart did not restore the sync replay fence")
    listener = await local(l, "peer_listen", kind="sync", bind=BIND)
    await local(w, "peer_send", addr=listener["addr"], host_id=target,
                version=3, denied=FORBIDDEN)
    status = await local(l, "peer_info")
    check(status["last_sync"].get("code") == "DUPLICATE_ID",
          "restored pairing accepted an already-present host snapshot")
    check(await local(l, "hosts") == initial,
          "restored pairing changed the catalog during a duplicate sync")
    print("PASS  Restored pairing can reconnect and safely reject a duplicate snapshot")


async def provision(w, l, fixture):
    address = {"host": "127.0.0.1", "port": fixture["port"]}
    pin = (await local(w, "probe", **address))["fingerprint"]
    check(pin == fixture["host_fingerprint"], "unexpected fixture fingerprint")
    profile = dict(**address, fingerprint=pin, username=fixture["username"])
    control = await local(w, "add_host", **profile, name="control",
                          auth={"kind": "password", "secret": fixture["password"]})
    selected = await local(w, "add_host", **profile, name="selected",
                           auth={"kind": "key", "pem": fixture["client_private_key"]})
    check(control["unlocked"] and selected["unlocked"], "source credential missing")
    other, target = control["id"], selected["id"]
    await pair(w, l, other)
    await sync(w, l, other, False)
    imported = await local(l, "hosts")
    check([(h["id"], h["unlocked"]) for h in imported] == [(other, False)],
          "unselected host or credential transferred")
    await local(l, "open", host_id=other, denied={"CREDENTIAL_REQUIRED"})
    await local(w, "peer_revoke")
    await local(l, "peer_revoke")
    await pair(w, l, target)
    await sync(w, l, target, True)
    await reject_duplicates(w, l, target, other)
    await restart_pair(w, l, target)
    await sync_after_restart(w, l, target)
    profiles = {h["id"]: h for h in await local(l, "hosts")}
    check(set(profiles) == {other, target} and not profiles[other]["unlocked"]
          and not profiles[target]["unlocked"] and not profiles[target]["protected"],
          "credential selection or restart lock state mismatch")
    check(all(profiles[target][key] == val for key, val in profile.items()),
          "SSH endpoint, pin or login identity changed")
    await local(l, "unlock", host_id=target,
                auth={"kind": "key", "pem": fixture["client_private_key"]})
    print("PASS  One unlocked SSH key imported, unchecked control remained locked")
    return target, other


async def exercise(w, l, target, other):
    async def grant(agent, hosts):
        issued = await local(l, "grant", id=agent, label=agent, mode="operate", host_ids=hosts)
        return issued["token"]

    options = dict(kind="rpc", bind=BIND)
    browser = await local(l, "web_login")
    broad = await grant("too-broad", [target, other])
    # Only the ephemeral owner token in this test's own fresh runtime.
    owner = (l.home / "owner.token").read_text(encoding="utf-8").strip()
    for token in (owner, browser["token"], broad):
        await local(l, "peer_listen", **options, agent_token=token, denied=FORBIDDEN)
    token = await grant("peer-agent", [target])
    listener = await local(l, "peer_listen", **options, agent_token=token)
    addr = listener["addr"]

    async def remote(body):
        return await local(w, "peer_rpc", addr=addr, request=body)

    previous_events = await local(w, "events")
    who = await rpc(remote, "whoami")
    check(who["id"] == "peer-agent" and not who["owner"] and not who["local"],
          "RPC did not use the restricted execution-node Agent")
    await restart_worker_only(w)
    who = await rpc(remote, "whoami")
    check(who["id"] == "peer-agent" and not who["owner"] and not who["local"],
          "RPC did not reconnect after a one-sided Worker restart")
    print("PASS  One-sided Worker restart preserves RPC sequence progress")
    hosts = await rpc(remote, "hosts")
    check([h["id"] for h in hosts] == [target], "RPC escaped the selected host")
    check(await local(w, "events") == previous_events, "peer reads flooded the activity log")
    draft = await rpc(remote, "remember", host_id=target, text="Disposable peer maintenance note")
    await rpc(remote, "memory", host_id=other, denied=FORBIDDEN)
    check((await rpc(remote, "memory", host_id=target))[0]["id"] == draft["id"],
          "peer could not read its own maintenance draft")
    await rpc(remote, "approve_memory", id=draft["id"], denied=FORBIDDEN)
    await local(l, "approve_memory", id=draft["id"])
    check((await rpc(remote, "memory", host_id=target))[0]["confirmed"], "approval was not visible")
    await rpc(remote, "open", host_id=other, denied=FORBIDDEN)
    await rpc(remote, "peer_info", denied=FORBIDDEN)
    await rpc(remote, "grant", denied=FORBIDDEN)
    print("PASS  RPC used one scoped Agent and denied management and unrelated hosts")

    opened = await rpc(remote, "open", host_id=target)
    sid = opened["session_id"]
    check(opened["controller"] == "peer-agent" and opened["host_id"] == target,
          "wrong SSH controller or host")
    check(not await local(w, "sessions"), "unexpected local SSH session")
    first = await observe(remote, sid, "PROMPT 1")
    identity = dialogue(first, 1)
    dialogue(await observe(l.owner, sid, "PROMPT 1"), 1, identity)
    answer = dict(session_id=sid, epoch=opened["epoch"], data="first\r", request_id=uuid4().hex)
    receipt = await rpc(remote, "input", **answer)
    dialogue(await observe(remote, sid, "PROMPT 2"), 2, identity)
    # Only repeat an already acknowledged operation to verify the Worker receipt.
    check(await rpc(remote, "input", **answer) == receipt, "duplicate input receipt changed")
    await rpc(remote, "input", session_id=sid, epoch=opened["epoch"], data="second\r")
    dialogue(await observe(remote, sid, "DONE "), 3, identity)
    print("PASS  Same execution-node SSH connection and PTY, both answers counted once")

    await local(l, "revoke", id="peer-agent")
    await rpc(remote, "whoami", denied=FORBIDDEN)
    await local(l, "peer_revoke")
    check(not (await local(l, "peer_info"))["paired"], "receiver still paired")
    await local(l, "open", host_id=target, denied={"CREDENTIAL_REQUIRED"})
    await local(w, "peer_rpc", addr=addr, request={"op": "whoami"},
                denied={"PEER_FAILED", "FORBIDDEN"})
    await local(w, "peer_revoke")
    await local(w, "peer_rpc", addr=addr, request={"op": "whoami"}, denied={"PEER_UNPAIRED"})
    await restart(w)
    await restart(l)
    check(not (await local(w, "peer_info"))["paired"]
          and not (await local(l, "peer_info"))["paired"],
          "revoked pairing returned after Worker restart")
    print("PASS  Agent and pairing revocations enforced, imported key locked")


async def run():
    parser = argparse.ArgumentParser()
    parser.add_argument("--bin-dir", type=Path, default=ROOT / "target/debug")
    options = parser.parse_args()
    suffix = ".exe" if os.name == "nt" else ""
    binaries = {name: options.bin_dir.resolve() / (name + suffix)
                for name in ("nyoru", "nyoru-worker", "nyorud")}
    check(all(path.is_file() for path in binaries.values()), "missing target/debug binary")
    with tempfile.TemporaryDirectory(prefix="nyoru-peers-") as temp:
        async with AsyncExitStack() as stack:
            def isolated(name):
                base = Path(temp).resolve() / name
                base.mkdir(mode=0o700)
                return Runtime(base, binaries, stack)

            w, l = isolated("w"), isolated("l")
            fixture = await w.fixture()
            await start(w)
            await start(l)
            target, other = await provision(w, l, fixture)
            await exercise(w, l, target, other)


if __name__ == "__main__":
    try:
        asyncio.run(run())
    except Failure as exc:
        sys.exit(f"FAIL  {exc}")
    except Exception as exc:
        # Raw exceptions, terminal output and CLI responses may contain secrets.
        sys.exit(f"FAIL  {type(exc).__name__} during isolated peer test")
    print("PASS  Both temporary runtimes removed")
