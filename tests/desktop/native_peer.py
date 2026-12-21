"""Windows NSH -> isolated Worker -> second Worker -> loopback SSH fixture."""
import argparse
import asyncio
from contextlib import AsyncExitStack
import json
from pathlib import Path
import sys
import tempfile
from uuid import uuid4

sys.path.insert(0, str(Path(__file__).resolve().parent))
from native_ssh import ROOT, native, e2e
import peers


async def exercise(desk, executor):
    fixture = await executor.fixture()
    await peers.start(executor)
    await peers.start(desk)
    pin = (await peers.local(executor, "probe", host="127.0.0.1", port=fixture["port"]))["fingerprint"]
    e2e.check(pin == fixture["host_fingerprint"], "wrong fixture fingerprint")
    host = await peers.local(executor, "add_host", name="loopback", host="127.0.0.1", port=fixture["port"],
                             fingerprint=pin, username=fixture["username"], auth={"kind": "key", "pem": fixture["client_private_key"]})
    target = host["id"]
    peer = await peers.local(executor, "peer_init", workspace=uuid4().hex)
    invitation = json.dumps({"invite": peer["invite"], "host_id": target}, separators=(",", ":"))
    await native(desk, r'''
await app.waitFor("id:workspace-ready", {timeout: 10000});
console.log("STEP workspace");
await app.press("id:devices");
await app.waitFor("id:invitation");
await app.type("id:invitation", INVITATION);
await app.press("生成本机邀请");
await app.waitFor("text:我已核对双方设备 ID");
console.log("STEP invited");
await app.press("我已核对双方设备 ID");
await app.press("确认配对");
await app.waitFor("text:连接终端");
console.log("STEP paired");
'''.replace("INVITATION", json.dumps(invitation)))
    local = await peers.local(desk, "peer_info")
    e2e.check(local["peer_device"] == peer["invite"]["device"] and not local["credential"], "pairing exceeded scope")
    await peers.local(executor, "peer_pair", invite=local["invite"], host_id=target, credential=False)
    issued = await peers.local(executor, "grant", id="peer-agent", label="peer-agent", mode="operate", host_ids=[target])
    listener = await peers.local(executor, "peer_listen", kind="rpc", bind=peers.BIND, agent_token=issued["token"])
    print("PASS  Native invitation and device identity, no credential sharing")
    await native(desk, r'''
await app.waitFor("id:workspace-ready", {timeout: 10000});
console.log("STEP workspace");
await app.press("id:devices");
await app.waitFor("text:连接终端");
await app.press("连接终端");
await app.type("对端地址和端口", "ADDRESS");
await app.press("开始连接终端");
await app.waitFor("text:远端 · peer-agent", {timeout: 10000});
console.log("STEP peer");
await app.press("id:host-TARGET");
await app.waitUntil(() => app.texts().join("").includes("PROMPT 1"), {timeout: 12000});
console.log("STEP observe");
await app.press("命令栏");
await app.type("输入命令，按 Enter 发送", "first");
await app.press("发送");
await app.waitUntil(() => app.texts().join("").includes("PROMPT 2"));
console.log("STEP answer");
await app.press("返回本机");
await app.waitFor("id:quick-ssh");
console.log("STEP local");
'''.replace("ADDRESS", listener["addr"]).replace("TARGET", target))
    e2e.check(not await peers.local(desk, "sessions") and not await peers.local(desk, "hosts"), "local workspace changed")
    sessions = await peers.local(executor, "sessions")
    e2e.check(len(sessions) == 1 and sessions[0]["controller"] == "peer-agent", "unexpected SSH controller")
    e2e.dialogue(await e2e.observe(executor.owner, sessions[0]["session_id"], "PROMPT 2"), 2)
    await peers.local(executor, "revoke", id="peer-agent")
    await peers.local(executor, "peer_revoke")
    await peers.local(desk, "peer_revoke")
    print("PASS  Restricted peer SSH input once, return to unchanged local workspace")


async def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--bin-dir", type=Path, default=ROOT / "target/nsh-build/release")
    directory = parser.parse_args().bin_dir.resolve()
    binaries = {name: directory / (name + ".exe") for name in ("nyoru", "nyoru-worker", "nyorud")}
    with tempfile.TemporaryDirectory(prefix="nyoru-nsh-peer-") as temp:
        async with AsyncExitStack() as stack:
            base = Path(temp).resolve()
            (base / "desk").mkdir()
            (base / "executor").mkdir()
            await exercise(e2e.Runtime(base / "desk", binaries, stack), e2e.Runtime(base / "executor", binaries, stack))


if __name__ == "__main__":
    asyncio.run(main())
