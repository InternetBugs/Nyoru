"""Run local resource sampling checks with the e2e fixture and debug binaries.

Use the fixture venv with python -I tests/integration/resources.py. The
disposable SSH endpoint answers the sampling command with predictable fake
data, and a second fixture answers with garbage so the parser returns null
fields instead of failing. No user data is printed.
"""

import argparse
import asyncio
from contextlib import AsyncExitStack
from copy import copy
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
from http.client import HTTPConnection
from uuid import uuid4

# Isolated Python (-I) omits the script directory. Load the sibling helper only.
sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parent))
import e2e
sys.path.pop(0)

check = e2e.check

FIELDS = ("cpu_percent", "mem_used_mb", "mem_total_mb", "disk_used_gb",
          "disk_total_gb", "net_rx_kb", "net_tx_kb")
FAKE = {"cpu_percent": 7.5, "mem_used_mb": 2048, "mem_total_mb": 8192,
        "disk_used_gb": 42.5, "disk_total_gb": 100.0,
        "net_rx_kb": 12.5, "net_tx_kb": 3.25}


EXTRA_WRITES = {"lock", "unlock", "public_status_set", "forget_host"}


async def rpc(send, op, **args):
    if op in EXTRA_WRITES:
        args.setdefault("request_id", str(uuid4()))
    return await e2e.rpc(send, op, **args)


async def agent(run, host, name, mode):
    grant = await rpc(run.owner, "grant", id=name, label=name, mode=mode,
                      host_ids=[host], ttl_seconds=3600)
    client = copy(run)
    client.muse_token = grant["token"]

    async def send(body):
        client.port = run.port
        return await client.muse(body)

    return send


async def add_host(run, fixture, name):
    await rpc(run.owner, "probe", host=e2e.LOOPBACK, port=fixture["port"])
    return await rpc(run.owner, "add_host", name=name, host=e2e.LOOPBACK,
                     port=fixture["port"], username=fixture["username"],
                     fingerprint=fixture["host_fingerprint"],
                     auth={"kind": "key", "pem": fixture["client_private_key"]})


async def sample_success(run, host, codex):
    for who, send in (("owner", run.owner), ("muse", run.muse)):
        data = await rpc(send, "resources", host_id=host)
        # Q34 之后响应可附带可选的 extended（helper 明细），只在本测试之外断言。
        check(set(data) - {"extended"} == set(FIELDS), f"{who} sample returned unexpected fields")
        for key in FIELDS:
            check(data[key] == FAKE[key], f"{who} sample field {key} was {data[key]!r}")
    print("PASS  resources returns every sampled field for owner and an operate agent")


def public_status_request(run):
    conn = HTTPConnection(e2e.LOOPBACK, run.port, timeout=e2e.WAIT)
    try:
        conn.request("GET", "/status.json")
        response = conn.getresponse()
        check(response.getheader("Cache-Control") == "no-store", "public status was cacheable")
        if response.status == 404:
            return None
        check(response.status == 200, f"public status returned HTTP {response.status}")
        return json.loads(response.read(e2e.LIMIT + 1))
    finally:
        conn.close()


async def wait_for_status(run, names):
    async with asyncio.timeout(10):
        while True:
            data = await asyncio.to_thread(public_status_request, run)
            if data is not None:
                check(set(data) == {"enabled", "hosts", "interval_seconds", "generated_at"},
                      "unexpected public metadata")
                items = data["hosts"]
                check([item["name"] for item in items] == names, "stale public selection")
                if all(item["status"] != "pending" for item in items):
                    return items
            await asyncio.sleep(0.1)


async def public_status(run, host_id, broken_id):
    check(await asyncio.to_thread(public_status_request, run) is None, "public status enabled by default")
    first = {"host_id": host_id, "label": "公开测试服务器"}
    second = {"host_id": broken_id, "label": "备用"}
    config = {"enabled": True, "interval_seconds": 3600, "hosts": [first, second]}
    await rpc(run.muse, "public_status_set", denied=("FORBIDDEN",), **config)
    await rpc(run.muse, "public_status_get", denied=("FORBIDDEN",))
    await rpc(run.owner, "public_status_set", **config)
    for change in ({"hosts": []}, {"hosts": [first, first]}, {"interval_seconds": 14},
                   {"hosts": [dict(first, label=" ")]}, {"hosts": [dict(first, label="a\nb")]}):
        await rpc(run.owner, "public_status_set", denied=("INVALID_ARGUMENT",), **(config | change))
    check(await rpc(run.owner, "public_status_get") == config, "failed save changed public settings")
    online, failed = await wait_for_status(run, [first["label"], second["label"]])
    check(set(online) == set(FIELDS) | {"name", "status", "sampled_at"}, "unexpected public fields")
    check(online["status"] == "online" and all(online[key] == FAKE[key] for key in FIELDS),
          "unexpected public metrics")
    check(failed == {"name": second["label"], "status": "unavailable"}, "bad sample marked online")
    print("PASS  anonymous HTTP status is opt-in, owner-configured and limited to numeric metrics")

    config["hosts"] = [second, first]
    await rpc(run.owner, "public_status_set", **config)
    reordered = await wait_for_status(run, [second["label"], first["label"]])
    check(reordered[0] == failed, "reordering leaked metrics between hosts")
    await rpc(run.owner, "forget_host", host_id=broken_id)
    config["hosts"] = [first]
    check(await rpc(run.owner, "public_status_get") == config, "deleted host still published")
    await wait_for_status(run, [first["label"]])
    await rpc(run.owner, "web_stop")
    run.port = int((await rpc(run.owner, "web_start"))["url"].rsplit(":", 1)[1])
    await wait_for_status(run, [first["label"]])
    await locked_credentials(run, host_id)
    locked = await wait_for_status(run, [first["label"]])
    check(locked == [{"name": first["label"], "status": "unavailable"}], "locked host kept metrics")
    await rpc(run.owner, "public_status_set", **dict(config, enabled=False))
    check(await asyncio.to_thread(public_status_request, run) is None, "disabled status still visible")
    print("PASS  selection, restart, lock and revocation take effect before the next hourly sample")


async def authorization(run, fixture, host):
    observer = await agent(run, host, "res-observer", "observe")
    await rpc(observer, "resources", host_id=host, denied=("FORBIDDEN",))
    other = await add_host(run, fixture, "nyoru-fixture-b")
    outsider = await agent(run, other["id"], "res-outsider", "operate")
    await rpc(outsider, "resources", host_id=host, denied=("FORBIDDEN",))
    data = await rpc(outsider, "resources", host_id=other["id"])
    check(data["cpu_percent"] == FAKE["cpu_percent"], "outsider could not sample its own host")
    print("PASS  observe grants and other hosts' agents cannot sample resources")


async def locked_credentials(run, host):
    await rpc(run.owner, "lock", host_id=host)
    await rpc(run.muse, "resources", host_id=host, denied=("CREDENTIAL_REQUIRED",))
    print("PASS  Locked credentials blocked resource sampling")


async def bad_output(run, owner):
    # The second fixture answers the sampling command with unparseable text.
    path = run.base / "fixture-garbage.json"
    server = await run.service("fixture", "--ready-file", path,
                               "--exit-on-stdin-close", "--garbage-resources",
                               stdin=subprocess.PIPE)
    values = json.loads(await e2e.ready(server, path))
    host = await add_host(run, values, "garbage-fixture")
    data = await rpc(owner, "resources", host_id=host["id"])
    for key in FIELDS:
        check(data.get(key) is None, f"garbage output produced {key}={data.get(key)!r}")
    print("PASS  Unparseable sample output kept every field null without failing")
    return host["id"]


async def run_test(options):
    suffix = ".exe" if os.name == "nt" else ""
    binaries = {name: options.bin_dir.resolve() / (name + suffix)
                for name in ("nyoru", "nyoru-worker", "nyorud")}
    check(all(path.is_file() and os.access(path, os.X_OK) for path in binaries.values()),
          "missing Nyoru executable in --bin-dir")
    with tempfile.TemporaryDirectory(prefix="nyoru-res-") as temp:
        async with AsyncExitStack() as stack:
            run = e2e.Runtime(Path(temp).resolve(), binaries, stack)
            fixture = await run.fixture()
            await run.start_worker()
            await run.start_daemon()
            host, codex = await e2e.setup(run, fixture, options.auth)
            await sample_success(run, host, codex)
            await authorization(run, fixture, host)
            broken = await bad_output(run, run.owner)
            await public_status(run, host, broken)
    print("PASS  Temporary runtimes removed")
    return 0


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bin-dir", type=Path, default=e2e.ROOT / "target/debug")
    parser.add_argument("--auth", choices=("key",), default="key")
    try:
        return asyncio.run(run_test(parser.parse_args()))
    except e2e.Failure as exc:
        print(f"FAIL  {exc}", file=sys.stderr)
    except TimeoutError:
        print(f"FAIL  Timeout, no write was retried", file=sys.stderr)
    except KeyboardInterrupt:
        print(f"STOP  Interrupted", file=sys.stderr)
    except Exception:
        import traceback
        traceback.print_exc()
        print(f"FAIL  unexpected error during isolated resource test", file=sys.stderr)
    return 1


if __name__ == "__main__":
    sys.exit(main())
