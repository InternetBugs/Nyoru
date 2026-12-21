"""Two isolated NSH recovery approvers and a fresh candidate device."""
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
import recovery

PANEL = r'''
await app.waitFor("id:workspace-ready", {timeout: 10000});
await app.press("授权");
await app.waitFor("text:联合恢复");
await app.press("联合恢复");
await app.waitFor("text:配置设备");
console.log("STEP workspace");
'''


async def exercise(first, second, candidate):
    fixture = await second.fixture()
    for node in (first, second, candidate):
        await peers.start(node)
    host = await recovery.provision(second, fixture)
    await recovery.pair(first, second, host, False)
    addr = await recovery.rpc_listener(second, host)
    device = (await recovery.local(candidate, "recovery_list"))["device"]
    await native(first, PANEL + r'''
await app.press("配置设备");
await app.press("填入已配对设备 ID");
await app.press("加入名单");
await app.press("保存联合恢复配置");
await app.press("已核对名单，确认保存");
await app.waitFor("text:复制工作区 ID");
''')
    state = await recovery.local(first, "recovery_list")
    e2e.check(state["ready"] and state["required"] == 2, "invalid recovery setup")
    await recovery.local(second, "recovery_set", workspace=state["workspace"], devices=state["devices"], required=2)
    await native(first, PANEL + r'''
await app.press("确认与签发");
await app.type("待接入的新设备 ID", "DEVICE");
await app.press("发起接入申请");
await app.press("确认发起申请");
await app.waitFor("text:本机确认");
await app.press("本机确认");
await app.press("已核对，确认接入");
await app.waitFor("text:已确认 1 / 2");
await app.type("对端终端直连地址和端口", "ADDRESS");
await app.press("请对端确认");
await app.waitUntil(() => app.texts().join("").includes("已发送，请在对端"));
'''.replace("DEVICE", device).replace("ADDRESS", addr))
    intake = (await recovery.local(first, "recovery_list"))["intakes"][0]["id"]
    await recovery.local(first, "recovery_grant", intake=intake, denied=recovery.QUORUM)
    print("PASS  NSH recovery request reached the designated device and one confirmation was insufficient")
    await native(second, PANEL + r'''
await app.press("确认与签发");
await app.press("核对对端申请");
await app.press("已核对，确认接入");
await app.waitUntil(() => !app.texts().join("").includes("已核对，确认接入"));
''')
    await native(first, PANEL + r'''
await app.press("确认与签发");
await app.type("对端终端直连地址和端口", "ADDRESS");
await app.press("收取确认");
await app.waitFor("text:已确认 2 / 2");
'''.replace("ADDRESS", addr))
    # Pass the grant in memory without touching the system clipboard or logs.
    result = await recovery.local(first, "recovery_grant", intake=intake)
    payload = json.dumps(result["grant"], separators=(",", ":"))
    await native(candidate, PANEL + r'''
await app.press("新设备接入");
await app.type("接入凭证 JSON", GRANT);
await app.press("接入工作区");
await app.press("已核对签发设备，确认接入");
await app.waitUntil(() => app.texts().join("").includes("已接入工作区"));
'''.replace("GRANT", json.dumps(payload)))
    managed = (await recovery.local(candidate, "recovery_list"))["managed"]
    e2e.check(len(managed) == 1 and managed[0]["workspace"] == state["workspace"], "candidate did not join")
    print("PASS  Second NSH approval, paired confirmation and native claim on the intended fresh device")


async def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--bin-dir", type=Path, default=ROOT / "target/nsh-build/release")
    directory = parser.parse_args().bin_dir.resolve()
    binaries = {name: directory / (name + ".exe") for name in ("nyoru", "nyoru-worker", "nyorud")}
    with tempfile.TemporaryDirectory(prefix="nyoru-nsh-recovery-") as temp:
        async with AsyncExitStack() as stack:
            nodes = []
            for name in ("first", "second", "candidate"):
                base = Path(temp).resolve() / name
                base.mkdir()
                nodes.append(e2e.Runtime(base, binaries, stack))
            await exercise(*nodes)


if __name__ == "__main__":
    asyncio.run(main())
