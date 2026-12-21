"""Exercise port forwarding and a scoped backup with two disposable NSH homes."""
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


async def echo(reader, writer):
    try:
        data = await reader.read(64)
        writer.write(data)
        await writer.drain()
    finally:
        writer.close()


async def loopback(port):
    async with asyncio.timeout(8):
        reader, writer = await asyncio.open_connection("127.0.0.1", port)
        try:
            data = uuid4().bytes
            writer.write(data)
            await writer.drain()
            e2e.check(await reader.readexactly(len(data)) == data, "unexpected forwarding response")
        finally:
            writer.close()
            await writer.wait_closed()


async def exercise(source, dest):
    fixture = await source.fixture()
    await peers.start(source)
    await peers.start(dest)
    address = dict(host="127.0.0.1", port=fixture["port"])
    pin = (await peers.local(source, "probe", **address))["fingerprint"]
    e2e.check(pin == fixture["host_fingerprint"], "wrong fixture fingerprint")
    async def add(name):
        return await peers.local(source, "add_host", name=name, **address, fingerprint=pin,
                                 username=fixture["username"], auth={"kind": "key", "pem": fixture["client_private_key"]})
    selected = await add("chosen-host")
    await add("omitted-host")
    directory = source.base / "backups"
    directory.mkdir()
    phrase = uuid4().hex
    async with await asyncio.start_server(echo, "127.0.0.1", 0) as listener:
        port = listener.sockets[0].getsockname()[1]
        await native(source, r'''
await app.waitFor("id:workspace-ready", {timeout: 10000});
console.log("STEP workspace");
await app.press("id:manage-HOSTID");
await app.press("端口转发");
await app.waitFor("text:添加本地转发");
await app.type("目标端口", "PORT");
await app.press("添加本地转发");
await app.waitFor("text:转发中", {timeout: 10000});
console.log("STEP forward");
await app.press("反向转发");
await app.type("本机端口", "PORT");
await app.press("添加反向转发");
await app.waitUntil(() => app.count("text:转发中") === 2, {timeout: 10000});
console.log("STEP reverse");
await app.press("关闭");
await app.press("授权");
await app.waitFor("text:加密备份与恢复");
await app.press("加密备份与恢复");
await app.waitFor("text:定时备份已关闭");
await app.press("手动导出");
await app.type("备份目录绝对路径", DIRECTORY);
await app.press("chosen-host");
await app.type("备份口令，至少 8 个字符", "PHRASE");
await app.type("再次输入" + "备份口令", "PHRASE");
await app.press("加密导出");
await app.press("确认加密导出");
await app.waitUntil(() => app.texts().join("").includes("已加密导出 1 台"), {timeout: 12000});
console.log("STEP backup");
'''.replace("HOSTID", selected["id"]).replace("PORT", str(port)).replace("DIRECTORY", json.dumps(str(directory))).replace("PHRASE", phrase))
        forward = await peers.local(source, "forward_list", host_id=selected["id"])
        reverse = await peers.local(source, "reverse_list", host_id=selected["id"])
        await loopback(forward["forwards"][0]["listen_port"])
        await loopback(reverse["items"][0]["remote_port"])
        print("PASS  Both SSH forwarding directions routed bytes after the native window exited")
    files = [file for file in directory.iterdir() if file.is_file()]
    e2e.check(len(files) == 1, "backup file not found")
    await native(dest, r'''
await app.waitFor("id:workspace-ready", {timeout: 10000});
await app.press("授权");
await app.waitFor("text:加密备份与恢复");
await app.press("加密备份与恢复");
await app.waitFor("text:定时备份已关闭");
await app.press("从文件恢复");
await app.type("备份文件绝对路径", BACKUP);
await app.type("备份口令，至少 8 个字符", "PHRASE");
await app.press("恢复主机");
await app.press("确认恢复主机");
await app.waitUntil(() => app.texts().join("").includes("已恢复 1 台"), {timeout: 12000});
console.log("STEP restore");
await app.press("关闭");
await app.press("id:host-HOSTID");
await app.waitUntil(() => app.texts().join("").includes("PROMPT 1"), {timeout: 10000});
console.log("STEP observe");
'''.replace("BACKUP", json.dumps(str(files[0]))).replace("PHRASE", phrase).replace("HOSTID", selected["id"]))
    hosts = await peers.local(dest, "hosts")
    e2e.check(len(hosts) == 1 and hosts[0]["id"] == selected["id"] and hosts[0]["unlocked"], "unexpected backup scope")
    print("PASS  Selected profile and credential restored into a fresh workspace and opened a real SSH PTY")


async def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--bin-dir", type=Path, default=ROOT / "target/nsh-build/release")
    directory = parser.parse_args().bin_dir.resolve()
    binaries = {name: directory / (name + ".exe") for name in ("nyoru", "nyoru-worker", "nyorud")}
    with tempfile.TemporaryDirectory(prefix="nyoru-nsh-admin-") as temp:
        async with AsyncExitStack() as stack:
            base = Path(temp).resolve()
            (base / "source").mkdir()
            (base / "dest").mkdir()
            await exercise(e2e.Runtime(base / "source", binaries, stack), e2e.Runtime(base / "dest", binaries, stack))


if __name__ == "__main__":
    asyncio.run(main())
