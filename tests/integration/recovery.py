"""Joint recovery of workspace admin rights (Q52/Q63) across local runtimes.

Four isolated loopback runtimes play the drill: intake host L, designated
confirmer N, device W (lost mid-drill) and the new device W2. Only the
admin-right face runs here — credential backups stay sealed and the unseal
path is out of scope. A fresh workspace id is minted by L's first
recovery_set and copied to the other devices out of band, exactly as a user
would read it from one screen and type it into the next.

Run from the repository root with the fixture Python environment, for example
target/ssh-fixture-venv/Scripts/python.exe -I -B tests/integration/recovery.py
"""

import asyncio
from contextlib import AsyncExitStack
import os
from pathlib import Path
import secrets
import sys
import tempfile
from uuid import uuid4

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parent))
from e2e import LOOPBACK, Failure, ROOT, Runtime, WAIT, check, rpc

BIND = "127.0.0.1:0"
NOT_DESIGNATED = {"RECOVERY_NOT_DESIGNATED"}
UNDESIGNATED = {"RECOVERY_NOT_DESIGNATED", "RECOVERY_NOT_CONFIGURED"}
QUORUM = {"RECOVERY_QUORUM"}
DUPLICATE = {"RECOVERY_DUPLICATE"}
GRANTED = {"RECOVERY_GRANTED"}
FORGED = {"FORBIDDEN", "RECOVERY_QUORUM"}
# The revoked device still holds its old pairing keys; every mesh path it
# can reach with them fails closed.
DEAD_CHANNEL = {"FORBIDDEN", "PEER_UNREACHABLE", "PEER_FAILED", "PEER_TIMEOUT"}
# e2e.rpc already journals these; the peer and recovery writes do not.
EXTRA_WRITES = {"recovery_set", "recovery_intake", "recovery_confirm",
                "recovery_accept", "recovery_grant", "recovery_claim"}


async def local(node, op, **args):
    if op in EXTRA_WRITES or (op.startswith("peer_") and op != "peer_info"):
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
    check(who["owner"] and who["local"] and not who["demo"], "unexpected local identity")


async def pair(a, b, host_id, credential):
    workspace = uuid4().hex
    x = await local(a, "peer_init", workspace=workspace)
    y = await local(b, "peer_init", workspace=workspace)
    for node, peer in ((a, y), (b, x)):
        status = await local(node, "peer_pair", invite=peer["invite"], host_id=host_id,
                             credential=credential)
        check(status["paired"] and status["host_id"] == host_id
              and status["credential"] is credential, "wrong pairing scope")


async def provision(node, fixture):
    address = {"host": LOOPBACK, "port": fixture["port"]}
    pin = (await local(node, "probe", **address))["fingerprint"]
    check(pin == fixture["host_fingerprint"], "unexpected fixture fingerprint")
    host = await local(node, "add_host", **address, name="recovery",
                       username=fixture["username"], fingerprint=pin,
                       auth={"kind": "key", "pem": fixture["client_private_key"]})
    check(host["unlocked"], "source credential missing")
    return host["id"]


async def stash(holder, receiver, host):
    # W's old backup: only ever ciphertext plus delivery metadata.
    phrase = secrets.token_urlsafe(24)
    listener = await local(receiver, "peer_listen", kind="sync", bind=BIND)
    sent = await local(holder, "peer_send", addr=listener["addr"], host_id=host,
                       version=1, credential=True, vault_passphrase=phrase)
    check(sent == {"host_id": host, "version": 1, "credential": True, "sealed": True},
          "wrong sealed transfer receipt")
    rows = await local(receiver, "hosts")
    check(len(rows) == 1 and rows[0]["id"] == host and rows[0]["protected"] is True,
          "stash imported a usable credential")


async def rpc_listener(node, host):
    token = (await local(node, "grant", id="recovery-relay", label="recovery-relay",
                         mode="operate", host_ids=[host]))["token"]
    return (await local(node, "peer_listen", kind="rpc", bind=BIND,
                        agent_token=token))["addr"]


async def relay(node, addr, request):
    # peer_rpc returns the inner envelope; surface its data or raise.
    reply = await local(node, "peer_rpc", addr=addr, request=request)
    check(reply.get("ok") is True and "data" in reply, "relayed recovery call failed")
    return reply["data"]


async def unconfigured(w2):
    # Q63: the product stays usable with no recovery plan at all.
    state = await local(w2, "recovery_list")
    check(state["ready"] is False and state["configured"] is False
          and state["workspace"] is None and state["required"] == 0
          and state["requests"] == [], "fresh runtime reported a recovery plan")
    snippets = await local(w2, "snippet_list")
    check("snippets" in snippets, "ordinary owner op degraded without a plan")
    print("PASS  Unconfigured runtime fully usable, ready:false reported")


async def configure(l, n, w, w2, labels):
    plan = await local(l, "recovery_set", required=2, devices=labels)
    workspace = plan["workspace"]
    for node in (n, w):
        status = await local(node, "recovery_set", workspace=workspace, required=2,
                             devices=labels)
        check(status["workspace"] == workspace, "workspace id drifted between devices")
    # A candidate device can never write itself into the plan.
    await local(w2, "recovery_set", workspace=workspace, required=2, devices=labels,
                denied=NOT_DESIGNATED)
    for node in (l, n, w):
        state = await local(node, "recovery_list")
        check(state["ready"] is True and state["required"] == 2
              and state["workspace"] == workspace, "configured plan not ready")
    return workspace


async def alone_cannot(l, w2, workspace, w2_id, l_id, devices):
    intake = (await local(l, "recovery_intake", device=w2_id))["intake"]
    own = await local(l, "recovery_confirm", workspace=workspace, intake=intake,
                      device=w2_id)
    check(own["confirmed"] == [l_id], "intake host confirm not recorded")
    await local(l, "recovery_confirm", workspace=workspace, intake=intake,
                device=w2_id, denied=DUPLICATE)
    await local(l, "recovery_grant", intake=intake, denied=QUORUM)
    state = await local(w2, "recovery_list")
    check(state["managed"] == [], "candidate gained admin without quorum")
    # Q52: no single-device offline takeover key exists — a forged grant
    # certificate with fabricated confirmations must be refused.
    forged = {"workspace": workspace, "intake": intake, "device": w2_id,
              "devices": devices, "required": 2,
              "confirmers": [{"device": l_id, "key": "AAAA", "signature": "AAAA"}],
              "granted_by": l_id, "granted_key": "AAAA", "granted_at": 1,
              "signature": "AAAA"}
    await local(w2, "recovery_claim", grant=forged, denied=FORGED)
    print("PASS  Intake host alone could not grant; forged grant refused")
    return intake


async def joint_completion(l, n, w2, workspace, intake, n_addr, w2_id, l_id, n_id):
    asked = await relay(l, n_addr, {"op": "recovery_ask", "workspace": workspace,
                                   "intake": intake, "device": w2_id})
    check(asked == {"workspace": workspace, "intake": intake, "pending": True},
          "wrong ask receipt")
    requests = (await local(n, "recovery_list"))["requests"]
    check(any(r["intake"] == intake and r["device"] == w2_id and r["asker"] == l_id
              and r["confirmed"] is False for r in requests),
          "designated device never received the ask")
    await local(n, "recovery_confirm", workspace=workspace, intake=intake, device=w2_id)
    await local(n, "recovery_confirm", workspace=workspace, intake=intake,
                device=w2_id, denied=DUPLICATE)
    polled = await relay(l, n_addr, {"op": "recovery_poll", "workspace": workspace,
                                     "intake": intake})
    check(polled["confirmed"] is True and polled["device"] == w2_id
          and polled["confirm"]["device"] == n_id, "wrong poll receipt")
    accepted = await local(l, "recovery_accept", intake=intake,
                           confirm=polled["confirm"])
    check(accepted["confirmed"] == [l_id, n_id], "joint confirmation not recorded")
    granted = await local(l, "recovery_grant", intake=intake)
    check(granted["granted"] is True and granted["grant"]["device"] == w2_id,
          "grant certificate not issued")
    claim = await local(w2, "recovery_claim", grant=granted["grant"])
    check(claim["granted"] is True and claim["workspace"] == workspace,
          "new device claim rejected")
    state = await local(w2, "recovery_list")
    check(state["managed"] and state["managed"][0]["workspace"] == workspace,
          "claimed admin right not listed")
    print("PASS  Two designated devices confirmed, new device claimed admin")


async def duplicates(l, n, workspace, intake, w2_id):
    await local(l, "recovery_confirm", workspace=workspace, intake=intake,
                device=w2_id, denied=GRANTED)
    await local(n, "recovery_confirm", workspace=workspace, intake=intake,
                device=w2_id, denied=DUPLICATE)
    await local(l, "recovery_grant", intake=intake, denied=GRANTED)
    print("PASS  Reconfirmation and regrant refused after completion")


async def revoked_confirmer(l, n, w, w2, workspace, w2_id, n_addr, l_id, w_id):
    # Q51: revocation wins. N's designation is revoked on the intake host;
    # N's stale local plan still lets it confirm, but the proof does not count.
    await local(l, "recovery_set", workspace=workspace, required=2,
                devices=[{"id": l_id, "label": "L"}, {"id": w_id, "label": "W"}])
    intake = (await local(l, "recovery_intake", device=w2_id))["intake"]
    own = await local(l, "recovery_confirm", workspace=workspace, intake=intake,
                      device=w2_id)
    check(own["confirmed"] == [l_id], "intake host confirm not recorded")
    await relay(l, n_addr, {"op": "recovery_ask", "workspace": workspace,
                             "intake": intake, "device": w2_id})
    await local(n, "recovery_confirm", workspace=workspace, intake=intake,
                device=w2_id)
    polled = await relay(l, n_addr, {"op": "recovery_poll", "workspace": workspace,
                                     "intake": intake})
    check(polled["confirmed"] is True, "stale local plan blocked N's confirm")
    await local(l, "recovery_accept", intake=intake, confirm=polled["confirm"],
                denied=NOT_DESIGNATED)
    await local(l, "recovery_grant", intake=intake, denied=QUORUM)
    # The revoked W never received any ask, so it has nothing to confirm.
    await local(w, "recovery_confirm", workspace=workspace, intake=intake,
                device=w2_id, denied={"NOT_FOUND"})
    await local(w2, "recovery_confirm", workspace=workspace, intake=intake,
                device=w2_id, denied=UNDESIGNATED)
    print("PASS  Revoked and undesignated confirmations never counted")


async def run():
    suffix = ".exe" if os.name == "nt" else ""
    binaries = {name: ROOT / "target/debug" / (name + suffix)
                for name in ("nyoru", "nyoru-worker", "nyorud")}
    check(all(path.is_file() for path in binaries.values()), "missing target/debug binary")
    with tempfile.TemporaryDirectory(prefix="nyoru-recovery-") as temp:
        async with AsyncExitStack() as stack:
            def isolated(name):
                base = Path(temp).resolve() / name
                base.mkdir(mode=0o700)
                return Runtime(base, binaries, stack)

            l, n, w, w2 = (isolated(k) for k in ("l", "n", "w", "w2"))
            fixture = await l.fixture()
            for node in (l, n, w, w2):
                await start(node)
            host = await provision(l, fixture)

            await unconfigured(w2)
            await pair(l, w, host, credential=True)
            await stash(l, w, host)

            l_id = (await local(l, "recovery_list"))["device"]
            w_id = (await local(w, "recovery_list"))["device"]
            n_id = (await local(n, "recovery_list"))["device"]
            w2_id = (await local(w2, "recovery_list"))["device"]
            labels = [{"id": i, "label": k.upper()} for i, k in
                      ((l_id, "l"), (w_id, "w"), (n_id, "n"))]
            workspace = await configure(l, n, w, w2, labels)

            # W goes missing: its pairing is revoked and its old backup can no
            # longer ride any channel of the fresh pairing below.
            await local(l, "peer_revoke")
            await pair(l, n, host, credential=False)
            # N's catalog needs the host record before it can host the RPC
            # listener's agent grant: sync the metadata, never the key.
            relayed = await local(n, "peer_listen", kind="sync", bind=BIND)
            sent = await local(l, "peer_send", addr=relayed["addr"], host_id=host,
                               version=1, credential=False)
            check(sent == {"host_id": host, "version": 1, "credential": False},
                  "wrong metadata transfer receipt")
            listener = await local(l, "peer_listen", kind="sync", bind=BIND)
            await local(w, "peer_send", addr=listener["addr"], host_id=host,
                        version=2, credential=False, denied=DEAD_CHANNEL)
            print("PASS  Revoked device's old backup cannot reopen access")

            n_addr = await rpc_listener(n, host)
            intake = await alone_cannot(l, w2, workspace, w2_id, l_id, labels)
            await joint_completion(l, n, w2, workspace, intake, n_addr, w2_id,
                                   l_id, n_id)
            await duplicates(l, n, workspace, intake, w2_id)
            await revoked_confirmer(l, n, w, w2, workspace, w2_id, n_addr, l_id, w_id)


if __name__ == "__main__":
    try:
        asyncio.run(run())
    except Failure as exc:
        sys.exit(f"FAIL  {exc}")
    except Exception as exc:
        # Raw exceptions, terminal output and CLI responses may contain secrets.
        sys.exit(f"FAIL  {type(exc).__name__} during isolated recovery test")
    print("PASS  All temporary runtimes removed")
