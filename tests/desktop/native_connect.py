"""First-use NSH connection from a blank profile with a real loopback SSH server."""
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


async def exercise(run):
    fixture = await run.fixture()
    await peers.start(run)
    target = f"{fixture['username']}@127.0.0.1:{fixture['port']}"
    await native(run, r'''
await app.waitFor("id:workspace-ready", {timeout: 10000});
console.log("STEP workspace");
await app.type("id:quick-ssh", TARGET);
await app.press("连接");
await app.waitFor("text:我已核对指纹", {timeout: 10000});
if (!app.texts().join("").includes(PIN)) throw Error("fixture fingerprint mismatch");
console.log("STEP pin");
await app.press("我已核对指纹");
await app.type("登录密码", AUTH);
await app.press("保存主机");
await app.waitUntil(() => app.texts().join("").includes("PROMPT 1"), {timeout: 12000});
console.log("STEP observe");
await app.press("命令栏");
await app.type("输入命令，按 Enter 发送", "first");
await app.press("发送");
await app.waitUntil(() => app.texts().join("").includes("PROMPT 2"));
console.log("STEP answer");
'''.replace("TARGET", json.dumps(target)).replace("PIN", json.dumps(fixture["host_fingerprint"]))
              .replace("AUTH", json.dumps(fixture["password"])))
    hosts = await peers.local(run, "hosts")
    sessions = await peers.local(run, "sessions")
    e2e.check(len(hosts) == 1 and hosts[0]["fingerprint"] == fixture["host_fingerprint"], "host pin lost")
    e2e.check(len(sessions) == 1 and sessions[0]["kind"] == "ssh", "expected exactly one SSH session")
    sid = sessions[0]["session_id"]
    marker = e2e.dialogue(await e2e.observe(run.owner, sid, "PROMPT 2"), 2)
    print("PASS  Empty workspace to authenticated SSH using endpoint entry and independent fingerprint check")
    await native(run, r'''
await app.waitFor("id:workspace-ready", {timeout: 10000});
const restored = app.count("id:tab-SESSION");
if (restored + app.count("id:session-SESSION") !== 1) throw Error("expected one session entry");
await app.press(restored ? "id:tab-SESSION" : "id:session-SESSION");
await app.waitUntil(() => app.texts().join("").includes("PROMPT 2"));
await app.press("接管终端");
await app.waitFor("text:命令栏");
await app.press("命令栏");
await app.type("输入命令，按 Enter 发送", "second");
await app.press("发送");
await app.waitUntil(() => app.texts().join("").includes("DONE "));
'''.replace("SESSION", sid))
    e2e.dialogue(await e2e.observe(run.owner, sid, "DONE "), 3, marker)
    print("PASS  Relaunched NSH resumed the original SSH process and both answers arrived once")


async def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--bin-dir", type=Path, default=ROOT / "target/nsh-build/release")
    directory = parser.parse_args().bin_dir.resolve()
    binaries = {name: directory / (name + ".exe") for name in ("nyoru", "nyoru-worker", "nyorud")}
    with tempfile.TemporaryDirectory(prefix="nyoru-nsh-connect-") as temp:
        async with AsyncExitStack() as stack:
            await exercise(e2e.Runtime(Path(temp).resolve(), binaries, stack))


if __name__ == "__main__":
    asyncio.run(main())
