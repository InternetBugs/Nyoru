"""首个日用版本验收（docs/roadmap.md 二、）：五条真实操作序列各自独立 PASS。

覆盖：不依赖 AI 的导入→改→查、Agent 面检查任务、断链路反馈、
同一文件并发编辑冲突、权限过期。使用 fixture venv 运行：
python -I tests/integration/daily.py
"""

import argparse
import asyncio
import base64
import os
import sys
import tempfile
from contextlib import AsyncExitStack
from copy import copy
from pathlib import Path
from uuid import uuid4

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parent))
import e2e

sys.path.pop(0)

check = e2e.check
b64 = lambda raw: base64.b64encode(raw).decode()
# e2e.WRITES 覆盖 CLI 命名面；补上本验收用到的 op 面写操作。
WRITES = e2e.WRITES | {"import_commit", "unlock", "file_write"}


async def rpc(send, op, *, denied=None, **args):
    """同 e2e.rpc，但把拒绝回复原样返回以便核对文案，denied 限定唯一错误码。"""
    if op in WRITES and "request_id" not in args:
        args["request_id"] = str(uuid4())
    async with asyncio.timeout(e2e.WAIT):
        reply = await send({"op": op, **args})
    if reply.get("ok") is False:
        check(reply.get("code"), f"{op} 拒绝回复缺少错误码")
        check(reply.get("message"), f"{op} 拒绝回复缺少说明文案")
        if denied:
            check(reply["code"] == denied, f"{op} 期待 {denied}，得到 {reply['code']}")
        return reply
    check(reply.get("ok") is True and "data" in reply, f"{op} 未成功")
    return reply["data"]


def auth(fixture, kind):
    return ({"kind": "key", "pem": fixture["client_private_key"]} if kind == "key"
            else {"kind": "password", "secret": fixture["password"]})


async def scenario_no_ai(run, fixture, credentials):
    """一、不依赖 AI：OpenSSH config 导入 → 指纹核实解锁 → file_write → file_read 复查。"""
    owner = run.owner
    config = (f"Host daily-import\n"
              f"  HostName {e2e.LOOPBACK}\n"
              f"  Port {fixture['port']}\n"
              f"  User {fixture['username']}\n")
    scanned = await rpc(owner, "import_scan", source="openssh", content=config)
    expected = [{"hostname": e2e.LOOPBACK, "port": fixture["port"],
                 "user": fixture["username"], "label": "daily-import", "exists": False}]
    check(scanned == {"entries": expected}, "OpenSSH 扫描结果与配置不一致")
    added = await rpc(owner, "import_commit", entries=expected)
    check(len(added["added"]) == 1, "import_commit 未登记新主机")
    host_id = added["added"][0]
    hosts = {h["id"]: h for h in await rpc(owner, "hosts")}
    check(hosts[host_id]["fingerprint"] == "", "导入主机不应携带指纹")

    # 解锁凭据后，尚未配置指纹时的写操作必须明确提示「未配置」，而不是指纹不一致。
    await rpc(owner, "unlock", host_id=host_id, auth=credentials)
    unset = await rpc(owner, "file_write", host_id=host_id, path="daily-acceptance.txt",
                      data=b64("no\n".encode()), denied="FINGERPRINT_UNSET")
    check("尚未配置指纹" in unset["message"], "未配置指纹的文案没有说明原因")

    probe = await rpc(owner, "probe", host=e2e.LOOPBACK, port=fixture["port"])
    check(probe["fingerprint"] == fixture["host_fingerprint"], "probe 指纹与 fixture 不符")
    unlocked = await rpc(owner, "unlock", host_id=host_id,
                         fingerprint=probe["fingerprint"], auth=credentials)
    check(unlocked["unlocked"] is True and unlocked["fingerprint"] == probe["fingerprint"],
          "解锁未登记核实过的指纹")
    hosts = {h["id"]: h for h in await rpc(owner, "hosts")}
    check(hosts[host_id]["fingerprint"] == probe["fingerprint"], "指纹未持久化到主机记录")

    payload = "首个日用版本验收\n".encode()
    written = await rpc(owner, "file_write", host_id=host_id, path="daily-acceptance.txt",
                        data=b64(payload))
    check(written["size"] == len(payload), "file_write 报告的长度不对")
    back = await rpc(owner, "file_read", host_id=host_id, path="daily-acceptance.txt")
    check(base64.b64decode(back["data"]) == payload, "复查看板内容与写入不一致")
    root = Path(fixture["sftp_root"])
    check((root / "daily-acceptance.txt").read_bytes() == payload, "写入未落到远端目录")
    print("PASS 1  不依赖 AI：config 导入 → 指纹核实解锁 → file_write 修改 → file_read 复查一致")
    return host_id


async def scenario_agent_face(run, fixture, credentials, imported_id):
    """二、Agent 面经 MCP：任务可查、画面可读、范围内写入成功、范围外明确拒绝。"""
    owner = run.owner
    host = await rpc(owner, "add_host", name="nyoru-fixture", host=e2e.LOOPBACK,
                     port=fixture["port"], username=fixture["username"],
                     fingerprint=fixture["host_fingerprint"], auth=credentials)
    host_id = host["id"]
    grants = {}
    for agent in ("muse", "codex"):
        grant = await rpc(owner, "grant", id=agent, label=agent, mode="operate",
                         host_ids=[host_id], ttl_seconds=3600)
        grants[agent] = grant["token"]
    run.muse_token = grants["muse"]
    adapter = e2e.Mcp(await run.service("nyoru", "mcp", token=grants["codex"],
                                        stdin=e2e.PIPE, stdout=e2e.PIPE))
    await adapter.initialize()
    codex = adapter.call

    who = await rpc(codex, "whoami")
    check(who.get("instance_id", who.get("id")) == "codex", "MCP 实例身份不对")
    visible = await rpc(codex, "hosts")
    check([h["id"] for h in visible] == [host_id], "Agent 只应看到授权范围内的主机")

    opened = await rpc(owner, "open", host_id=host_id)
    sid, epoch = opened["session_id"], opened["epoch"]
    e2e.metadata(opened, sid, epoch, "owner")
    await e2e.observe(owner, sid, "PROMPT 1")

    offered = await rpc(owner, "handoff", session_id=sid, epoch=epoch, to="codex",
                        note="Daily acceptance: check the prompt before answering.")
    epoch = offered["epoch"]
    e2e.metadata(offered, sid, epoch, None)
    inbox = await rpc(codex, "tasks")
    check(any(task["session_id"] == sid for task in inbox), "交接任务未出现在 Agent 收件箱")

    claim = await rpc(codex, "claim", session_id=sid, epoch=epoch)
    e2e.metadata(claim, sid, epoch, None)
    snapshot = await e2e.observe(codex, sid, "PROMPT 1")
    identity = e2e.dialogue(snapshot, 1)  # 画面与任务上下文可查
    accepted = await rpc(codex, "accept", session_id=sid, epoch=epoch, seq=snapshot["seq"])
    epoch = accepted["epoch"]
    e2e.metadata(accepted, sid, epoch, "codex")
    await rpc(codex, "input", session_id=sid, epoch=epoch, data="first\r")
    reply = await e2e.observe(codex, sid, "PROMPT 2")
    e2e.dialogue(reply, 2, identity)

    note = "agent-face write in scope\n".encode()
    await rpc(codex, "file_write", host_id=host_id, path="agent-note.txt", data=b64(note))
    back = await rpc(owner, "file_read", host_id=host_id, path="agent-note.txt")
    check(base64.b64decode(back["data"]) == note, "Agent 范围内写入未生效")
    await rpc(codex, "file_write", host_id=imported_id, path="nope.txt",
              data=b64(b"x"), denied="FORBIDDEN")
    print("PASS 2  Agent 面经 MCP：任务可查、claim 后画面一致、范围内写入成功、范围外 FORBIDDEN")
    return host_id


async def scenario_disconnect(run, host_id):
    """三、中途断网：停掉 daemon（客户端与后台之间的链路），操作必须明确失败且可恢复。"""
    owner, muse = run.owner, run.muse
    payload = b"offline round-trip\n"
    await rpc(owner, "file_write", host_id=host_id, path="offline.txt", data=b64(payload))

    await e2e.stop(run.daemon)
    offline = await owner({"op": "file_read", "host_id": host_id, "path": "offline.txt"})
    check(offline.get("ok") is False and offline.get("code") == "RESULT_UNKNOWN",
          "断链路时 CLI 读取必须明确失败")
    check("daemon" in offline.get("message", "").lower(), "CLI 断链路文案未指向后台链路")
    refused = None
    try:
        await muse({"op": "file_read", "host_id": host_id, "path": "offline.txt"})
    except OSError as exc:
        refused = exc
    check(refused is not None, "断链路时 HTTP 面不得把失败当作成功")

    await run.start_daemon()
    back = await rpc(owner, "file_read", host_id=host_id, path="offline.txt")
    check(base64.b64decode(back["data"]) == payload, "重连后读取未恢复")
    print("PASS 3  中途断网：CLI RESULT_UNKNOWN / HTTP 连接失败均为明确反馈，重连后读恢复")


async def scenario_conflict(run, host_id):
    """四、同一文件并发编辑：旧版本号必须得到明确冲突反馈，新版本重写成功。"""
    owner, muse = run.owner, run.muse
    a1 = b"owner draft line\n"
    await rpc(owner, "file_write", host_id=host_id, path="conflict.txt", data=b64(a1))
    v1 = (await rpc(muse, "file_read", host_id=host_id, path="conflict.txt"))["version"]
    check(isinstance(v1, str) and v1, "file_read 未返回版本号")

    a2 = b"owner replaced the whole file with more content\n"
    await rpc(owner, "file_write", host_id=host_id, path="conflict.txt", data=b64(a2),
              overwrite=True)
    stale = await rpc(muse, "file_write", host_id=host_id, path="conflict.txt",
                      data=b64(b"stale writer\n"), overwrite=True,
                      expected_version=v1, denied="SFTP_CONFLICT")
    check("并发修改" in stale["message"], "冲突文案没有说明文件已被并发修改")
    root = None  # 本场景没有 fixture 句柄，通过读回校验未被覆盖
    fresh = await rpc(muse, "file_read", host_id=host_id, path="conflict.txt")
    v2 = fresh["version"]
    check(v2 != v1 and base64.b64decode(fresh["data"]) == a2,
          "冲突后未能拿到当前版本与内容（不得静默覆盖）")

    b1 = b"fresh version accepted\n"
    await rpc(muse, "file_write", host_id=host_id, path="conflict.txt", data=b64(b1),
              overwrite=True, expected_version=v2)
    final = await rpc(owner, "file_read", host_id=host_id, path="conflict.txt")
    check(base64.b64decode(final["data"]) == b1, "携带新版本号的重写未生效")
    print("PASS 4  并发编辑：旧版本号得到 SFTP_CONFLICT 与当前版本，新版本重写成功")


async def scenario_expiry(run, host_id):
    """五、权限过期：短授权过期后读写明确 FORBIDDEN，重新授权后恢复。"""
    owner = run.owner

    async def agent(run, name, ttl):
        grant = await rpc(owner, "grant", id=name, label=name, mode="operate",
                          host_ids=[host_id], ttl_seconds=ttl)
        client = copy(run)

        async def send(body):
            client.port = run.port
            client.muse_token = grant["token"]
            return await client.muse(body)
        return send

    scribe = await agent(run, "scribe", 1)
    hello = b"Hello from the fixture\n"
    back = await rpc(scribe, "file_read", host_id=host_id, path="hello.txt")
    check(base64.b64decode(back["data"]) == hello, "授权有效期内读取应成功")

    await asyncio.sleep(2)
    denied_read = await rpc(scribe, "file_read", host_id=host_id, path="hello.txt",
                            denied="FORBIDDEN")
    check("失效" in denied_read["message"], "过期拒绝文案未说明授权已失效")
    await rpc(scribe, "file_write", host_id=host_id, path="scribe.txt",
              data=b64(b"x"), denied="FORBIDDEN")
    await rpc(owner, "grant", id="scribe", label="scribe", mode="operate",
              host_ids=[host_id], ttl_seconds=3600, denied="DUPLICATE_ID")

    renewed = await agent(run, "scribe-fresh", 3600)
    back = await rpc(renewed, "file_read", host_id=host_id, path="hello.txt")
    check(base64.b64decode(back["data"]) == hello, "重新授权后读取未恢复")
    print("PASS 5  权限过期：过期后读写 FORBIDDEN、重复授权 DUPLICATE_ID、新授权恢复")


async def run_test(options):
    suffix = ".exe" if os.name == "nt" else ""
    binaries = {}
    for name in ("nyoru", "nyoru-worker", "nyorud"):
        path = options.bin_dir.resolve() / (name + suffix)
        check(path.is_file() and os.access(path, os.X_OK), f"缺少可执行文件 {name}")
        binaries[name] = path
    with tempfile.TemporaryDirectory(prefix="nyoru-daily-") as temp:
        async with AsyncExitStack() as stack:
            run = e2e.Runtime(Path(temp).resolve(), binaries, stack)
            fixture = await run.fixture()
            credentials = auth(fixture, options.auth)
            await run.start_worker()
            await run.start_daemon()
            imported_id = await scenario_no_ai(run, fixture, credentials)
            host_id = await scenario_agent_face(run, fixture, credentials, imported_id)
            await scenario_disconnect(run, host_id)
            await scenario_conflict(run, host_id)
            await scenario_expiry(run, host_id)


def main():
    parser = argparse.ArgumentParser(description="Run the Nyoru daily-acceptance suite.")
    parser.add_argument("--bin-dir", type=Path, default=Path("target/debug"),
                        help="directory containing the nyoru binaries")
    parser.add_argument("--auth", choices=("key", "password"), default="key",
                        help="credential kind the fixture accepts")
    options = parser.parse_args()
    try:
        asyncio.run(run_test(options))
    except (e2e.Failure, TimeoutError) as exc:
        print(f"FAIL {exc}")
        raise SystemExit(1) from None


if __name__ == "__main__":
    main()
