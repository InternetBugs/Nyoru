"""Owner commands for the headless Compose installation. Run in a private SSH terminal."""

import argparse
from datetime import datetime, timezone
from getpass import getpass
import json
from pathlib import Path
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


def pair(args):
    if args.address:
        # Keep the published endpoint available after the invitation expires.
        rpc('circle_settings', addresses=args.address, automatic=False)
        command = ['docker', 'compose', 'exec', 'daemon', 'nyoru', 'pair']
        if args.admin:
            command.append('--admin')
        raise SystemExit(subprocess.run(command, cwd=ROOT).returncode)
    link = getpass('粘贴另一台设备的邀请链接 ')
    card = rpc('circle_prepare', link=link.strip())['device']
    print('邀请设备', card['name'], card['system'])
    if input('连接并核对安全码？[y/N] ').strip().lower() != 'y':
        return
    pending = rpc('circle_join', link=link.strip())['pending']
    print('安全码', pending['code'])
    print('加入后会双向同步所有主机和可迁移凭据。')
    if input('确认两端安全码相同并加入？[y/N] ').strip().lower() != 'y':
        rpc('circle_cancel')
        return
    rpc('circle_confirm', attempt=pending['attempt'], code=pending['code'], admin=args.admin, manage_here=False)
    print('本机已确认。双方确认后，运行 status 查看设备。')


def main():
    parser = argparse.ArgumentParser(description='Nyoru 无头服务器管理')
    commands = parser.add_subparsers(dest='action', required=True)
    commands.add_parser('status', help='查看设备和主机状态')
    invite = commands.add_parser('pair', help='打开邀请，指定地址时生成邀请')
    invite.add_argument('--address', action='append', help='公布可达的主机名或 IP 和端口，可重复')
    invite.add_argument('--admin', action='store_true', help='作为审批端时同时授予对方管理权限')
    commands.add_parser('unlock', help='解锁指定主机').add_argument('host')
    commands.add_parser('revoke', help='撤销一个实例').add_argument('instance')
    grant = commands.add_parser('grant', help='签发云端连接器令牌')
    grant.add_argument('instance', help='新实例 ID，撤销后换新 ID')
    grant.add_argument('--host', required=True, action='append', help='允许使用的主机 ID，可重复')
    grant.add_argument('--mode', choices=['observe', 'operate', 'approve'], default='observe')
    grant.add_argument('--hours', type=int, default=1)
    public = commands.add_parser('public-status', help='配置匿名 HTTPS 状态页')
    public_sub = public.add_subparsers(dest='public_action', required=True)
    public_sub.add_parser('get', help='查看公网状态设置')
    public_set = public_sub.add_parser('set', help='保存公网状态设置')
    public_mode = public_set.add_mutually_exclusive_group(required=True)
    public_mode.add_argument('--enable', action='store_true', help='开启匿名状态页')
    public_mode.add_argument('--disable', action='store_true', help='关闭匿名状态页')
    public_set.add_argument('--host', action='append', metavar='ID=别名', help='指定主机和公开别名，可重复')
    public_set.add_argument('--interval', type=int, help='后台采样间隔，15 到 3600 秒')
    args = parser.parse_args()
    if args.action == 'status':
        for device in rpc('device_status')['devices']:
            print(device['name'], '在线' if device['online'] else '离线',
                  '管理员' if device['admin'] else '成员', device['id'])
        for host in rpc('hosts'):
            print(host['id'], json.dumps(host['name']), '已解锁' if host['unlocked'] else '已锁定')
        return
    if args.action == 'public-status':
        current = rpc('public_status_get')
        if args.public_action == 'get':
            print(json.dumps(current, ensure_ascii=False, indent=2))
            return
        selected = current['hosts']
        if args.host is not None:
            selected = []
            for entry in args.host:
                host_id, _, label = entry.partition('=')
                if not host_id or not label.strip():
                    parser.error('请使用 --host "主机ID=公开别名" 指定主机。')
                selected.append({'host_id': host_id, 'label': label.strip()})
        if args.enable and not selected:
            parser.error('首次开启请用 --host "主机ID=公开别名" 选择主机。')
        interval = current['interval_seconds'] if args.interval is None else args.interval
        if not 15 <= interval <= 3600:
            parser.error('采样间隔为 15 到 3600 秒。')
        result = rpc('public_status_set', enabled=args.enable,
                     interval_seconds=interval, hosts=selected)
        print(json.dumps(result, ensure_ascii=False, indent=2))
        return
    if not sys.stdin.isatty() or not sys.stdout.isatty():
        raise SystemExit('请用 ssh -t 在私有终端执行。')
    if args.action == 'pair':
        return pair(args)
    if args.action == 'revoke':
        rpc('revoke', id=args.instance)
        print('已撤销', args.instance)
        return
    if args.action == 'unlock':
        rpc('unlock', host_id=args.host, vault_passphrase=getpass('保管口令 '))
        print('已解锁', args.host)
        return
    if not 1 <= args.hours <= 720:
        parser.error('有效期为 1 到 720 小时。')
    result = rpc('grant', id=args.instance, label=args.instance, host_ids=args.host,
                 mode=args.mode, ttl_seconds=args.hours * 3600)
    print('实例', result['id'], '主机', args.host, args.mode, '到期',
          datetime.fromtimestamp(result['expires'], timezone.utc).isoformat())
    print('仅复制到连接器的 Bearer 凭据栏')
    print(result['token'])


if __name__ == '__main__':
    main()
