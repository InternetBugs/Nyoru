"""Opt-in relay test against a deployed Linux server with a known SSH host key."""

import argparse
import asyncio
from contextlib import AsyncExitStack, asynccontextmanager
from http.client import HTTPSConnection
import ipaddress
import json
import os
from pathlib import Path
import re
import shlex
import socket
import ssl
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
    if options.docker_lab:
        # Refuse the regular service and its persistent workspace.
        check(re.fullmatch(r'nyoru-check-[a-z0-9]+', options.docker_lab), 'Invalid test project')
        container = options.docker_lab + '-daemon-1'
        command = r"""
set -eu
cd /opt/nyoru
container=CONTAINER
mount=$(docker inspect --format '{{range .Mounts}}{{if eq .Destination "/var/lib/nyoru"}}{{.Source}}{{end}}{{end}}' "$container")
test "$mount" = /opt/nyoru/check-data
test ! -L check-data
test ! check-data -ef data
cat relay.token
while IFS= read -r line; do
    printf '%s' "$line" | docker exec -i "$container" nyoru rpc --stdin || true
done
""".replace('CONTAINER', container)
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
        if options.docker_lab and 'relay_addr' in body:
            # The Linux Worker and relay share this host's network namespace.
            body = dict(body, relay_addr=f'{LOOPBACK}:{options.relay_port}')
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


async def exercise(w, l, fixture, route, options):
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
        try:
            receipt = await local(w, 'peer_send', host_id=target, version=1,
                                  credential=selected, **route)
        except Failure:
            incoming = (await local(l, 'peer_info')).get('last_sync')
            if incoming and incoming.get('ok'):
                print('Receiver recorded a sync, inspect before continuing')
            elif incoming:
                print('Receiver rejected the sync')
            else:
                print('Receiver has no sync receipt')
            raise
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

    reverse_route = dict(route, relay_route=uuid4().hex)
    reverse_agent = await local(w, 'grant', id='reverse-test', label='reverse-test',
                                mode='observe', host_ids=[target])
    await local(w, 'peer_listen', kind='rpc', agent_token=reverse_agent['token'], **reverse_route)

    async def reverse(body):
        return await local(l, 'peer_rpc', request=body, **reverse_route)

    who, back = await asyncio.gather(rpc(remote, 'whoami'), rpc(reverse, 'whoami'))
    check(who['id'] == 'relay-test' and not who['local'] and not who['owner'], 'Wrong RPC identity')
    check(back['id'] == 'reverse-test' and back['role'] == 'observe', 'Wrong reverse identity')
    check([h['id'] for h in await rpc(reverse, 'hosts')] == [target], 'Reverse scope mismatch')
    await rpc(reverse, 'open', host_id=target, denied=FORBIDDEN)
    await local(w, 'revoke', id='reverse-test')
    await rpc(reverse, 'whoami', denied=FORBIDDEN)
    check([h['id'] for h in await rpc(remote, 'hosts')] == [target], 'Host scope mismatch')
    await rpc(remote, 'peer_info', denied=FORBIDDEN)
    print('PASS  Both peers initiated RPC concurrently, reverse access revoked independently')
    opened = await rpc(remote, 'open', host_id=target)
    sid = opened['session_id']
    check(not await local(w, 'sessions'), 'SSH opened on the wrong device')
    identity = dialogue(await observe(remote, sid, 'PROMPT 1'), 1)
    dialogue(await observe(l.owner, sid, 'PROMPT 1'), 1, identity)
    for index, (answer, prompt) in enumerate([('first', 'PROMPT 2'), ('second', 'DONE ')], 2):
        await rpc(remote, 'input', session_id=sid, epoch=opened['epoch'], data=answer + '\r')
        dialogue(await observe(remote, sid, prompt), index, identity)
    print('PASS  Scoped relay RPC controlled one Linux SSH session, each answer counted once')
    if options.docker_lab:
        await connector(options, l, target, remote)
    await local(l, 'revoke', id='relay-test')
    await rpc(remote, 'whoami', denied=FORBIDDEN)
    await local(l, 'peer_revoke')
    await local(w, 'peer_revoke')
    check(not any(h['unlocked'] for h in await local(l, 'hosts')), 'Imported key still live')
    print('PASS  Agent revocation and unpair locked the imported credential')


async def connector(options, node, target, remote):
    # Use one verified connection for the dialogue. Do not follow redirects or
    # resend a tool call after a lost reply.
    context = ssl.create_default_context(cafile=os.getenv('SSL_CERT_FILE'))
    check(socket.gethostbyname(options.connector_host) == str(options.server),
          'Connector DNS does not resolve to the test server')
    conn = HTTPSConnection(options.connector_host, timeout=10, context=context)
    grant = await local(node, 'grant', id='connector-test', label='connector-test',
                        mode='operate', host_ids=[target], ttl_seconds=300)

    def https(path, body, status):
        headers = {'Authorization': 'Bearer ' + grant['token'],
                   'Accept': 'application/json, text/event-stream', 'Content-Type': 'application/json'}
        conn.request('POST' if body else 'GET', path, encode(body) if body else None, headers)
        res = conn.getresponse()
        check(res.status == status, f'Connector {path} HTTP {res.status}')
        raw = res.read(LIMIT + 1)
        check(len(raw) <= LIMIT and grant['token'].encode() not in raw, 'Unsafe connector reply')
        return json.loads(raw) if raw else None

    async def api(path, body=None, status=200):
        try:
            return await asyncio.to_thread(https, path, body, status)
        except (OSError, ValueError) as exc:
            conn.close()
            raise Failure(f'Connector {path} {type(exc).__name__}, no write was retried') from None

    async def mcp(method, params, notify=False):
        msg = dict(jsonrpc='2.0', method=method, params=params)
        if notify:
            return await api('/mcp', msg, 202)
        msg['id'] = uuid4().hex
        reply = await api('/mcp', msg)
        check(reply.get('id') == msg['id'] and 'result' in reply, 'MCP exchange failed')
        return reply['result']

    async def cloud(body):
        args = body.copy()
        name = args.pop('op')
        result = await mcp('tools/call', dict(name=name, arguments=args))
        return json.loads(result['content'][0]['text'])

    try:
        check((await api('/v1/whoami'))['data']['id'] == grant['id'], 'Wrong cloud instance')
        check((await api('/v1/rpc', dict(op='grant'), 403))['code'] == 'FORBIDDEN', 'Unsafe gateway')
        result = await api('/v1/exec', dict(host_id=target, command='pwd', request_id=uuid4().hex))
        check(result['ok'] and result['data']['exit_code'] == 0
              and result['data']['stdout'].strip() == '/nyoru/fixture', 'HTTPS exec failed')
        await mcp('initialize', dict(protocolVersion='2025-11-25', capabilities={},
                                     clientInfo=dict(name='nyoru-check', version='1')))
        await mcp('notifications/initialized', {}, notify=True)
        tools = {t['name'] for t in (await mcp('tools/list', {}))['tools']}
        check({'open', 'observe', 'input', 'handoff'} <= tools and 'grant' not in tools, 'Wrong tools')
        opened = await rpc(cloud, 'open', host_id=target)
        sid, epoch = opened['session_id'], opened['epoch']
        identity = dialogue(await observe(cloud, sid, 'PROMPT 1'), 1)
        await rpc(cloud, 'input', session_id=sid, epoch=epoch, data='first\r')
        dialogue(await observe(cloud, sid, 'PROMPT 2'), 2, identity)
        offer = await rpc(cloud, 'handoff', session_id=sid, epoch=epoch, to='relay-test', note='Second prompt')
        await rpc(remote, 'claim', session_id=sid, epoch=offer['epoch'])
        view = await observe(remote, sid, 'PROMPT 2')
        dialogue(view, 2, identity)
        accepted = await rpc(remote, 'accept', session_id=sid, epoch=view['epoch'], seq=view['seq'])
        await rpc(cloud, 'input', session_id=sid, epoch=epoch, data='late\r', denied={'STALE_CONTROL'})
        await rpc(remote, 'input', session_id=sid, epoch=accepted['epoch'], data='second\r')
        dialogue(await observe(remote, sid, 'DONE '), 3, identity)
    finally:
        await local(node, 'revoke', id=grant['id'])
    await api('/v1/whoami', status=403)
    await api('/mcp', dict(jsonrpc='2.0', id=1, method='tools/list'), 403)
    conn.close()
    check((await rpc(remote, 'whoami'))['id'] == 'relay-test', 'Revocation affected paired agent')
    print('PASS  HTTPS exec, MCP SSH handoff to paired client, stale input and revoked access denied')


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
                await exercise(w, l, fixture, route, options)
    print('PASS  Driver stopped and local test runtime removed')


if __name__ == '__main__':
    parser = argparse.ArgumentParser()
    parser.add_argument('--bin-dir', type=Path, default=ROOT / 'target/debug')
    parser.add_argument('--server', type=ipaddress.IPv4Address, required=True)
    parser.add_argument('--identity', type=Path, required=True)
    parser.add_argument('--ssh-port', type=int, default=22)
    parser.add_argument('--relay-port', type=int, default=39463)
    parser.add_argument('--docker-lab', help='Isolated nyoru-check-* Compose project only')
    parser.add_argument('--connector-host', help='HTTPS hostname on the same server')
    options = parser.parse_args()
    if bool(options.docker_lab) != bool(options.connector_host):
        parser.error('Specify --docker-lab and --connector-host together')
    try:
        asyncio.run(run(options))
    except Failure as exc:
        sys.exit(f'FAIL  {exc}')
    except TimeoutError:
        sys.exit('FAIL  Timeout, no write was retried')
    except (OSError, ValueError):
        sys.exit('FAIL  Driver or transport failure')
