"""Exercise the NSH Windows host against an isolated, real SSH PTY and SFTP server."""
import argparse
import asyncio
from contextlib import AsyncExitStack, asynccontextmanager
import errno
import os
from pathlib import Path
import shutil
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "tests/integration"))
import e2e


@asynccontextmanager
async def exclusive_steps():
    # NSH 0.10 writes stdin to a fixed .nsh/test/<entry>.steps.test.ts file.
    # Different Worker homes alone cannot isolate concurrent Windows test runs.
    import msvcrt

    path = ROOT / "target/nsh-windows-steps.lock"
    path.parent.mkdir(parents=True, exist_ok=True)
    with path.open("a+b") as lock:
        lock.seek(0)
        async with asyncio.timeout(420):
            while True:
                try:
                    msvcrt.locking(lock.fileno(), msvcrt.LK_NBLCK, 1)
                    break
                except OSError as error:
                    if error.errno not in (errno.EACCES, errno.EAGAIN, errno.EDEADLK):
                        raise
                    await asyncio.sleep(0.1)
        yield  # Closing the handle releases the lock even on cancellation.


async def native(run, steps, entry="apps/client/App.tsx"):
    async with exclusive_steps():
        try:
            await run_steps(run, steps, entry)
        finally:
            # The generated script can include short-lived fixture credentials.
            source = ROOT / entry
            script = source.parent / ".nsh/test" / (source.name + ".steps.test.ts")
            if script.is_file() and steps.strip() in script.read_text(encoding="utf-8"):
                script.unlink()


async def run_steps(run, steps, entry):
    nsh = shutil.which("nsh") or Path(os.environ["LOCALAPPDATA"]) / "nsh/bin/nsh.exe"
    env = dict(os.environ, NYORU_HOME=str(run.home), NYORU_SERVICE_DIR=str(run.binaries["nyoru"].parent))
    env.pop("NYORU_TOKEN", None)
    process = await asyncio.create_subprocess_exec(
        nsh, "test", "--target", "windows", "--headless", entry,
        cwd=ROOT, stdin=e2e.PIPE, stdout=e2e.PIPE, stderr=asyncio.subprocess.STDOUT, env=env,
    )
    try:
        async with asyncio.timeout(420):
            output, _ = await process.communicate(steps.encode("utf-8"))
    finally:
        await e2e.stop(process)
    if process.returncode:
        # Never echo the native test log. It may include a complete screen.
        for step in ("workspace", "devices", "recovery", "pin", "invited", "paired", "peer", "observe", "takeover", "record", "typed", "entered", "answer",
                     "replay", "sftp", "edit", "handoff", "offered", "local", "forward", "reverse", "backup", "restore"):
            if ("STEP " + step).encode() in output:
                print("STEP", step)
        for flag in ("no input", "did not", "timed out", "timeout", "unavailable", "failed to", "ended", "PROMPT 2", "ANSWER", "DONE", "INVALID_ARGUMENT", "ERR_NSH", "not supported", "on screen"):
            if flag.encode() in output:
                print("Diagnostic", flag)
        for stage in ("Checking isolated fixture", "Uploading", "Downloading"):
            if ("Failed while " + stage).encode() in output:
                print("Failed while", stage)
        raise e2e.Failure("native host steps failed")


async def exercise(run):
    fixture = await run.fixture()
    await run.start_worker()
    await run.start_daemon()
    host, codex = await e2e.setup(run, fixture, "key")
    opened = await e2e.rpc(run.muse, "open", host_id=host)
    sid = opened["session_id"]
    first = await e2e.observe(run.muse, sid, "PROMPT 1")
    marker = e2e.dialogue(first, 1)
    await native(run, r'''
await app.waitFor("id:workspace-ready", {timeout: 10000});
console.log("STEP workspace");
await app.press("id:host-HOST");
await app.waitFor("id:view-SESSION");
await app.press("id:view-SESSION");
await app.waitFor("text:接管终端");
await app.waitUntil(() => app.texts().join("").includes("PROMPT 1"));
console.log("STEP observe");
await app.press("接管终端");
await app.waitFor("text:命令栏");
console.log("STEP takeover");
await app.press("id:recordings");
await app.waitFor("text:录制当前会话");
await app.press("录制当前会话");
await app.press("确认录制当前会话");
await app.waitFor("text:停录并删除");
await app.press("关闭");
console.log("STEP record");
await app.wait(400);
await app.press("id:tty-SESSION");
for (const letter of "first") await app.keyboard.press(letter);
console.log("STEP typed");
await app.keyboard.press("enter");
console.log("STEP entered");
await app.waitUntil(() => app.texts().join("").includes("PROMPT 2"));
console.log("STEP answer");
await app.press("id:recordings");
await app.waitFor("text:回放");
await app.press("回放");
await app.waitUntil(() => app.texts().join("").split("PROMPT 2").length >= 3);
await app.press("关闭");
console.log("STEP replay");
await app.press("文件");
await app.waitFor("text:hello.txt");
console.log("STEP sftp");
await app.press("hello.txt");
await app.waitFor("id:file-editor");
await app.type("id:file-editor", "NativeEdit");
await app.press("保存并复查");
await app.waitFor("text:已保存并复查");
await app.press("关闭");
console.log("STEP edit");
await app.press("id:handoff");
await app.type("接收者 Agent ID，例如 codex", "codex");
await app.type("交接说明，可选", "继续第二步");
console.log("STEP handoff");
await app.press("发起交接");
await app.waitFor("text:等待接手");
console.log("STEP offered");
'''.replace("SESSION", sid).replace("HOST", host))
    sessions = await e2e.rpc(run.owner, "sessions")
    e2e.check([s["session_id"] for s in sessions if s["host_id"] == host] == [sid], "unexpected second SSH session")
    e2e.check(b"NativeEdit" in (Path(fixture["sftp_root"]) / "hello.txt").read_bytes(), "remote edit missing")
    offered = await e2e.observe(run.owner, sid, "PROMPT 2")
    e2e.dialogue(offered, 2, marker)
    e2e.check(offered["recipient"] == "codex" and offered["note"] == "继续第二步", "handoff mismatch")
    epoch = offered["epoch"]
    await e2e.rpc(run.muse, "input", session_id=sid, epoch=first["epoch"], data="late", denied={"STALE_CONTROL"})
    await e2e.rpc(codex, "claim", session_id=sid, epoch=epoch)
    snapshot = await e2e.observe(codex, sid, "PROMPT 2")
    accepted = await e2e.rpc(codex, "accept", session_id=sid, epoch=epoch, seq=snapshot["seq"])
    await e2e.rpc(codex, "input", session_id=sid, epoch=accepted["epoch"], data="second\r")
    e2e.dialogue(await e2e.observe(run.owner, sid, "DONE "), 3, marker)
    print("PASS  Windows NSH terminal, takeover, recording replay, SFTP edit, SSH handoff and stale input denial")
    print("PASS  Same SSH connection, process, marker and directory. Both answers received once.")


async def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--bin-dir", type=Path, default=ROOT / "target/nsh-build/release")
    directory = parser.parse_args().bin_dir.resolve()
    binaries = {name: directory / (name + ".exe") for name in ("nyoru", "nyoru-worker", "nyorud")}
    with tempfile.TemporaryDirectory(prefix="nyoru-nsh-ssh-") as temp:
        async with AsyncExitStack() as stack:
            await exercise(e2e.Runtime(Path(temp).resolve(), binaries, stack))


if __name__ == "__main__":
    asyncio.run(main())
