"""Two isolated NSH recovery approvers and a fresh candidate device."""
import argparse
import asyncio
from contextlib import AsyncExitStack
from pathlib import Path
import sys
import tempfile

sys.path.insert(0, str(Path(__file__).resolve().parent))
from native_ssh import ROOT, native, e2e
import peers
import circle

PANEL = r'''
await app.waitFor("id:workspace-ready", {timeout: 10000});
console.log("STEP workspace");
await app.waitFor("id:devices", {timeout: 10000});
await app.press("id:devices");
console.log("STEP devices");
await app.waitFor("id:circle-recovery", {timeout: 10000});
await app.waitFor("id:workspace-ready", {timeout: 10000});
await app.press("id:circle-recovery");
console.log("STEP recovery");
'''


async def exercise(first, second, candidate):
    for node, name in ((first, "First"), (second, "Second"), (candidate, "Candidate")):
        node.env["NYORU_CIRCLE_LOOPBACK"] = "1"
        node.env["COMPUTERNAME"] = name
        await peers.start(node)
    await circle.pair(first, second, first, 2)
    await circle.pair(first, candidate, first, 3)
    target = (await circle.call(candidate, "circle_info"))["id"]
    await native(first, PANEL + r'''
await app.waitFor("text:尚未配置联合恢复");
await app.press("First（本机）");
await app.press("Second");
await app.press("保存联合恢复配置");
await app.press("确认保存名单");
await app.waitFor("text:2 台可信设备，需 2 台确认");
await app.press("id:approve-TARGET");
await app.press("确认授权此设备");
await app.waitFor("text:Candidate · 已确认 1 / 2");
'''.replace("TARGET", target))
    await circle.until(second, "circle_info", lambda s: len(s["approvals"].get(target, [])) == 1, "vote")
    await circle.call(second, "circle_restore_admin", id=target, denied={"RECOVERY_QUORUM"})
    await native(second, PANEL + r'''
await app.waitFor("text:Candidate · 已确认 1 / 2");
await app.press("id:approve-TARGET");
await app.press("确认授权此设备");
await app.waitFor("text:Candidate · 已确认 2 / 2");
await app.press("恢复管理权限");
await app.press("确认恢复管理权");
await app.waitUntil(() => !app.texts().join("").includes("确认恢复管理权"));
'''.replace("TARGET", target))
    await circle.until(candidate, "circle_info", lambda s: s["admin"], "restored administrator")
    print("PASS  Two independent NSH approvals restored the selected device")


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
