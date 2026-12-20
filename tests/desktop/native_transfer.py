"""Three-chunk native transfer in each direction against the isolated SFTP fixture."""
import argparse
import asyncio
from contextlib import AsyncExitStack
from pathlib import Path
import sys
import tempfile

sys.path.insert(0, str(Path(__file__).resolve().parent))
from native_ssh import ROOT, native, e2e
import peers


async def exercise(run):
    fixture = await run.fixture()
    await peers.start(run)
    address = dict(host="127.0.0.1", port=fixture["port"])
    pin = (await peers.local(run, "probe", **address))["fingerprint"]
    e2e.check(pin == fixture["host_fingerprint"], "unexpected fingerprint")
    await peers.local(run, "add_host", name="loopback-transfer", **address, username=fixture["username"],
                      fingerprint=pin, auth={"kind": "key", "pem": fixture["client_private_key"]})
    await native(run, '''
await app.waitUntil(() => app.texts().join("").includes("Transfer verified") ||
    app.texts().join("").includes("Failed while"), {timeout: 40000});
if (!app.texts().join("").includes("Transfer verified")) throw Error(app.texts().join(""));
''', "apps/client/TransferProbe.tsx")
    expected = bytes((i * 37 + 19) & 255 for i in range(1048576 + 137))
    e2e.check((Path(fixture["sftp_root"]) / "fixture.bin").read_bytes() == expected, "upload bytes differ")
    e2e.check((run.home / "received.bin").read_bytes() == expected, "download bytes differ")
    print("PASS  Real SFTP upload and download, three chunks each, pause after one, resume, exact bytes")


async def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--bin-dir", type=Path, default=ROOT / "target/nsh-build/release")
    directory = parser.parse_args().bin_dir.resolve()
    binaries = {name: directory / (name + ".exe") for name in ("nyoru", "nyoru-worker", "nyorud")}
    with tempfile.TemporaryDirectory(prefix="nyoru-nsh-xfer-") as temp:
        async with AsyncExitStack() as stack:
            await exercise(e2e.Runtime(Path(temp).resolve(), binaries, stack))


if __name__ == "__main__":
    asyncio.run(main())
