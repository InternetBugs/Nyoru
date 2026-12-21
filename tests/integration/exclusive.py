"""Sealed-credential stashing and coordinator-gated strict exclusive (B10).

Run from the repository root with the fixture Python environment, for example
target/ssh-fixture-venv/Scripts/python.exe -I -B tests/integration/exclusive.py
"""

import asyncio
from contextlib import AsyncExitStack
import os
from pathlib import Path
import secrets
import socket
import sys
import tempfile
from uuid import uuid4

# Reuse the isolated fixture, CLI stdin transport and exact PTY dialogue checks.
sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parent))
from e2e import LOOPBACK, Failure, ROOT, Runtime, WAIT, check, dialogue, observe, rpc

BIND = "127.0.0.1:0"
CREDENTIAL_REQUIRED = {"CREDENTIAL_REQUIRED"}
UNLOCK_FAILED = {"UNLOCK_FAILED"}
UNREACHABLE = {"PEER_UNREACHABLE"}
HELD = {"EXCLUSIVE_HELD"}
# e2e.rpc already journals these; the peer, vault and exclusive writes do not.
EXTRA_WRITES = {"unlock", "peer_init", "peer_pair", "peer_listen", "peer_send",
                "peer_exclusive", "peer_revoke"}


async def local(node, op, **args):
    if op in EXTRA_WRITES:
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
    who = await local(node, "whoami")
    check(who["owner"] and who["local"], "unexpected local identity")


def refused_port():
    # A loopback port with nothing behind it: the coordinator cannot confirm.
    with socket.socket() as s:
        s.bind((LOOPBACK, 0))
        return s.getsockname()[1]


async def pair(w, l, host_id):
    workspace = uuid4().hex
    a = await local(w, "peer_init", workspace=workspace)
    b = await local(l, "peer_init", workspace=workspace)
    for node, peer in ((w, b), (l, a)):
        status = await local(node, "peer_pair", invite=peer["invite"], host_id=host_id,
                             credential=True)
        check(status["paired"] and status["host_id"] == host_id, "wrong pairing scope")


async def provision(w, fixture):
    address = {"host": LOOPBACK, "port": fixture["port"]}
    pin = (await local(w, "probe", **address))["fingerprint"]
    check(pin == fixture["host_fingerprint"], "unexpected fixture fingerprint")
    host = await local(w, "add_host", **address, name="stashed",
                       username=fixture["username"], fingerprint=pin,
                       auth={"kind": "key", "pem": fixture["client_private_key"]})
    check(host["unlocked"], "source credential missing")
    return host["id"]


async def stash(w, l, host, fixture):
    # (a) The delegated device only ever holds ciphertext and delivery metadata.
    phrase = secrets.token_urlsafe(24)
    listener = await local(l, "peer_listen", kind="sync", bind=BIND)
    sent = await local(w, "peer_send", addr=listener["addr"], host_id=host,
                       version=1, credential=True, vault_passphrase=phrase)
    check(sent == {"host_id": host, "version": 1, "credential": True, "sealed": True},
          "wrong sealed transfer receipt")
    status = await local(l, "peer_info")
    check(status["last_sync"] == {"ok": True, "data": sent}, "sealed import not acknowledged")
    rows = await local(l, "hosts")
    check(len(rows) == 1 and rows[0]["id"] == host and rows[0]["protected"] is True
          and rows[0]["unlocked"] is False, "stash imported a usable credential")
    await local(l, "open", host_id=host, denied=CREDENTIAL_REQUIRED)
    await local(l, "exec", host_id=host, command="pwd", denied=CREDENTIAL_REQUIRED)
    await local(l, "unlock", host_id=host, vault_passphrase=secrets.token_urlsafe(24),
                denied=UNLOCK_FAILED)
    stored = b"".join(path.read_bytes() for path in sorted(l.home.glob("workspace.sqlite3*")))
    check(fixture["host_fingerprint"].encode() in stored, "store scan missed the imported profile")
    check(b"PRIVATE KEY" not in stored, "plaintext key material in the stash store")
    # Only the passphrase holder, reached out of band, can ever unseal.
    await local(l, "unlock", host_id=host, vault_passphrase=phrase)
    opened = await local(l, "open", host_id=host)
    state = await observe(l.owner, opened["session_id"], "PROMPT 1")
    dialogue(state, 1)
    print("PASS  Stash device held only ciphertext, no plaintext through any op")


async def coordinator(node, host):
    token = (await local(node, "grant", id=uuid4().hex, label="peer-agent",
                         mode="operate", host_ids=[host]))["token"]
    return (await local(node, "peer_listen", kind="rpc", bind=BIND,
                        agent_token=token))["addr"]


async def exclusive(w, l, host):
    # (b) No coordinator confirmation: neither side may begin the exclusive.
    check((await local(w, "peer_info"))["exclusive"] is None, "unexpected exclusive state")
    check((await local(l, "peer_info"))["exclusive"] is None, "unexpected exclusive state")
    for node in (w, l):
        await local(node, "peer_exclusive", host_id=host,
                    addr=f"{LOOPBACK}:{refused_port()}", denied=UNREACHABLE)
        check((await local(node, "peer_info"))["exclusive"] is None,
              "unconfirmed request began the exclusive")
    print("PASS  Both sides denied while the coordinator was unreachable")

    l_addr, w_addr = await coordinator(l, host), await coordinator(w, host)
    granted = await local(w, "peer_exclusive", host_id=host, addr=l_addr)
    check(granted == {"host_id": host, "holder": "local"}, "wrong exclusive grant receipt")
    check((await local(w, "peer_info"))["exclusive"] == "local", "holder state not recorded")
    check((await local(l, "peer_info"))["exclusive"] == "peer", "coordinator state not recorded")
    await local(l, "peer_exclusive", host_id=host, addr=w_addr, denied=HELD)
    check((await local(l, "peer_info"))["exclusive"] == "peer", "denied side began the exclusive")
    held = await local(w, "peer_exclusive", host_id=host, addr=f"{LOOPBACK}:{refused_port()}")
    check(held == granted, "coordinator loss disturbed the current holder")
    print("PASS  One holder confirmed by the live coordinator, the other side refused")


async def crossed(w, l, host):
    for node in (w, l):
        await local(node, "peer_revoke")
    await pair(w, l, host)
    nodes = (w, l)
    addresses = [await coordinator(node, host) for node in nodes]
    # Each listener serves one connection at a time. Hold both queues until
    # both Workers have actually entered the waiting state, in either order.
    async with asyncio.timeout(WAIT), asyncio.TaskGroup() as group:
        async with AsyncExitStack() as gates:
            for addr in addresses:
                _, writer = await asyncio.open_connection(LOOPBACK, int(addr.split(":")[1]))
                gates.callback(writer.close)
            attempts = [group.create_task(node.owner(dict(
                op="peer_exclusive", host_id=host, addr=addresses[1-i], request_id=uuid4().hex,
            ))) for i, node in enumerate(nodes)]
            for node in nodes:
                while not (await local(node, "peer_info"))["exclusive_pending"]:
                    await asyncio.sleep(0.02)
            await local(w, "peer_exclusive", host_id=host, addr=addresses[1], denied=HELD)
    info = [await local(node, "peer_info") for node in nodes]
    winner = min(range(2), key=lambda i: info[i]["invite"]["device"])
    loser = 1 - winner
    check(attempts[winner].result().get("data") == {"host_id": host, "holder": "local"}
          and attempts[loser].result().get("code") == "EXCLUSIVE_HELD",
          "crossed requests did not elect exactly one holder")
    check(info[winner]["exclusive"] == "local" and info[loser]["exclusive"] == "peer"
          and not any(item["exclusive_pending"] for item in info), "inconsistent exclusive state")
    await local(nodes[loser], "peer_exclusive", host_id=host, addr=addresses[winner], denied=HELD)
    print("PASS  Crossed live requests elected one holder and both Workers agreed")


async def run():
    suffix = ".exe" if os.name == "nt" else ""
    binaries = {name: ROOT / "target/mesh-fixture/debug" / (name + suffix)
                for name in ("nyoru", "nyoru-worker", "nyorud")}
    check(all(path.is_file() for path in binaries.values()), "missing fixture binary, run pnpm check b10")
    with tempfile.TemporaryDirectory(prefix="nyoru-exclusive-") as temp:
        async with AsyncExitStack() as stack:
            def isolated(name):
                base = Path(temp).resolve() / name
                base.mkdir(mode=0o700)
                return Runtime(base, binaries, stack)

            w, l = isolated("w"), isolated("l")
            fixture = await w.fixture()
            await start(w)
            await start(l)
            host = await provision(w, fixture)
            await pair(w, l, host)
            await stash(w, l, host, fixture)
            await exclusive(w, l, host)
            await crossed(w, l, host)


if __name__ == "__main__":
    try:
        asyncio.run(run())
    except Failure as exc:
        sys.exit(f"FAIL  {exc}")
    except Exception as exc:
        # Raw exceptions, terminal output and CLI responses may contain secrets.
        sys.exit(f"FAIL  {type(exc).__name__} during isolated exclusive test")
    print("PASS  Both temporary runtimes removed")
