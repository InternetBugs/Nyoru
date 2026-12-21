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
    known_hosts = run.base / ".ssh" / "known_hosts"
    known_hosts.parent.mkdir(exist_ok=True)
    endpoint = f"[127.0.0.1]:{fixture['port']}"
    known_hosts.write_text(f"{endpoint} {fixture['client_public_key']}\n", encoding="utf-8")
    await native(run, r'''
await app.waitFor("id:workspace-ready", {timeout: 10000});
await app.type("id:quick-ssh", TARGET);
await app.press("连接");
await app.waitFor("text:警告 · 主机指纹已变化", {timeout: 10000});
if (app.count("text:登录密码")) throw Error("credentials offered on mismatch");
'''.replace("TARGET", json.dumps(target)))
    e2e.check(not await peers.local(run, "hosts"), "saved a conflicting host")
    e2e.check(not await peers.local(run, "sessions"), "opened despite conflicting key")
    print("PASS  Conflicting known_hosts key stopped login before asking for credentials")
    known_hosts.write_text(f"{endpoint} {fixture['host_public_key']}\n", encoding="utf-8")
    await native(run, r'''
await app.waitFor("id:workspace-ready", {timeout: 10000});
console.log("STEP workspace");
await app.type("id:quick-ssh", TARGET);
await app.press("连接");
await app.waitFor("text:登录密码", {timeout: 10000});
if (app.texts().join("").includes("指纹")) throw Error("unexpected fingerprint prompt");
console.log("STEP pin");
await app.type("登录密码", AUTH);
await app.press("保存主机");
await app.waitUntil(() => app.texts().join("").includes("PROMPT 1"), {timeout: 12000});
console.log("STEP observe");
await app.press("命令栏");
await app.type("输入命令，按 Enter 发送", "first");
await app.press("发送");
await app.waitUntil(() => app.texts().join("").includes("PROMPT 2"));
console.log("STEP answer");
'''.replace("TARGET", json.dumps(target))
              .replace("AUTH", json.dumps(fixture["password"])))
    hosts = await peers.local(run, "hosts")
    sessions = await peers.local(run, "sessions")
    e2e.check(len(hosts) == 1 and hosts[0]["fingerprint"] == fixture["host_fingerprint"], "host pin lost")
    e2e.check(len(sessions) == 1 and sessions[0]["kind"] == "ssh", "expected exactly one SSH session")
    sid = sessions[0]["session_id"]
    marker = e2e.dialogue(await e2e.observe(run.owner, sid, "PROMPT 2"), 2)
    print("PASS  Matching known_hosts key pinned automatically on first SSH login")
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

    # A matching system entry must never replace a conflicting Nyoru pin.
    pinned = await peers.local(
        run, "add_host", name="Changed key", host=fixture["host"], port=fixture["port"],
        username=fixture["username"], fingerprint=fixture["client_fingerprint"],
        auth={"kind": "key", "pem": fixture["client_private_key"]},
    )
    await native(run, r'''
await app.waitFor("id:workspace-ready", {timeout: 10000});
if (!app.count("id:host-library")) await app.press("id:nav-all");
await app.press("id:host-HOST");
await app.waitFor("text:警告 · 主机指纹已变化", {timeout: 10000});
if (app.count("text:重新连接")) throw Error("retry offered on mismatch");
'''.replace("HOST", pinned["id"]))
    hosts = await peers.local(run, "hosts")
    saved = next(h for h in hosts if h["id"] == pinned["id"])
    e2e.check(saved["fingerprint"] == fixture["client_fingerprint"], "changed pin overwritten")
    e2e.check(all(s["host_id"] != pinned["id"] for s in await peers.local(run, "sessions")), "unexpected login")
    print("PASS  Conflicting Nyoru pin stopped SSH login and kept the saved key")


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
