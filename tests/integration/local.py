"""Regression for retired local PTY creation. Only the SSH transport remains."""
import argparse
import asyncio
from contextlib import AsyncExitStack
import os
from pathlib import Path
import sys
import tempfile
from uuid import uuid4

sys.path.insert(0, str(Path(__file__).resolve().parent))
import e2e
import peers


async def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--bin-dir", type=Path, default=e2e.ROOT / "target/debug")
    directory = parser.parse_args().bin_dir.resolve()
    suffix = ".exe" if os.name == "nt" else ""
    binaries = {name: directory / (name + suffix) for name in ("nyoru", "nyoru-worker", "nyorud")}
    with tempfile.TemporaryDirectory(prefix="nyoru-ssh-only-") as temp:
        async with AsyncExitStack() as stack:
            run = e2e.Runtime(Path(temp).resolve(), binaries, stack)
            await peers.start(run)
            for shell in ("default", "powershell", "wsl"):
                await e2e.rpc(run.owner, "local_open", request_id=uuid4().hex, shell=shell,
                              denied={"FORBIDDEN", "UNKNOWN_OPERATION"})
            e2e.check(await e2e.rpc(run.owner, "sessions") == [], "legacy client opened a local session")
            print("PASS  Worker denied retired local terminal requests, no sessions created")


if __name__ == "__main__":
    asyncio.run(main())
