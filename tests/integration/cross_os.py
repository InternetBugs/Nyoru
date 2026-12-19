"""Windows W -> Debian WSL L -> disposable SSH server on L's loopback.

Run target/ssh-fixture-venv/Scripts/python.exe -I -B tests/integration/cross_os.py
after building the three debug binaries on each OS. Requires WSL localhost
forwarding. The private child pipes coordinate the two test drivers only.
Sync and all remote operations use the Workers' own paired TCP connections.
"""

import asyncio
from contextlib import AsyncExitStack, asynccontextmanager
import json
import os
from pathlib import Path
import platform
import sys
import tempfile
from types import SimpleNamespace
from uuid import uuid4

import asyncssh

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parent))
from e2e import (Failure, LIMIT, LOOPBACK, NULL, PIPE, ROOT, Runtime, WAIT, check,
                 dialogue, encode, metadata, observe, rpc, stop)
from peers import BIND, FORBIDDEN, local, start


LINUX_PYTHON = os.environ.get("NYORU_WSL_PYTHON", "target/wsl-venv/bin/python")
LINUX_BIN = os.environ.get("NYORU_WSL_BIN", "target/wsl/debug")
AGENT = "cross-os-agent"


@asynccontextmanager
async def runtime():
    windows = os.name == "nt"
    folder = ROOT / "target/debug" if windows else Path(sys.argv[2]).resolve()
    binaries = {name: folder / (name + (".exe" if windows else ""))
                for name in ("nyoru", "nyoru-worker", "nyorud")}
    check(all(path.is_file() for path in binaries.values()), "missing debug binaries")
    with tempfile.TemporaryDirectory(prefix="nyoru-cross-", dir=None if windows else "/tmp") as temp:
        base = Path(temp).resolve()
        if not windows:
            check(base.parent == Path("/tmp") and base.stat().st_mode & 0o777 == 0o700,
                  "insecure Linux test directory")
        async with AsyncExitStack() as stack:
            node = Runtime(base, binaries, stack)
            await start(node)
            check(not await local(node, "hosts") and not await local(node, "sessions"),
                  "expected an empty runtime")
            yield node
    check(not base.exists(), "temporary runtime still present")


async def pair_with(node, invite, target):
    status = await local(node, "peer_pair", invite=invite, host_id=target, credential=True)
    check(status["paired"] and status["host_id"] == target and status["credential"],
          "unexpected pairing scope")


def send(stage, **data):
    # Private WSL child stdout, never the test runner's console.
    sys.stdout.buffer.write(encode(dict(stage=stage, **data)) + b"\n")
    sys.stdout.buffer.flush()


async def receive(stage):
    line = await asyncio.to_thread(sys.stdin.buffer.readline, LIMIT)
    check(line.endswith(b"\n"), "parent disconnected")
    request = json.loads(line)
    check(request["stage"] == stage, "unexpected test stage")
    return request


async def ssh_fixture(node, public_key):
    # Reuse the exact dialogue but supply W's public key. No private key or
    # Agent token is ever sent on the test driver's control pipes.
    sys.path.insert(0, str(ROOT / "tests/fixtures"))
    from ssh_server import FixtureServer

    host_key = asyncssh.generate_private_key("ssh-ed25519")
    client = asyncssh.import_public_key(public_key)
    user = "nyoru-" + uuid4().hex
    options = SimpleNamespace(alternate_screen=False, chinese=False)

    # Count completed authentications separately from the unauthenticated
    # fingerprint probe. Check the server's counters as well as both screens.
    stats = SimpleNamespace(logins=0, sessions=[])

    class Server(FixtureServer):
        def auth_completed(self):
            stats.logins += 1

        def session_requested(self):
            chan, session = super().session_requested()
            stats.sessions.append(session)
            return chan, session

    def server():
        return Server(user, uuid4().hex, client, options)

    listener = await node.stack.enter_async_context(asyncssh.listen(
        LOOPBACK, 0, config=None, server_factory=server, server_host_keys=[host_key],
        authorized_client_keys=None, password_auth=False, kbdint_auth=False,
        host_based_auth=False, gss_host=None, gss_auth=False, gss_kex=False,
        agent_forwarding=False, x11_forwarding=False, accept_env=None,
        line_editor=False, login_timeout=WAIT, rdns_lookup=False,
    ))
    endpoint = dict(host=LOOPBACK, port=listener.get_port())
    pin = (await local(node, "probe", **endpoint))["fingerprint"]
    check(pin == host_key.get_fingerprint("sha256"), "fixture fingerprint mismatch")
    return dict(**endpoint, fingerprint=pin, username=user), stats


async def publish(node, kind, **args):
    listener = await local(node, "peer_listen", kind=kind, bind=BIND, **args)
    # WSL publishes new ports asynchronously. Probe a separate listener opened
    # afterwards so a readiness check cannot consume the one-shot sync accept.
    ready = asyncio.Event()
    nonce = uuid4().hex

    def signal(reader, writer):
        writer.write(nonce.encode("ascii"))
        writer.close()
        ready.set()

    async with await asyncio.start_server(signal, LOOPBACK, 0) as server:
        send(kind, addr=listener["addr"], port=server.sockets[0].getsockname()[1], nonce=nonce)
        await asyncio.wait_for(ready.wait(), WAIT)


async def linux():
    check(sys.platform == "linux" and platform.freedesktop_os_release()["ID"] == "debian"
          and not sys.stdin.isatty() and not sys.stdout.isatty(), "expected Debian child pipes")
    os.umask(0o077)
    hello = await receive("init")
    async with runtime() as node:
        os.environ.clear()
        os.environ.update(node.env)
        profile, stats = await ssh_fixture(node, hello["public_key"])
        init = await local(node, "peer_init", workspace=hello["invite"]["workspace"])
        send("init", invite=init["invite"], profile=profile)
        target = (await receive("sync"))["target"]
        await pair_with(node, hello["invite"], target)
        await publish(node, "sync")

        await receive("rpc")
        info = await local(node, "peer_info")
        receipt = dict(host_id=target, credential=True, version=1)
        check(info["last_sync"] == {"ok": True, "data": receipt}, "missing sync acknowledgement")
        hosts = await local(node, "hosts")
        check(len(hosts) == 1 and hosts[0]["id"] == target and hosts[0]["unlocked"]
              and not hosts[0]["protected"] and all(hosts[0][k] == v for k, v in profile.items()),
              "wrong imported credential, endpoint or pin")
        grant = await local(node, "grant", id=AGENT, label=AGENT, mode="operate", host_ids=[target])
        await publish(node, "rpc", agent_token=grant["token"])

        # There is deliberately no command to open SSH or send input on this pipe.
        for stage, prompt in ((1, "PROMPT 1"), (3, "DONE ")):
            expected = await receive("verify")
            sessions = await local(node, "sessions")
            check(len(sessions) == 1 and sessions[0]["host_id"] == target
                  and sessions[0]["session_id"] == expected["sid"], "wrong execution node")
            state = await observe(node.owner, expected["sid"], prompt)
            dialogue(state, stage, expected["identity"])
            check(stats.logins == 1 and len(stats.sessions) == 1, "unexpected SSH login or channel")
            session = stats.sessions[0]
            count = 0 if stage == 1 else 1
            check(session.channel.get_terminal_type() and session.counts == dict(first=count, second=count),
                  "missing PTY or incorrect server counts")
            send("verify")

        await receive("revoke")
        await local(node, "revoke", id=AGENT)
        send("revoke")
        await receive("unpair")
        await local(node, "peer_revoke")
        check(not (await local(node, "peer_info"))["paired"]
              and not (await local(node, "hosts"))[0]["unlocked"], "imported credential still live")
    send("unpair")


async def exchange(child, stage, **data):
    async with asyncio.timeout(WAIT * 2):
        child.stdin.write(encode(dict(stage=stage, **data)) + b"\n")
        await child.stdin.drain()
        line = await child.stdout.readline()
        check(line.endswith(b"\n"), f"Debian helper stopped during {stage}")
        reply = json.loads(line)
        check(reply["stage"] == stage, f"Debian check failed during {stage}")
        return reply


async def forwarded(listener):
    addr = listener["addr"]
    host, _, port = addr.partition(":")
    check(host == LOOPBACK and port.isdecimal() and 0 < int(port) <= 65535,
          "invalid peer endpoint")
    probe = listener["port"]
    check(type(probe) is int and 0 < probe <= 65535 and probe != int(port),
          "invalid readiness endpoint")
    # The only connection retried is this read-only disposable nonce check.
    try:
        async with asyncio.timeout(WAIT):
            while True:
                try:
                    reader, writer = await asyncio.open_connection(LOOPBACK, probe)
                    break
                except ConnectionRefusedError:
                    await asyncio.sleep(0.1)
            try:
                check(await reader.readexactly(32) == listener["nonce"].encode("ascii"),
                      "unexpected WSL forwarding endpoint")
            finally:
                writer.close()
                await writer.wait_closed()
    except (OSError, asyncio.IncompleteReadError):
        raise Failure("WSL localhost forwarding unavailable") from None
    return addr


async def provision(w, child):
    invite = (await local(w, "peer_init", workspace=uuid4().hex))["invite"]
    key = asyncssh.generate_private_key("ssh-ed25519")
    fixture = await exchange(child, "init", invite=invite, public_key=key.export_public_key().decode())
    peer, profile = fixture["invite"], fixture["profile"]
    anchors = {item[k] for item in (invite, peer) for k in ("sync", "rpc")}
    check(len(anchors) == 4 and peer["workspace"] == invite["workspace"],
          "expected independent pairing identities in one workspace")
    check(profile["host"] == LOOPBACK and 0 < profile["port"] <= 65535, "non-loopback fixture")
    auth = {"kind": "key", "pem": key.export_private_key().decode()}
    selected = await local(w, "add_host", name="selected", **profile, auth=auth)
    control = await local(w, "add_host", name="unselected", **profile,
                          auth={"kind": "password", "secret": uuid4().hex})
    target, other = selected["id"], control["id"]
    check(selected["unlocked"] and control["unlocked"] and target != other,
          "missing unlocked test identities on Windows")
    await pair_with(w, peer, target)
    addr = await forwarded(await exchange(child, "sync", target=target))
    await local(w, "peer_send", addr=addr, host_id=other, version=1, credential=True,
                denied=FORBIDDEN)
    await local(w, "lock", host_id=target, request_id=uuid4().hex)
    await local(w, "peer_send", addr=addr, host_id=target, version=1, credential=True,
                denied={"CREDENTIAL_REQUIRED"})
    unlocked = await local(w, "unlock", host_id=target, auth=auth, request_id=uuid4().hex)
    check(unlocked["unlocked"], "Windows test key still locked")
    sent = await local(w, "peer_send", addr=addr, host_id=target, version=1, credential=True)
    check(sent == dict(host_id=target, version=1, credential=True), "wrong sync receipt")
    addr = await forwarded(await exchange(child, "rpc"))
    print("PASS  Windows and Debian explicitly paired over WSL localhost forwarding")
    print("PASS  One unlocked key and pinned host synced, locked and unselected identities denied")
    return target, other, addr


async def exercise(w, child, target, other, addr):
    async def remote(body):
        return await local(w, "peer_rpc", addr=addr, request=body)

    who = await rpc(remote, "whoami")
    check(who["id"] == AGENT and who["role"] == "operate" and not who["demo"]
          and not who["owner"] and not who["local"], "unexpected remote authority")
    hosts = await rpc(remote, "hosts")
    check([h["id"] for h in hosts] == [target] and hosts[0]["unlocked"],
          "unexpected RPC host scope")
    await rpc(remote, "open", host_id=other, denied=FORBIDDEN)
    await rpc(remote, "peer_info", denied=FORBIDDEN)
    await rpc(remote, "grant", denied=FORBIDDEN)
    print("PASS  Scoped RPC denied other hosts, pairing management and grants")

    opened = await rpc(remote, "open", host_id=target)
    sid, epoch = opened["session_id"], opened["epoch"]
    check(opened["host_id"] == target and sid and type(epoch) is int and epoch > 0,
          "invalid remote SSH session")
    metadata(opened, sid, epoch, AGENT)
    check(not await local(w, "sessions"), "unexpected SSH session on Windows")
    first = await observe(remote, sid, "PROMPT 1")
    metadata(first, sid, epoch, AGENT)
    identity = dialogue(first, 1)
    await exchange(child, "verify", sid=sid, identity=identity)
    await rpc(remote, "input", session_id=sid, epoch=epoch, data="first\r")
    second = await observe(remote, sid, "PROMPT 2")
    metadata(second, sid, epoch, AGENT)
    dialogue(second, 2, identity)
    await rpc(remote, "input", session_id=sid, epoch=epoch, data="second\r")
    final = await observe(remote, sid, "DONE ")
    dialogue(final, 3, identity)
    check(first["seq"] < second["seq"] < final["seq"], "screen sequence did not advance")
    await exchange(child, "verify", sid=sid, identity=identity)
    check(not await local(w, "sessions"), "terminal moved to Windows")
    print("PASS  Debian SSH logins=1 PTYs=1, same connection and marker, first=1 second=1")

    await exchange(child, "revoke")
    await rpc(remote, "whoami", denied=FORBIDDEN)
    await exchange(child, "unpair")
    await local(w, "peer_revoke")
    check(not (await local(w, "peer_info"))["paired"], "Windows still paired")
    print("PASS  Agent revoked, both peers unpaired and imported key locked")


async def windows():
    check(sys.platform == "win32", "run on native Windows")
    async with runtime() as w:
        child = await asyncio.create_subprocess_exec(
            Path(os.environ["SYSTEMROOT"]) / "System32/wsl.exe", "-d", "Debian", "--exec",
            LINUX_PYTHON, "-I", "-B", "tests/integration/cross_os.py", "--debian-child", LINUX_BIN,
            cwd=ROOT, env=w.env, stdin=PIPE, stdout=PIPE, stderr=NULL, limit=LIMIT,
        )
        try:
            target, other, addr = await provision(w, child)
            await exercise(w, child, target, other, addr)
            check(await asyncio.wait_for(child.wait(), WAIT) == 0, "Debian cleanup failed")
        finally:
            # On early failure let the child observe EOF and unwind its own
            # service handles before terminating the WSL launcher as a fallback.
            child.stdin.close()
            try:
                await asyncio.wait_for(child.wait(), WAIT * 2)
            finally:
                await stop(child)
    print("PASS  Both disposable runtimes removed")


if __name__ == "__main__":
    helper = len(sys.argv) == 3 and sys.argv[1] == "--debian-child"
    try:
        asyncio.run(linux() if helper else windows())
    except Failure as exc:
        sys.exit(1 if helper else f"FAIL  {exc}")
    except (Exception, KeyboardInterrupt) as exc:
        # Never surface exceptions with paths, process output or payloads.
        sys.exit(1 if helper else f"FAIL  {type(exc).__name__} during cross-OS test")
