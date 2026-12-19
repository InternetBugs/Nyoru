"""Snippet op checks over the pure data plane: no SSH fixture is started.

Owner command snippets are saved, renamed, upserted by name, listed in
updated_at order and deleted through the snippet_* ops. Writes follow the
request_id journal discipline: a replayed receipt must not duplicate, and a
missing request_id is refused. Persistence survives a Worker restart.

Use the fixture venv with python -I tests/integration/snippets.py.
"""

import argparse
import asyncio
from contextlib import AsyncExitStack
import os
from pathlib import Path
import sys
import tempfile
from uuid import uuid4

# Isolated Python (-I) omits the script directory. Load the sibling helper only.
sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parent))
import e2e
sys.path.pop(0)

check = e2e.check


async def rpc(send, op, **args):
    # snippet_save/snippet_delete 是写操作，必须携带 request_id 收据。
    if op in ("snippet_save", "snippet_delete"):
        args.setdefault("request_id", str(uuid4()))
    return await e2e.rpc(send, op, **args)


async def listing(run):
    return (await rpc(run.owner, "snippet_list"))["snippets"]


async def raw(send, body):
    # 收据与参数校验用例需要检查完整回包，不能走 e2e.rpc 的提前返回。
    async with asyncio.timeout(e2e.WAIT):
        return await send(body)


async def lifecycle(run):
    check(await listing(run) == [], "fresh workspace already had snippets")

    body = "sudo systemctl restart {{service}}\njournalctl -u {{service}} -n 50\n"
    saved = await rpc(run.owner, "snippet_save", id=None, name="重启服务", body=body)
    first = saved["id"]
    check(first and isinstance(saved["updated_at"], int),
          "snippet_save returned no id or updated_at")

    check(await listing(run) == [{
        "id": first, "name": "重启服务", "body": body, "updated_at": saved["updated_at"],
    }], "the new snippet is not visible in snippet_list")

    # 改名：更新而非新建，条目数不变。
    renamed = await rpc(run.owner, "snippet_save", id=first, name="重启 Nginx",
                        body="nginx -s reload\n")
    check(renamed["id"] == first, "renaming changed the snippet id")
    current = await listing(run)
    check(len(current) == 1 and current[0]["name"] == "重启 Nginx"
          and current[0]["body"] == "nginx -s reload\n",
          "renaming duplicated the snippet or lost the new body")

    # 无 id 保存同名：更新同名项，不重复。
    again = await rpc(run.owner, "snippet_save", id=None, name="重启 Nginx",
                      body="nginx -s reload\n")
    check(again["id"] == first, "saving an existing name created a new snippet")
    check(len(await listing(run)) == 1, "saving an existing name duplicated the snippet")

    # 同 id 同名：幂等。
    same = await rpc(run.owner, "snippet_save", id=first, name="重启 Nginx",
                    body="nginx -s reload\n")
    check(same["id"] == first, "idempotent save changed the snippet id")
    check(len(await listing(run)) == 1, "idempotent save duplicated the snippet")
    print("PASS  snippet_save created, renamed and upserted by name without duplicates")

    # 新建第二条并回写第一条，列表按 updated_at 倒序。
    second = (await rpc(run.owner, "snippet_save", id=None, name="磁盘占用",
                        body="df -h {{mount}}\n"))["id"]
    check(second != first, "second snippet got the same id")
    # 秒级时间戳：跨过一秒边界再更新，倒序才是确定性的。
    await asyncio.sleep(1.1)
    await rpc(run.owner, "snippet_save", id=first, name="重启 Nginx",
              body="nginx -s reload\nsystemctl status nginx\n")
    check([s["id"] for s in await listing(run)] == [first, second],
          "snippet_list is not ordered by updated_at descending")

    # 删除：再次删除必须拒绝 SNIPPET_NOT_FOUND。
    deleted = await rpc(run.owner, "snippet_delete", id=second)
    check(deleted == {"deleted": True}, "snippet_delete reply mismatch")
    await rpc(run.owner, "snippet_delete", id=second, denied={"SNIPPET_NOT_FOUND"})
    await rpc(run.owner, "snippet_save", id=second, name="磁盘占用", body="df -h\n",
              denied={"SNIPPET_NOT_FOUND"})
    check([s["id"] for s in await listing(run)] == [first], "deleted snippet is still listed")
    print("PASS  snippet_delete removed the snippet and refused a repeat with SNIPPET_NOT_FOUND")


async def arguments(run):
    for bad in ({"name": "", "body": "ls"},
                {"body": "ls"},
                {"name": "x", "body": "ls", "id": 3}):
        bad = dict(bad, request_id=str(uuid4()))
        reply = await raw(run.owner, {"op": "snippet_save", **bad})
        check(reply.get("ok") is False and reply.get("code") == "INVALID_ARGUMENT",
              "invalid snippet_save arguments did not refuse with INVALID_ARGUMENT")
    for bad in ({}, {"id": None}):
        bad = dict(bad, request_id=str(uuid4()))
        reply = await raw(run.owner, {"op": "snippet_delete", **bad})
        check(reply.get("ok") is False and reply.get("code") == "INVALID_ARGUMENT",
              "invalid snippet_delete arguments did not refuse with INVALID_ARGUMENT")
    print("PASS  Empty or missing name and malformed ids refused with INVALID_ARGUMENT")


async def journal(run):
    before = await listing(run)
    receipt = str(uuid4())
    body = {"op": "snippet_save", "id": None, "name": "日志巡检",
            "body": "tail -n 200 {{log}}\n", "request_id": receipt}
    saved = await raw(run.owner, body)
    check(saved.get("ok") is True, "journaled snippet_save did not succeed")
    # 重发同一收据：已处理的结果不再保留，不能重复执行。
    replay = await raw(run.owner, body)
    check(replay.get("ok") is False and replay.get("code") == "RECORDED",
          "replayed snippet_save receipt was executed again")
    check(len(await listing(run)) == len(before) + 1, "receipt replay duplicated the snippet")

    # 写操作缺 request_id 必须拒绝。
    reply = await raw(run.owner, {"op": "snippet_delete", "id": saved["data"]["id"]})
    check(reply.get("ok") is False and reply.get("code") == "INVALID_ARGUMENT",
          "snippet_delete without request_id was not refused")
    await rpc(run.owner, "snippet_delete", id=saved["data"]["id"])
    print("PASS  Writes journal the request_id; replays come back RECORDED and do not rerun")


async def restart(run):
    before = await listing(run)
    check(before, "no snippets left to verify persistence")
    await e2e.stop(run.worker)
    await run.start_worker()
    # 重启后只轮询就绪状态，不重发任何写请求。
    async with asyncio.timeout(e2e.WAIT):
        while (await run.owner({"op": "status"})).get("ok") is not True:
            check(run.worker.returncode is None, "restarted Worker exited")
            await asyncio.sleep(0.06)
    check(await listing(run) == before, "snippet list changed across the Worker restart")
    print("PASS  Snippets survived the Worker restart")


async def run_test(options):
    suffix = ".exe" if os.name == "nt" else ""
    binaries = {name: options.bin_dir.resolve() / (name + suffix)
                for name in ("nyoru", "nyoru-worker", "nyorud")}
    check(all(path.is_file() and os.access(path, os.X_OK) for path in binaries.values()),
          "missing Nyoru executable in --bin-dir")
    with tempfile.TemporaryDirectory(prefix="nyoru-snippets-") as temp:
        async with AsyncExitStack() as stack:
            run = e2e.Runtime(Path(temp).resolve(), binaries, stack)
            await run.start_worker()
            await run.start_daemon()
            await lifecycle(run)
            await arguments(run)
            await journal(run)
            await restart(run)
    print("PASS  Temporary runtimes removed")
    return 0


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bin-dir", type=Path, default=e2e.ROOT / "target/debug")
    try:
        return asyncio.run(run_test(parser.parse_args()))
    except e2e.Failure as exc:
        print(f"FAIL  {exc}", file=sys.stderr)
    except TimeoutError:
        print("FAIL  Timeout, no write was retried", file=sys.stderr)
    except KeyboardInterrupt:
        print("STOP  Interrupted", file=sys.stderr)
    except Exception:
        import traceback
        traceback.print_exc()
        print("FAIL  unexpected error during isolated snippets test", file=sys.stderr)
    return 1


if __name__ == "__main__":
    sys.exit(main())
