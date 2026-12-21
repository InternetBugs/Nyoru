"""Owner commands for the headless Compose installation. Run in a private SSH terminal."""

import argparse
from datetime import datetime, timezone
from getpass import getpass
import json
from pathlib import Path
import re
import subprocess
import sys
from uuid import uuid4


ROOT = Path(__file__).resolve().parent


def rpc(op, **fields):
    request_id = uuid4().hex
    body = dict(op=op, request_id=request_id, **fields)
    result = subprocess.run(
        ['docker', 'compose', 'exec', '-T', 'daemon', 'nyoru', 'rpc', '--stdin'],
        cwd=ROOT, input=json.dumps(body).encode(), stdout=subprocess.PIPE,
    )
    try:
        reply = json.loads(result.stdout)
    except ValueError:
        reply = {}
    if reply.get('ok') is True and result.returncode == 0:
        return reply['data']
    code = reply.get('code', 'RESULT_UNKNOWN')
    if code == 'RESULT_UNKNOWN':
        raise SystemExit(f'{op} 结果未知，请先查询 nyoru operation {request_id}，不要重发。')
    raise SystemExit(f'{op} 失败，错误码 {code}，请求编号 {request_id}')


def pair(info, credential):
    if info['paired']:
        raise SystemExit('已有配对，请用 status 查看。')
    try:
        data = json.loads(input('粘贴桌面的本机邀请 JSON，需含主机 ID\n'))
        invite, host = data['invite'], data['host_id']
        device, workspace = invite['device'], invite['workspace']
        if not (re.fullmatch('[a-f0-9]{64}', device) and re.fullmatch(r'[\w.-]{1,96}', host, re.ASCII)
                and re.fullmatch(r'[\w.-]{1,96}', workspace, re.ASCII)):
            raise ValueError
    except (ValueError, KeyError, TypeError):
        raise SystemExit('请在桌面选定一台主机后重新复制完整邀请。')
    if not info['initialized']:
        info = rpc('peer_init', workspace=workspace)
    if info['invite']['workspace'] != workspace:
        raise SystemExit('工作区 ID 不一致。')
    print('本机设备', info['invite']['device'])
    print('桌面设备', device)
    print('主机 ID', host, '允许选定凭据同步' if credential else '仅同步资料')
    print('复制以下一行到桌面的「对端邀请 JSON」')
    print(json.dumps(dict(invite=info['invite'], host_id=host), separators=(',', ':')))
    if input('核对两端设备 ID 后，输入桌面设备 ID 末 8 位确认\n').strip() != device[-8:]:
        raise SystemExit('未确认配对。')
    rpc('peer_pair', invite=invite, host_id=host, credential=credential)
    print('服务器已确认配对。请在桌面确认后运行 receive。')


def relay(route):
    return dict(relay_addr='127.0.0.1:39463', relay_route=route,
                relay_token=(ROOT / 'relay.token').read_text().strip())


def main():
    parser = argparse.ArgumentParser(description='Nyoru 无头服务器管理')
    commands = parser.add_subparsers(dest='action', required=True)
    commands.add_parser('status', help='查看配对与主机状态')
    commands.add_parser('pair', help='与桌面交换邀请').add_argument(
        '--credential', action='store_true', help='允许同步选中主机的 SSH 凭据')
    commands.add_parser('receive', help='开启一次资料接收')
    commands.add_parser('unlock', help='解锁从桌面密封发送的凭据')
    commands.add_parser('check', help='反向核对桌面身份').add_argument('route')
    commands.add_parser('revoke', help='撤销一个实例').add_argument('instance')
    for action, desc in [('listen', '让桌面连接服务器终端'), ('grant', '签发云端连接器令牌')]:
        cmd = commands.add_parser(action, help=desc)
        cmd.add_argument('instance', help='新实例 ID，撤销后换新 ID')
        cmd.add_argument('--mode', choices=['observe', 'operate'], default='observe')
        cmd.add_argument('--hours', type=int, default=1)
    args = parser.parse_args()
    if args.action == 'status':
        info = rpc('peer_info')
        info.pop('invite', None)
        print(json.dumps(info, ensure_ascii=False))
        for host in rpc('hosts'):
            print(host['id'], json.dumps(host['name']), '已解锁' if host['unlocked'] else '已锁定')
        return
    if not sys.stdin.isatty() or not sys.stdout.isatty():
        raise SystemExit('请用 ssh -t 在私有终端执行。')
    if args.action == 'revoke':
        rpc('revoke', id=args.instance)
        print('已撤销', args.instance)
        return
    info = rpc('peer_info')
    if args.action == 'pair':
        return pair(info, args.credential)
    if not info['paired']:
        raise SystemExit('请先用 pair 与桌面配对。')
    host = info['host_id']
    if args.action == 'unlock':
        rpc('unlock', host_id=host, vault_passphrase=getpass('密封时设置的保管口令 '))
        print('已解锁', host)
        return
    if args.action == 'check':
        result = rpc('peer_rpc', request={'op': 'whoami'}, **relay(args.route))
        if not result['ok']:
            raise SystemExit(result['code'])
        print('桌面实例', result['data']['id'], result['data']['role'])
        return
    if args.action in ('receive', 'listen') and info['sync_addr' if args.action == 'receive' else 'rpc_addr']:
        raise SystemExit('已在监听。请用 status 查看。')
    if args.action in ('grant', 'listen'):
        if not 1 <= args.hours <= 720:
            parser.error('有效期为 1 到 720 小时。')
        grant = rpc('grant', id=args.instance, label=args.instance, host_ids=[host],
                    mode=args.mode, ttl_seconds=args.hours * 3600)
        print('实例', grant['id'], '主机', host, args.mode, '到期', datetime.fromtimestamp(
            grant['expires'], timezone.utc).isoformat())
        if args.action == 'grant':
            print('仅复制到连接器的 Bearer 凭据栏')
            print(grant['token'])
            return
    route = relay(uuid4().hex)
    if args.action == 'listen':
        try:
            rpc('peer_listen', kind='rpc', agent_token=grant['token'], **route)
        except SystemExit:
            rpc('revoke', id=grant['id'])
            raise
    else:
        rpc('peer_listen', kind='sync', **route)
        print('请在 120 秒内从桌面发送资料。')
    print('中继路由', route['relay_route'])
    print('中继票据', route['relay_token'])


if __name__ == '__main__':
    main()
