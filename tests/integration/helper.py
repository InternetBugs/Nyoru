"""Check the Q34 optional helper companion and extended resources data.

Use the fixture venv with python -I tests/integration/helper.py. The CLI
subcommand is exercised locally as a real subprocess, the fixture SSH server
answers the helper probe with fixed fake data so extended fields can be
compared end to end, and a second fixture that never answers the probe proves
extended is silently omitted. No user data is printed.
"""

import argparse
import asyncio
from contextlib import AsyncExitStack
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
from uuid import uuid4

# Isolated Python (-I) omits the script directory. Load the sibling helper only.
sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parent))
import e2e
sys.path.pop(0)

check = e2e.check

BASE_FIELDS = ("cpu_percent", "mem_used_mb", "mem_total_mb", "disk_used_gb",
               "disk_total_gb", "net_rx_kb", "net_tx_kb")
# 与 tests/fixtures/ssh_server.py 的 HELPER_SAMPLE 保持一致；进程顺序故意
# 与占用降序不同，engine 必须重排。
HELPER_PROCS = [{"pid": 3, "name": "sleeper", "cpu_percent": 0.5},
                {"pid": 1, "name": "init", "cpu_percent": 5.5},
                {"pid": 2, "name": "worker", "cpu_percent": 2.5}]
EXPECTED_PROCS = sorted(HELPER_PROCS, key=lambda p: -p["cpu_percent"])
HELPER_DISKS = [{"mount": "/", "total": 50.0, "free": 25.0},
                {"mount": "/data", "total": 200.0, "free": 150.5}]

EXTRA_WRITES = {"lock", "unlock"}


async def rpc(send, op, **args):
    if op in EXTRA_WRITES:
        args.setdefault("request_id", str(uuid4()))
    return await e2e.rpc(send, op, **args)


async def add_host(run, fixture, name):
    await rpc(run.owner, "probe", host=e2e.LOOPBACK, port=fixture["port"])
    return await rpc(run.owner, "add_host", name=name, host=e2e.LOOPBACK,
                     port=fixture["port"], username=fixture["username"],
                     fingerprint=fixture["host_fingerprint"],
                     auth={"kind": "key", "pem": fixture["client_private_key"]})


async def cli_once(bin_dir):
    suffix = ".exe" if os.name == "nt" else ""
    binary = bin_dir.resolve() / ("nyoru" + suffix)
    check(binary.is_file() and os.access(binary, os.X_OK), "missing nyoru executable")
    done = subprocess.run([str(binary), "helper", "--once"], capture_output=True,
                          text=True, timeout=60)
    check(done.returncode == 0, f"helper --once exited {done.returncode}: {done.stderr}")
    lines = done.stdout.strip().splitlines()
    check(len(lines) == 1, f"helper --once printed {len(lines)} lines, expected 1")
    data = json.loads(lines[0])
    check(data.get("type") == "helper", "helper output has no type='helper'")
    check(set(("cpu_percent", "mem", "disks", "procs")) <= set(data),
          "helper output is missing contract fields")
    check(set(("total", "used")) <= set(data["mem"]), "helper mem lacks total/used")
    check(data["cpu_percent"] is None or isinstance(data["cpu_percent"], (int, float)),
          "helper cpu_percent is not a number or null")
    for disk in data["disks"]:
        check(set(("mount", "total", "free")) <= set(disk), "helper disk item lacks fields")
    check(len(data["procs"]) <= 10, "helper returned more than 10 processes")
    for proc in data["procs"]:
        check(set(("pid", "name", "cpu_percent")) <= set(proc), "helper proc item lacks fields")
        check(isinstance(proc["pid"], int), "helper proc pid is not a number")
    cpus = [p["cpu_percent"] for p in data["procs"]]
    check(cpus == sorted(cpus, reverse=True), "helper procs are not sorted by cpu desc")
    print("PASS  nyoru helper --once prints one valid JSON line with the full contract")
    print("PASS  helper process table is sorted by cpu usage descending")


async def extended_fixture(run, host):
    for who, send in (("owner", run.owner), ("muse", run.muse)):
        data = await rpc(send, "resources", host_id=host)
        check(set(BASE_FIELDS) <= set(data), f"{who} sample lost base fields")
        extended = data.get("extended")
        check(isinstance(extended, dict), f"{who} sample has no extended object")
        check(extended["procs"] == EXPECTED_PROCS,
              f"{who} extended procs were {extended['procs']!r}")
        check(extended["disks"] == HELPER_DISKS,
              f"{who} extended disks were {extended['disks']!r}")
    print("PASS  resources attaches extended fields with the fixture helper data, sorted desc")


async def extended_omitted(run, owner):
    # The garbage fixture answers the base sampling with junk and never answers
    # the helper probe: extended must be omitted without any error.
    path = run.base / "fixture-garbage.json"
    server = await run.service("fixture", "--ready-file", path,
                               "--exit-on-stdin-close", "--garbage-resources",
                               stdin=subprocess.PIPE)
    values = json.loads(await e2e.ready(server, path))
    host = await add_host(run, values, "helper-garbage-fixture")
    data = await rpc(owner, "resources", host_id=host["id"])
    check("extended" not in data, f"extended appeared without a helper: {data.get('extended')!r}")
    for key in BASE_FIELDS:
        check(data.get(key) is None, f"garbage output produced {key}={data.get(key)!r}")
    print("PASS  resources omits extended and stays error-free when the helper is absent")


async def run_test(options):
    suffix = ".exe" if os.name == "nt" else ""
    binaries = {name: options.bin_dir.resolve() / (name + suffix)
                for name in ("nyoru", "nyoru-worker", "nyorud")}
    check(all(path.is_file() and os.access(path, os.X_OK) for path in binaries.values()),
          "missing Nyoru executable in --bin-dir")
    with tempfile.TemporaryDirectory(prefix="nyoru-helper-") as temp:
        async with AsyncExitStack() as stack:
            run = e2e.Runtime(Path(temp).resolve(), binaries, stack)
            fixture = await run.fixture()
            await run.start_worker()
            await run.start_daemon()
            await cli_once(options.bin_dir)
            host, codex = await e2e.setup(run, fixture, options.auth)
            await extended_fixture(run, host)
            await extended_omitted(run, run.owner)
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
        print(f"FAIL  unexpected error during isolated helper test", file=sys.stderr)
    return 1


if __name__ == "__main__":
    sys.exit(main())
