"""Opt-in relay test against a deployed Linux server with a known SSH host key."""

import argparse
import asyncio
from contextlib import AsyncExitStack, asynccontextmanager
import ipaddress
import json
import os
from pathlib import Path
import shlex
import sys
import tempfile
from types import SimpleNamespace
from uuid import uuid4

sys.path.insert(0, str(Path(__file__).resolve().parent))
from e2e import (Failure, LIMIT, LOOPBACK, PIPE, ROOT, Runtime, check, dialogue,
                 encode, observe, rpc, stop)
from peers import FORBIDDEN, local, pair, start


# Only Bash and the installed executables are required on the Linux side.
DRIVER = r"""
set -eu
umask 077
home=$(mktemp -d /tmp/nyoru-relay-test.XXXXXXXX)
worker= daemon=
cleanup() {
    if [ -n "$daemon" ]; then kill "$daemon" 2>/dev/null || true; fi
    if [ -n "$worker" ]; then kill "$worker" 2>/dev/null || true; fi
    wait || true
    rm -rf -- "$home"
}
trap cleanup EXIT
trap 'exit 1' HUP TERM INT
export NYORU_HOME="$home"
unset NYORU_TOKEN
cd /opt/nyoru
./nyoru-worker </dev/null >/dev/null & worker=$!
for i in {1..100}; do test -S "$home/worker.sock" && test -s "$home/owner.token" && break; sleep .05; done
./nyorud </dev/null >/dev/null & daemon=$!
for i in {1..100}; do test -S "$home/daemon.sock" && break; sleep .05; done
test -S "$home/daemon.sock"
while IFS= read -r -t 120 line; do
    printf '%s' "$line" | ./nyoru rpc --stdin || true
done
"""


@asynccontextmanager
async def linux(options, port):
    # The relay secret travels on the private SSH pipe, never in argv or logs.
    command = ('set -e; test -s /etc/nyoru/relay.token; '
               'printf "%s\\n" "$(cat /etc/nyoru/relay.token)"; '
               'exec runuser -u nyoru -- bash -c ' + shlex.quote(DRIVER))
    # Only the disposable SSH fixture is reverse forwarded. Both Workers
    # connect to the relay themselves. No root key enters either runtime.
    child = await asyncio.create_subprocess_exec(
        'ssh', '-T', '-o', 'BatchMode=yes', '-o', 'StrictHostKeyChecking=yes',
        '-o', 'IdentitiesOnly=yes', '-o', 'ExitOnForwardFailure=yes',
        '-o', 'ConnectTimeout=10', '-o', 'ForwardAgent=no',
        '-R', f'127.0.0.1:{port}:127.0.0.1:{port}', '-i', str(options.identity),
        '-p', str(options.ssh_port), '-l', 'root', str(options.server), command,
        stdin=PIPE, stdout=PIPE, limit=LIMIT)

    async def owner(body):
        child.stdin.write(encode(body) + b'\n')
        await child.stdin.drain()
        line = await child.stdout.readline()
        check(line.endswith(b'\n'), 'Linux driver disconnected')
        return json.loads(line)

    try:
        ticket = (await asyncio.wait_for(child.stdout.readline(), 15)).decode().strip()
        check(1 <= len(ticket) <= 256, 'Missing relay ticket')
        remote = SimpleNamespace(owner=owner)
        check(not await local(remote, 'hosts') and not await local(remote, 'sessions'),
              'Linux runtime is not empty')
        yield remote, ticket
    finally:
        await stop(child)
    check(child.returncode == 0, 'Linux driver cleanup failed')


async def exercise(w, l, fixture, route):
    for selected in (False, True):
        host = await local(w, 'add_host', host=LOOPBACK, port=fixture['port'],
                           name='selected' if selected else 'control',
                           username=fixture['username'], fingerprint=fixture['host_fingerprint'],
                           auth=dict(kind='key', pem=fixture['client_private_key']))
        target = host['id']
        await pair(w, l, target)
        await local(l, 'peer_listen', kind='sync', **route)
        if selected:
            # Reproduce the original gap between enabling receive and sending.
            await asyncio.sleep(14)
        receipt = await local(w, 'peer_send', host_id=target, version=1,
                              credential=selected, **route)
        info = await local(l, 'peer_info')
        check(info['last_sync'] == {'ok': True, 'data': receipt}, 'Receipt mismatch')
        hosts = {h['id']: h for h in await local(l, 'hosts')}
        check(hosts[target]['unlocked'] == selected and not hosts[target].get('keychain'),
              'Credential selection mismatch')
        if not selected:
            await local(l, 'open', host_id=target, denied={'CREDENTIAL_REQUIRED'})
            await local(w, 'peer_revoke')
            await local(l, 'peer_revoke')
            print('PASS  Profile-only sync kept the Linux credential locked')
    print('PASS  Selected fixture key arrived after a 14-second delay')
    grant = await local(l, 'grant', id='relay-test', label='relay-test',
                        mode='operate', host_ids=[target])
    await local(l, 'peer_listen', kind='rpc', agent_token=grant['token'], **route)

    async def remote(body):
        return await local(w, 'peer_rpc', request=body, **route)

    who = await rpc(remote, 'whoami')
    check(who['id'] == 'relay-test' and not who['local'] and not who['owner'], 'Wrong RPC identity')
    check([h['id'] for h in await rpc(remote, 'hosts')] == [target], 'Host scope mismatch')
    await rpc(remote, 'peer_info', denied=FORBIDDEN)
    opened = await rpc(remote, 'open', host_id=target)
    sid = opened['session_id']
    check(not await local(w, 'sessions'), 'SSH opened on the wrong device')
    identity = dialogue(await observe(remote, sid, 'PROMPT 1'), 1)
    dialogue(await observe(l.owner, sid, 'PROMPT 1'), 1, identity)
    for index, (answer, prompt) in enumerate([('first', 'PROMPT 2'), ('second', 'DONE ')], 2):
        await rpc(remote, 'input', session_id=sid, epoch=opened['epoch'], data=answer + '\r')
        dialogue(await observe(remote, sid, prompt), index, identity)
    print('PASS  Scoped relay RPC controlled one Linux SSH session, each answer counted once')
    await local(l, 'revoke', id='relay-test')
    await rpc(remote, 'whoami', denied=FORBIDDEN)
    await local(l, 'peer_revoke')
    await local(w, 'peer_revoke')
    check(not any(h['unlocked'] for h in await local(l, 'hosts')), 'Imported key still live')
    print('PASS  Agent revocation and unpair locked the imported credential')


async def run(options):
    suffix = '.exe' if os.name == 'nt' else ''
    binaries = {name: options.bin_dir.resolve() / (name + suffix)
                for name in ('nyoru', 'nyoru-worker', 'nyorud')}
    with tempfile.TemporaryDirectory(prefix='nyoru-public-') as temp:
        async with AsyncExitStack() as stack:
            w = Runtime(Path(temp).resolve(), binaries, stack)
            fixture = await w.fixture()
            await start(w)
            async with linux(options, fixture['port']) as (l, ticket):
                route = dict(relay_route=uuid4().hex, relay_token=ticket,
                             relay_addr=f'{options.server}:{options.relay_port}')
                await exercise(w, l, fixture, route)
    print('PASS  Temporary runtimes removed')


if __name__ == '__main__':
    parser = argparse.ArgumentParser()
    parser.add_argument('--bin-dir', type=Path, default=ROOT / 'target/debug')
    parser.add_argument('--server', type=ipaddress.IPv4Address, required=True)
    parser.add_argument('--identity', type=Path, required=True)
    parser.add_argument('--ssh-port', type=int, default=22)
    parser.add_argument('--relay-port', type=int, default=39463)
    try:
        asyncio.run(run(parser.parse_args()))
    except Failure as exc:
        sys.exit(f'FAIL  {exc}')
    except TimeoutError:
        sys.exit('FAIL  Timeout, no write was retried')
    except (OSError, ValueError):
        sys.exit('FAIL  Driver or transport failure')
