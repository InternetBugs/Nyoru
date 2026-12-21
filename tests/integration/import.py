"""Import op checks over the pure data plane: no SSH fixture is started.

Use the fixture venv with python -I tests/integration/import.py. The three
sources (OpenSSH config, CSV, JSON) are previewed with import_scan, committed
with import_commit and verified through hosts. Bad input must refuse with
IMPORT_PARSE_FAILED. No user data is printed.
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

OPENSSH = """# 中文注释：导入样例
Host bastion
  HostName bastion.example.com
  Port 2222
  User suyuu
  IdentityFile ~/.ssh/id_ed25519

Host *
  Port 2022

Include ~/.ssh/work.conf

Host plain
"""

# 表头顺序故意打乱，列必须按表头名而不是位置匹配。
CSV = "label,port,host,user\n生产机,2200,prod.example.com,ops\n,,csv.example.com,\n"

JSON = """[
  {"hostname": "j1.example.com", "port": 9000, "user": "root", "label": "JSON 一号"},
  {"host": "j2.example.com"}
]
"""


async def rpc(send, op, **args):
    if op == "import_commit":
        args.setdefault("request_id", str(uuid4()))
    return await e2e.rpc(send, op, **args)


async def raw(send, body):
    # 解析失败用例需要检查 message 里的原因，不能走 e2e.rpc 的提前返回。
    async with asyncio.timeout(e2e.WAIT):
        return await send(body)


async def scan(run, source, content):
    result = await rpc(run.owner, "import_scan", source=source, content=content)
    return result["entries"]


async def sources(run):
    entries = await scan(run, "openssh", OPENSSH)
    check(entries == [
        {"hostname": "bastion.example.com", "port": 2222, "user": "suyuu",
         "label": "bastion", "exists": False},
        {"hostname": "plain", "port": 22, "user": "", "label": "plain", "exists": False},
    ], "OpenSSH scan entries mismatch")
    check(all(not entry["exists"] for entry in entries), "fresh workspace flagged entries")

    entries = await scan(run, "csv", CSV)
    check(entries == [
        {"hostname": "prod.example.com", "port": 2200, "user": "ops",
         "label": "生产机", "exists": False},
        {"hostname": "csv.example.com", "port": 22, "user": "",
         "label": "csv.example.com", "exists": False},
    ], "CSV scan entries mismatch, header order was not followed by name")

    entries = await scan(run, "json", JSON)
    check(entries == [
        {"hostname": "j1.example.com", "port": 9000, "user": "root",
         "label": "JSON 一号", "exists": False},
        {"hostname": "j2.example.com", "port": 22, "user": "",
         "label": "j2.example.com", "exists": False},
    ], "JSON scan entries mismatch")
    print("PASS  import_scan previews OpenSSH, CSV and JSON, defaults and UTF-8 included")


async def client_formats(run):
    csv_text = '\ufeff"Name","Address","Port","Username","Extra"\r\n"Dev, ""East""",dev.test,2222,ops,ignore\r\n'
    json_text = '\ufeff[{"name":"Dev, \\"East\\"","host":"dev.test","port":"2222","username":"ops","extra":true}]'
    expected = [{"hostname": "dev.test", "user": "ops", "label": 'Dev, "East"', "port": 2222, "exists": False}]
    for source, text in (("csv", csv_text), ("json", json_text)):
        check(await scan(run, source, text) == expected, f"{source} profile mapping failed")
    config = 'Host dev\n  HostName = dev.test # comment\n  User "ops"\n  Port=2222\nMatch exec ignored\n  User other\n'
    check(await scan(run, "openssh", config) == [{**expected[0], "label": "dev"}],
          "Match changed a host outside its block")
    await rpc(run.owner, "import_commit", entries=[expected[0], {"hostname": "invalid host"}],
              denied={"IMPORT_PARSE_FAILED"})
    check(await rpc(run.owner, "hosts") == [], "failed import left partial profiles")
    print("PASS  Quoted CSV, client field names, OpenSSH conditions and atomic import")


async def commit_and_exists(run):
    picked = [
        {"hostname": "bastion.example.com", "port": 2222, "user": "suyuu", "label": "bastion"},
        {"hostname": "plain", "port": 22, "user": "", "label": "plain"},
        {"hostname": "prod.example.com", "port": 2200, "user": "ops", "label": "生产机"},
        {"hostname": "j1.example.com", "port": 9000, "user": "root", "label": "JSON 一号"},
        {"hostname": "j2.example.com", "port": 22, "user": "", "label": "j2.example.com"},
    ]
    result = await rpc(run.owner, "import_commit", entries=picked)
    check(len(result["added"]) == 5 and all(isinstance(i, str) and i for i in result["added"]),
          "import_commit did not return five new host IDs")

    hosts = {h["host"]: h for h in await rpc(run.owner, "hosts")}
    check(set(hosts) == {"bastion.example.com", "plain", "prod.example.com",
                         "j1.example.com", "j2.example.com"}, "imported hosts are not visible")
    bastion = hosts["bastion.example.com"]
    check(bastion["port"] == 2222 and bastion["username"] == "suyuu" and bastion["name"] == "bastion",
          "bastion host profile fields are wrong")
    check(hosts["prod.example.com"]["name"] == "生产机", "UTF-8 label did not become the host name")

    entries = await scan(run, "openssh", OPENSSH)
    check([entry["exists"] for entry in entries] == [True, True],
          "existing hosts were not flagged by the second scan")
    print("PASS  import_commit added five hosts, hosts shows them, rescan flags exists")


async def duplicates_and_empty(run):
    duplicate = [{"hostname": "bastion.example.com", "port": 2222, "user": "suyuu",
                   "label": "again"},
                  # 同一批内的重复项也要跳过。
                  {"hostname": "plain", "port": 22, "user": "", "label": "plain"},
                  {"hostname": "plain", "port": 22, "user": "", "label": "dup"}]
    result = await rpc(run.owner, "import_commit", entries=duplicate)
    check(result["added"] == [], "duplicate entries were not skipped")
    check(len(await rpc(run.owner, "hosts")) == 5, "duplicates changed the host count")
    result = await rpc(run.owner, "import_commit", entries=[])
    check(result["added"] == [], "empty entries did not return an empty list")
    print("PASS  Duplicate entries were skipped and empty entries are accepted")


async def parse_failures(run):
    bad = [
        ("openssh", "HostName orphan.example.com\n", "HostName outside a Host block"),
        ("openssh", "Host broken\n  Port 不\n", "non-numeric OpenSSH port"),
        ("csv", "port,user\n22,ops\n", "CSV header without a host column"),
        ("csv", "host,port\nbad.example.com,not-a-port\n", "non-numeric CSV port"),
        ("json", "{\"hostname\": \"not-an-array.example.com\"}", "JSON top level not an array"),
        ("json", "[\"just-a-string\"]", "JSON item is not an object"),
    ]
    for source, content, reason in bad:
        reply = await raw(run.owner, {"op": "import_scan", "source": source, "content": content})
        check(reply.get("ok") is False and reply.get("code") == "IMPORT_PARSE_FAILED",
              f"{reason} did not refuse with IMPORT_PARSE_FAILED")
        check(reply.get("message"), f"{reason} returned no reason message")
    await rpc(run.owner, "import_scan", source="xml", content="<hosts/>",
              denied={"INVALID_ARGUMENT"})
    print("PASS  Malformed input refused with IMPORT_PARSE_FAILED and a reason")


async def run_test(options):
    suffix = ".exe" if os.name == "nt" else ""
    binaries = {name: options.bin_dir.resolve() / (name + suffix)
                for name in ("nyoru", "nyoru-worker", "nyorud")}
    check(all(path.is_file() and os.access(path, os.X_OK) for path in binaries.values()),
          "missing Nyoru executable in --bin-dir")
    with tempfile.TemporaryDirectory(prefix="nyoru-import-") as temp:
        async with AsyncExitStack() as stack:
            run = e2e.Runtime(Path(temp).resolve(), binaries, stack)
            await run.start_worker()
            await run.start_daemon()
            await sources(run)
            await client_formats(run)
            await commit_and_exists(run)
            await duplicates_and_empty(run)
            await parse_failures(run)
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
        print(f"FAIL  Timeout, no write was retried", file=sys.stderr)
    except KeyboardInterrupt:
        print("STOP  Interrupted", file=sys.stderr)
    except Exception:
        import traceback
        traceback.print_exc()
        print("FAIL  unexpected error during isolated import test", file=sys.stderr)
    return 1


if __name__ == "__main__":
    sys.exit(main())
