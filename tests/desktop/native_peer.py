"""Windows NSH -> isolated Worker -> second Worker -> loopback SSH fixture."""
import argparse
import asyncio
from contextlib import AsyncExitStack
import json
from pathlib import Path
import sys
import tempfile

sys.path.insert(0, str(Path(__file__).resolve().parent))
from native_ssh import ROOT, native, e2e
import peers
import circle


async def exercise(desk, executor):
    for node, name in ((desk, "Desk"), (executor, "Server")):
        node.env["NYORU_CIRCLE_LOOPBACK"] = "1"
        node.env["COMPUTERNAME"] = name
    fixture = await executor.fixture()
    await peers.start(executor)
    await peers.start(desk)
    pin = (await peers.local(executor, "probe", host="127.0.0.1", port=fixture["port"]))["fingerprint"]
    e2e.check(pin == fixture["host_fingerprint"], "wrong fixture fingerprint")
    host = await peers.local(executor, "add_host", name="loopback", host="127.0.0.1", port=fixture["port"],
                             fingerprint=pin, username=fixture["username"], auth={"kind": "key", "pem": fixture["client_private_key"]})
    target = host["id"]
    invitation = (await circle.call(executor, "circle_invite"))["link"]

    async def approve():
        request = (await circle.until(executor, "circle_info", lambda s: s["pending"], "confirmation"))["pending"]
        other = (await circle.until(desk, "circle_info", lambda s: s["pending"], "request"))["pending"]
        e2e.check(request["code"] == other["code"], "different safety codes")
        await circle.call(executor, "circle_confirm", code=request["code"], attempt=request["attempt"])

    async with asyncio.TaskGroup() as tasks:
        tasks.create_task(approve())
        await native(desk, r'''
await app.waitFor("id:workspace-ready", {timeout: 10000});
console.log("STEP workspace");
await app.press("id:devices");
await app.waitFor("text:添加设备");
await app.press("添加设备");
await app.type("id:invitation", INVITATION);
await app.press("查看邀请");
await app.waitFor("text:Server");
console.log("STEP invited");
await app.press("连接并核对安全码");
await app.waitFor("text:安全码一致，确认加入");
await app.press("安全码一致，确认加入");
await app.waitFor("text:查看终端", {timeout: 12000});
console.log("STEP paired");
await app.press("查看终端");
await app.waitFor("text:远端 · Server", {timeout: 10000});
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
'''.replace("INVITATION", json.dumps(invitation)).replace("TARGET", target))
    e2e.check(not await peers.local(desk, "sessions"), "SSH ran on the wrong device")
    sessions = await peers.local(executor, "sessions")
    device = (await circle.call(desk, "circle_info"))["id"]
    e2e.check(len(sessions) == 1 and sessions[0]["controller"].startswith("circle@" + device + "."), "wrong input owner")
    e2e.dialogue(await e2e.observe(executor.owner, sessions[0]["session_id"], "PROMPT 2"), 2)
    print("PASS  NSH link preview, verification, SSH through a circle member and return to local")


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
