"""Exercise the fixture through its public CLI and real loopback SSH."""

import asyncio
from contextlib import asynccontextmanager
import json
import os
from pathlib import Path
import re
import sys
import tempfile
import unittest

import asyncssh


@asynccontextmanager
async def server(*flags, delete_on_read=False):
    with tempfile.TemporaryDirectory(prefix="nyoru-ssh-") as directory:
        path = Path(directory) / "ready.json"
        child = await asyncio.create_subprocess_exec(
            sys.executable, "-I", Path(__file__).with_name("ssh_server.py"),
            "--ready-file", path, "--exit-on-stdin-close", *flags,
            stdin=asyncio.subprocess.PIPE, stdout=asyncio.subprocess.PIPE,
            env={**os.environ, "HOME": directory, "USERPROFILE": directory},
        )
        try:
            async with asyncio.timeout(10):
                while not path.exists():
                    if child.returncode is not None:
                        raise RuntimeError("SSH fixture exited before publishing")
                    await asyncio.sleep(0.02)
            if os.name == "posix" and path.stat().st_mode & 0o077:
                raise AssertionError("ready file is not private")
            values = json.loads(path.read_text(encoding="utf-8"))
            if values["host"] != "127.0.0.1":
                raise AssertionError("expected a loopback address")
            if delete_on_read:
                path.unlink()
            async with asyncio.timeout(15):
                yield values
        finally:
            child.stdin.close()
            try:
                await asyncio.wait_for(child.wait(), 5)
            except TimeoutError:
                child.kill()
                await child.wait()
                raise
            if child.returncode or path.exists() or await child.stdout.read():
                raise AssertionError("unexpected exit status, leftover file or stdout")


def connect(values, *, key=None, fingerprint=None, **options):
    class PinnedHost(asyncssh.SSHClient):
        def validate_host_public_key(self, host, addr, port, public_key):
            return public_key.get_fingerprint() == (fingerprint or values["host_fingerprint"])

    # Explicit non-empty known_hosts tuple and client_keys=None prevent
    # AsyncSSH from falling back to local known_hosts and default identities.
    return asyncssh.connect(
        values["host"], values["port"], username=values["username"],
        client_factory=PinnedHost, known_hosts=([], [], []), config=None,
        client_keys=[key] if key else None, agent_path=None,
        x509_trusted_certs=None, x509_trusted_cert_paths=[],
        gss_host=None, gss_auth=False, gss_kex=False, kbdint_auth=False,
        **options,
    )


async def shell(conn):
    return await conn.create_process(term_type="xterm-256color", term_size=(120, 40))


class FixtureTests(unittest.IsolatedAsyncioTestCase):
    async def test_auth_and_handoff(self):
        async with server() as values:
            secret = values["password"]
            key = asyncssh.import_private_key(values["client_private_key"])
            for name in ("host", "client"):
                public = asyncssh.import_public_key(values[f"{name}_public_key"])
                self.assertTrue(public.get_fingerprint() == values[f"{name}_fingerprint"])
            self.assertTrue(key.get_fingerprint() == values["client_fingerprint"])

            with self.assertRaises(asyncssh.HostKeyNotVerifiable):
                async with connect(values, fingerprint=key.get_fingerprint(), password=secret):
                    self.fail("wrong host fingerprint accepted")
            with self.assertRaises(asyncssh.PermissionDenied):
                async with connect(values, password=secret + "-wrong"):
                    self.fail("wrong password accepted")
            with self.assertRaises(asyncssh.PermissionDenied):
                async with connect(values, key=asyncssh.generate_private_key("ssh-ed25519")):
                    self.fail("wrong key accepted")

            async with connect(values, password=secret) as conn:
                process = await shell(conn)
                start = await process.stdout.readline()
                match = re.fullmatch(
                    r"START connection=([0-9a-f]+) marker=([0-9a-f]+) "
                    r"pid=[1-9][0-9]* cwd=/nyoru/fixture\r\n",
                    start,
                )
                self.assertIsNotNone(match)
                self.assertEqual(await process.stdout.readline(), "PROMPT 1\r\n")
                process.stdin.write("first\r")
                self.assertEqual(await process.stdout.readline(), "ANSWER first=1 second=0\r\n")
                self.assertEqual(await process.stdout.readline(), "PROMPT 2\r\n")

                # Other channels can run while the original one waits for input.
                pwd = await conn.run("pwd")
                self.assertEqual((pwd.stdout, pwd.exit_status), ("/nyoru/fixture\n", 0))
                denied = await conn.run("pwd && pwd")
                self.assertEqual((denied.stdout, denied.exit_status), ("", 127))
                other = await shell(conn)
                banner = await other.stdout.readline()
                self.assertIn(f"connection={match[1]} ", banner)
                self.assertNotIn(f"marker={match[2]} ", banner)
                other.stdin.write("first\nfirst\n")
                duplicate = await other.wait()
                self.assertIn("ERROR ", duplicate.stdout)
                self.assertIn("first=2 second=0", duplicate.stdout)
                self.assertEqual(duplicate.exit_status, 2)

                process.stdin.write("\nsecond\r\n")
                result = await process.wait()
                identity = start.removeprefix("START ").strip()
                self.assertEqual(result.stdout, "ANSWER first=1 second=1\r\n"
                                 f"DONE {identity} first=1 second=1\r\n")
                self.assertEqual(result.exit_status, 0)

            async with connect(values, key=key) as conn:
                fresh = await shell(conn)
                banner = await fresh.stdout.readline()
                self.assertNotIn(f"connection={match[1]} ", banner)
                self.assertNotIn(f"marker={match[2]} ", banner)
                fresh.stdin.write_eof()
                self.assertEqual((await fresh.wait()).exit_status, 2)

    async def test_terminal_modes(self):
        async with server("--alternate-screen", "--chinese", delete_on_read=True) as values:
            async with connect(values, password=values["password"]) as conn:
                process = await shell(conn)
                process.stdin.write("first\nsecond\n")
                result = await process.wait()
                self.assertTrue(result.stdout.startswith("\x1b[?1049h"))
                self.assertIn("等待第 2 次回答", result.stdout)
                self.assertIn("\x1b[?1049lDONE ", result.stdout)
                self.assertEqual(result.exit_status, 0)


if __name__ == "__main__":
    unittest.main()
