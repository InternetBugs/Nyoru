import { useEffect, useRef, useState } from 'react'
import { ArrowDownToLine, ArrowUpFromLine, Check, Link2, Radio, RefreshCw, Unlink } from 'lucide-react'
import { peerClient, type Identity, type PeerTransport, type Rpc, type Text } from './api'
import { CopyText, Dialog, IconButton, Spin, useRun, type Shared } from './ui'
import './pairing.css'

type PairingProps = Shared & { onConnect?: (target: PeerTransport) => Promise<void> }
type Invite = { workspace: string; sync: string; rpc: string }
type Receipt = { host_id: string; version: number; credential: boolean }
type SyncResult = { ok: true; data: Receipt } | { ok: false; code: string; message: string }
type Info = { initialized: false; paired: false } | {
  initialized: true; invite: Invite; sync_addr: string | null; rpc_addr: string | null
  last_sync: SyncResult | null; credential: boolean
} & ({ paired: true; host_id: string } | { paired: false; host_id: null })
type Paired = Extract<Info, { paired: true }>
type Role = 'send' | 'receive'
const loopback = '127.0.0.1:0'
const idPattern = /^[A-Za-z0-9_.-]{1,96}$/

function reveal(node: HTMLElement | null) {
  node?.scrollIntoView({ block: 'nearest' })
}

// Host ID is an exchange hint only. Only the worker's public certificate fields
// go into peer_pair, and neither side can opt the other into transferring a key.
function parseInvite(raw: string) {
  try {
    const parsed = JSON.parse(raw)
    const { workspace, sync, rpc, host_id } = parsed.invite ?? parsed
    if (typeof workspace !== 'string' || !idPattern.test(workspace) ||
        ![sync, rpc].every(v => typeof v === 'string' && v.length <= 5500 && /^[A-Za-z0-9+/]+={0,2}$/.test(v)) ||
        sync === rpc) return
    const host = parsed.host_id ?? host_id
    if (host != null && (typeof host !== 'string' || !idPattern.test(host))) return
    return { invite: { workspace, sync, rpc } as Invite, host: host as string | undefined }
  } catch { return }
}

function reason(code: string, t: Text) {
  switch (code) {
    case 'PEER_REPLAY': return t('这个版本已使用。请核对接收记录后使用更高的版本。', 'Version already used. Check the receipt before using a higher version.')
    case 'DUPLICATE_ID': case 'PEER_CONFLICT': return t('本机已有同 ID 的主机、凭据或授权，未覆盖。', 'A local host, credential or grant already uses this ID. Nothing was overwritten.')
    case 'PEER_TIMEOUT': return t('等待超时。请重新开启接收并核对地址。', 'Timed out. Start a new receiver and verify its address.')
    case 'PEER_LISTENING': return t('已有监听地址，请刷新查看。', 'Already listening. Refresh to see the address.')
    case 'PEER_ALREADY_PAIRED': return t('本机已创建邀请，请刷新状态。', 'An invitation already exists here. Refresh the status.')
    case 'PEER_UNPAIRED': return t('配对已失效，请刷新并重新配对。', 'Pairing no longer active. Refresh and pair again.')
    case 'PEER_FAILED': return t('连接失败，请核对地址、端口和两端的监听状态。', 'Connection failed. Verify the address, port and listener status.')
    case 'FORBIDDEN': return t('请求被拒绝，请核对双方的主机 ID、凭据许可和授权。', 'Request denied. Check both host IDs, credential permissions and grants.')
    case 'CREDENTIAL_REQUIRED': return t('请先解锁本机凭据。', 'Unlock the credential on this device first.')
    case 'INVALID_ARGUMENT': return t('请检查邀请、主机 ID 和私网地址格式。', 'Check the invitation, host ID and private address format.')
  }
}

function address(value: string, bind: boolean, t: Text) {
  const addr = value.trim()
  const parts = /^(\d{1,3}(?:\.\d{1,3}){3}|\[[\da-fA-F:.]+\]):(\d{1,5})$/.exec(addr)
  if (!parts || Number(parts[2]) > 65535 || (!bind && !Number(parts[2]))) {
    throw new Error(t('请输入 IP 和端口。只有本机监听可使用端口 0。', 'Enter an IP and port. Only local listeners accept port 0.'))
  }
  // Match the Worker's loopback, RFC 1918 and IPv6 unique-local address policy.
  let ip = ''
  try { ip = new URL('http://' + parts[1]).hostname } catch { /* Invalid IP literal. */ }
  const privateV4 = ip === parts[1] && /^(127|10|192\.168|172\.(1[6-9]|2\d|3[01]))\./.test(ip)
  if (!privateV4 && ip !== '[::1]' && !/^\[f[cd][0-9a-f]{2}:/.test(ip)) {
    throw new Error(t('仅支持回环地址、IPv4 私网或 IPv6 本地唯一地址。', 'Use a loopback, private IPv4 or unique-local IPv6 address.'))
  }
  return addr
}

function relayAddress(value: string, t: Text) {
  const addr = value.trim()
  const parts = /^(\d{1,3}(?:\.\d{1,3}){3}|\[[\da-fA-F:.]+\]):(\d{1,5})$/.exec(addr)
  if (!parts || Number(parts[2]) === 0 || Number(parts[2]) > 65535) {
    throw new Error(t('请输入 Relay 的 IP 和端口。', 'Enter the Relay IP address and port.'))
  }
  return addr
}

type RelayForm = { relay_addr: string; relay_route: string; relay_token: string }

function relayForm(value: RelayForm, t: Text): RelayForm {
  const relay_addr = relayAddress(value.relay_addr, t)
  const relay_route = value.relay_route.trim()
  const relay_token = value.relay_token.trim()
  if (!relay_route || /[\s\x00-\x1f]/.test(relay_route) || relay_route.length > 128 || !relay_token || relay_token.length > 256) {
    throw new Error(t('请填写有效的 Relay 路由和共享票据。', 'Enter a valid Relay route and shared ticket.'))
  }
  return { relay_addr, relay_route, relay_token }
}

function RelayFields({ t, value, update }: { t: Text; value: RelayForm; update: (next: RelayForm) => void }) {
  return <div className="stack">
    <label>{t('Relay 地址', 'Relay address')}
      <input autoComplete="off" value={value.relay_addr} placeholder="192.0.2.10:39463"
        onChange={e => update({ ...value, relay_addr: e.target.value })}/>
    </label>
    <label>{t('Relay 路由', 'Relay route')}
      <input autoComplete="off" value={value.relay_route} placeholder="nyoru-personal"
        onChange={e => update({ ...value, relay_route: e.target.value })}/>
    </label>
    <label>{t('Relay 共享票据', 'Relay shared ticket')}
      <input type="password" autoComplete="off" spellCheck={false} value={value.relay_token}
        onChange={e => update({ ...value, relay_token: e.target.value })}/>
    </label>
    <small>{t('两端使用相同地址、随机路由名和票据。监听期间本机后台会在内存中保留票据，撤销配对可停止监听。',
      'Use the same address, random route name and ticket on both devices. The Worker keeps the ticket in memory while listening. Unpair to stop listening.')}</small>
  </div>
}

function CopyField({ label, value, t }: { label: string; value: string; t: Text }) {
  return <div className="pair-copy">
    <div><small>{label}</small><code>{value}</code></div>
    <CopyText key={value} value={value} t={t}/>
  </div>
}

function Invitation({ invite, host, t }: { invite: Invite; host: string; t: Text }) {
  const value = JSON.stringify(host ? { ...invite, host_id: host } : invite)
  return <div className="pair-code">
    <div className="pair-line"><b>{t('本机邀请', 'Local invitation')}</b><CopyText key={value} value={value} t={t}/></div>
    <textarea readOnly aria-label={t('完整邀请', 'Full invitation')} value={value} rows={3}
      onFocus={e => e.target.select()} spellCheck={false}/>
  </div>
}

type Controls = { t: Text; busy: boolean; run: (fn: () => Promise<unknown>) => Promise<void>; call: Rpc }

function Setup({ t, call, hosts, info, update, busy, run }: Controls & Pick<Shared, 'hosts'> & {
  info: Extract<Info, { paired: false }>; update: (next: Info) => void
}) {
  const available = hosts.filter(h => h.id !== 'night-lab')
  const [role, setRole] = useState<Role>(available.length ? 'send' : 'receive')
  const [source, setSource] = useState(available[0]?.id ?? '')
  const [target, setTarget] = useState('')
  const [workspace, setWorkspace] = useState('')
  const [raw, setRaw] = useState('')
  const [verified, setVerified] = useState(false)
  const [credential, setCredential] = useState(false)
  const sender = role === 'send'
  const local = info.initialized ? info.invite : undefined
  const remote = parseInvite(raw)
  const host = sender ? source : remote?.host ?? target.trim()
  const room = local?.workspace ?? remote?.invite.workspace ?? workspace.trim()
  const issue = raw.trim() && !remote ? t('请粘贴完整的 JSON 邀请。', 'Paste the complete JSON invitation.')
    : remote && local && remote.invite.workspace !== local.workspace ? t('工作区不一致，请核对邀请。', 'The workspaces do not match. Check the invitation.')
    : remote && local && new Set([local.sync, local.rpc, remote.invite.sync, remote.invite.rpc]).size !== 4 ? t('请使用另一台设备的独立邀请。', 'Use a distinct invitation from the other device.')
    : remote?.host && remote.host !== host ? t('双方主机 ID 不一致。', 'The host IDs do not match.') : ''
  const hostReady = idPattern.test(host) && host !== 'night-lab' && (!sender || available.some(h => h.id === host))
  const resetConsent = () => { setVerified(false); setCredential(false) }
  useEffect(resetConsent, [local?.sync, local?.rpc])
  const peerInput = <label>{t('对端邀请', 'Peer invitation')}
    <textarea rows={3} spellCheck={false} autoComplete="off" maxLength={16000} value={raw}
      placeholder={t('粘贴对端的 JSON 邀请', 'Paste the peer’s JSON invitation')}
      onChange={e => { setRaw(e.target.value); resetConsent() }}/>
  </label>
  return <fieldset className="pair-form" disabled={busy}>
    <div className="segments">
      {(['send', 'receive'] as const).map(side => <button key={side} aria-pressed={role === side}
        onClick={() => { setRole(side); resetConsent() }}>
        {side === 'send' ? <><ArrowUpFromLine/>{t('我发送主机', 'Send a host')}</> : <><ArrowDownToLine/>{t('我接收主机', 'Receive a host')}</>}
      </button>)}
    </div>
    <p>{sender ? t('选一台本机已有的主机，把邀请发给接收端。对方应使用相同的工作区和主机 ID。',
      'Choose a local host. Share your invitation so the receiver uses the same workspace and host ID.') :
      t('粘贴发送端的邀请以复用工作区和主机 ID。接收前无需新建主机。',
        'Paste the sender’s invitation to reuse its workspace and host ID. No local host is needed.')}</p>
    {(!sender || (!local && raw)) && peerInput}
    {sender ? available.length ? <label>{t('本机主机', 'Local host')}
      <select value={source} onChange={e => { setSource(e.target.value); resetConsent() }}>
        {available.map(h => <option key={h.id} value={h.id}>{h.name} · {h.id}</option>)}
      </select>
    </label> : <p className="amber">{t('请先添加要发送的主机，或切换到接收。', 'Add a host to send, or switch to Receive.')}</p> :
      <label>{t('发送端的主机 ID', 'Sender’s host ID')}
        <input value={remote?.host ?? target} readOnly={!!remote?.host} maxLength={96} autoComplete="off"
          onChange={e => { setTarget(e.target.value); resetConsent() }}/>
      </label>}
    {sender && host && <CopyField t={t} label={t('主机 ID', 'Host ID')} value={host}/>}
    {local ? <>
      <CopyField label={t('工作区 ID', 'Workspace ID')} value={room} t={t}/>
      <Invitation invite={local} host={hostReady ? host : ''} t={t}/>
      {!sender && <small>{t('请把本机邀请发回发送端，双方分别确认配对。', 'Send this invitation back to the sender. Confirm pairing on both devices.')}</small>}
      {sender && peerInput}
    </> : <label>{t('工作区 ID', 'Workspace ID')}
      <input value={remote?.invite.workspace ?? workspace} readOnly={!!remote} maxLength={96}
        placeholder={sender ? t('留空自动创建，或填入双方约定的 ID', 'Leave blank to generate or enter an agreed ID') : t('自动从邀请读取，也可以手填', 'From the invitation or enter manually')}
        onChange={e => setWorkspace(e.target.value)} autoComplete="off"/>
    </label>}
    {issue && <p className="error" role="alert">{issue}</p>}
    {(room && !idPattern.test(room) || host && !hostReady) && <small className="amber">{t('请检查 ID。仅支持 1–96 个英文字母、数字、点、横线和下划线。', 'Check the ID. Use 1–96 letters, digits, dots, hyphens or underscores.')}</small>}
    {!local ? <button className="primary" disabled={!hostReady || !!issue || (room ? !idPattern.test(room) : !sender)}
      onClick={() => run(async () => {
        update(await call<Info>('peer_init', { workspace: room || 'nyoru-' + crypto.randomUUID() }))
      })}><Link2/>{t('创建本机邀请', 'Create local invitation')}</button> : <>
      <label className="check"><input type="checkbox" checked={verified} disabled={!remote || !!issue || !hostReady}
        onChange={e => setVerified(e.target.checked)}/>{t('已通过独立可信渠道核对双方完整邀请和主机 ID。',
          'I verified both complete invitations and the host ID over a separate trusted channel.')}</label>
      <label className="check"><input type="checkbox" checked={credential} onChange={e => setCredential(e.target.checked)}/>
        {t('允许此主机传输凭据。双方均需允许，发送时还要再次确认。',
          'Allow credentials for this host. Both devices must allow this and the sender must confirm again.')}</label>
      <button className="primary" disabled={!verified || !remote || !!issue || !hostReady} onClick={() => run(async () => {
        if (remote) update(await call<Info>('peer_pair', { invite: remote.invite, host_id: host, credential }))
      })}><Link2/>{t('确认本端配对', 'Pair this device')}</button>
    </>}
  </fieldset>
}

function Result({ t, sent, result }: { t: Text; sent?: boolean; result: SyncResult }) {
  if (!result.ok) return <p className="error" role="alert">
    {reason(result.code, t) ?? t(result.message || '接收失败。', 'Receive failed.')} · {result.code}
  </p>
  const { host_id, version, credential } = result.data
  return <div className="pair-receipt" role="status">
    <b className="mint"><Check size={15}/>{sent ? t('对端已确认接收', 'Receipt confirmed by peer') : t('已导入本机', 'Imported here')}</b>
    <code>{host_id} · v{version}</code>
    <small>{credential ? t('凭据已传输，仅保存在接收端内存。', 'Credential transferred to receiver memory only.') :
      t('仅传输了主机资料。', 'Host profile only.')}</small>
  </div>
}

function Channels({ info, t, call, run, busy, hosts, refresh, update, onConnect }: Controls &
  Pick<PairingProps, 'hosts' | 'refresh' | 'onConnect'> & { info: Paired; update: (next: Info) => void }) {
  const host = hosts.find(h => h.id === info.host_id)
  const [tab, select] = useState<Role | 'rpc'>(info.sync_addr || info.last_sync || !host ? 'receive' : 'send')
  const [syncBind, setSyncBind] = useState(loopback)
  const [rpcBind, setRpcBind] = useState(loopback)
  const [destination, setDestination] = useState('')
  const [rpcAddress, setRpcAddress] = useState('')
  const [useRelay, setUseRelay] = useState(false)
  const [relay, setRelay] = useState<RelayForm>({ relay_addr: '', relay_route: '', relay_token: '' })
  const [remoteAgent, setRemoteAgent] = useState<string>()
  const [token, setToken] = useState('')
  const [version, setVersion] = useState('1')
  const [credential, setCredential] = useState(false)
  const [sent, setSent] = useState<Receipt>()
  const withKey = !!host?.unlocked && info.credential
  const validVersion = /^[1-9]\d*$/.test(version) && Number.isSafeInteger(Number(version))
  const bindHint = t('同机测试用 127.0.0.1:0。跨设备请填本机私网或 VPN 地址，防火墙仅放行对端。',
    'Use 127.0.0.1:0 for local testing. Across devices, bind a private or VPN IP and allow only the peer through the firewall.')

  useEffect(() => {
    if (!withKey || tab !== 'send') setCredential(false)
    if (tab !== 'rpc') setToken('')
  }, [tab, withKey])

  function connect() {
    return run(async () => {
      const target = useRelay ? relayForm(relay, t) : address(rpcAddress, false, t)
      if (onConnect) return onConnect(target)
      setRemoteAgent(undefined)
      const agent = await peerClient(call, target)<Identity>('whoami')
      if (agent.local || agent.owner) throw new Error(t('对端必须是受限 Agent。', 'Expected a restricted remote Agent.'))
      setRemoteAgent(agent.id)
    })
  }

  function listen(kind: 'sync' | 'rpc') {
    return run(async () => {
      const transport = useRelay ? relayForm(relay, t) : { bind: address(kind === 'rpc' ? rpcBind : syncBind, true, t) }
      const args = kind === 'rpc' ? { kind, ...transport, agent_token: token.trim() } : { kind, ...transport }
      setToken('')
      const { addr } = await call<{ addr: string }>('peer_listen', args)
      update(kind === 'rpc' ? { ...info, rpc_addr: addr } : { ...info, sync_addr: addr, last_sync: null })
    })
  }

  function send() {
    return run(async () => {
      const transport = useRelay ? relayForm(relay, t) : { addr: address(destination, false, t) }
      setSent(undefined)
      setCredential(false)
      const receipt = await call<Receipt>('peer_send', {
        ...transport, host_id: info.host_id, version: Number(version), credential: withKey && credential,
      })
      setSent(receipt)
      setDestination('')
      update(await call<Info>('peer_info'))
      await refresh()
    })
  }

  return <fieldset disabled={busy} className="pair-form">
    <div className="pair-scope">
      <b>{host?.name ?? t('待导入的主机', 'Host to import')}</b>
      <small>{info.credential ? t('本端已允许凭据传输', 'Credentials permitted here') : t('仅主机资料', 'Profile only')}</small>
      <CopyField t={t} label={t('主机 ID', 'Host ID')} value={info.host_id}/>
      <details><summary>{t('工作区和本机邀请', 'Workspace and local invitation')}</summary>
        <CopyField label={t('工作区 ID', 'Workspace ID')} value={info.invite.workspace} t={t}/>
        <Invitation invite={info.invite} host={info.host_id} t={t}/>
      </details>
    </div>
    <div className="segments">
      <button aria-pressed={tab === 'receive'} onClick={() => select('receive')}><ArrowDownToLine/>{t('接收', 'Receive')}</button>
      <button aria-pressed={tab === 'send'} onClick={() => select('send')}><ArrowUpFromLine/>{t('发送', 'Send')}</button>
      <button aria-pressed={tab === 'rpc'} onClick={() => select('rpc')}><Radio/>RPC</button>
    </div>
    <label className="check"><input type="checkbox" checked={useRelay} onChange={e => setUseRelay(e.target.checked)}/>
      {t('使用显式 Relay 中继', 'Use explicit Relay')}</label>
    {useRelay && <RelayFields t={t} value={relay} update={setRelay}/>}
    {tab === 'receive' && <>
      {info.sync_addr ? <>
        <CopyField label={t('本机接收地址', 'Local receive address')} value={info.sync_addr} t={t}/>
        <p className="pair-line" role="status"><Spin/>{info.last_sync ? t('正在结束本次接收…', 'Finishing this transfer…') : t('将此地址交给发送端。等待一次传输，最多 120 秒。',
          'Give this address to the sender. Waiting up to 120 seconds for one transfer.')}</p>
      </> : <>
        {!useRelay && <><label>{t('本机接收监听地址', 'Local receive bind address')}
          <input autoComplete="off" value={syncBind} onChange={e => setSyncBind(e.target.value)} placeholder={loopback}/>
        </label>
        <small>{bindHint}</small></>}
        {host && <p className="amber">{t('本机已有此主机 ID，再次接收不会覆盖已有资料。', 'This host ID already exists here. Imports cannot overwrite it.')}</p>}
        <button className="primary" disabled={!useRelay && !syncBind.trim()} onClick={() => listen('sync')}><Radio/>{t('开始接收一次', 'Receive one transfer')}</button>
      </>}
    </>}
    {tab === 'send' && <>
      {!host && <p className="amber">{t('本机没有此主机，请先接收。', 'Receive this host before sending it from here.')}</p>}
      <div className="pair-send">
        {!useRelay && <label>{t('对端接收地址', 'Peer receive address')}
          <input value={destination} placeholder="192.168.1.20:49152" autoComplete="off"
            onChange={e => { setDestination(e.target.value); setCredential(false); setSent(undefined) }}/>
        </label>}
        <label>{t('版本号', 'Version')}<input inputMode="numeric" value={version} maxLength={16}
          onChange={e => { setVersion(e.target.value); setCredential(false); setSent(undefined) }}/></label>
      </div>
      <small className={validVersion ? '' : 'amber'}>{t('版本号须为递增正整数。失败的导入也可能占用版本号。',
        'Use increasing positive integers. A failed import can also consume a version.')}</small>
      <label className="check"><input type="checkbox" disabled={!withKey} checked={withKey && credential}
        onChange={e => setCredential(e.target.checked)}/>{t('本次发送已解锁凭据，仅存入对端内存。',
          'Include the unlocked credential in this transfer, in peer memory only.')}</label>
      {!withKey && <small>{!info.credential ? t('配对时未允许传输凭据。', 'Credential transfer was not enabled at pairing.') :
        t('发送凭据前请先在本机解锁。', 'Unlock the local credential before sending it.')}</small>}
      <button className="primary" disabled={!host || (!useRelay && !destination.trim()) || !validVersion} onClick={send}>
        <ArrowUpFromLine/>{withKey && credential ? t('发送主机和凭据', 'Send host and credential') : t('仅发送主机资料', 'Send profile only')}
      </button>
      {sent && <div ref={reveal}><Result sent t={t} result={{ ok: true, data: sent }}/></div>}
    </>}
    {tab === 'rpc' && <>
      {!useRelay && <label>{t('对端 RPC 地址', 'Peer RPC address')}
        <input autoComplete="off" placeholder="192.168.1.20:49153" value={rpcAddress}
          onChange={e => { setRpcAddress(e.target.value); setRemoteAgent(undefined) }}/>
      </label>}
      <button className="primary" disabled={!useRelay && !rpcAddress.trim()} onClick={connect}>
        <Link2/>{onConnect ? t('连接对端 RPC', 'Connect to peer RPC') : t('测试 RPC 连接', 'Test RPC connection')}
      </button>
      {!onConnect && remoteAgent && <p className="mint" role="status">{t('连接成功，对端 Agent 为 ', 'Connected as remote Agent ')}{remoteAgent}</p>}
      {info.rpc_addr ? <CopyField label={t('本机 RPC 监听地址', 'Local RPC listener')} value={info.rpc_addr} t={t}/> : <>
        <h3>{t('在本机提供 RPC 访问', 'Offer RPC access on this device')}</h3>
        <p>{t('在「访问与授权」创建仅限此主机的只读或操作 Agent。令牌只填在本机，不要交给对端。',
          'In Access & permissions, grant a read-only or operating Agent access to this host alone. Keep its token on this device.')}</p>
        {!host && <p className="amber">{t('请先接收此主机再开启监听。', 'Receive this host before starting the listener.')}</p>}
        {!useRelay && <><label>{t('本机 RPC 监听地址', 'Local RPC bind address')}
          <input autoComplete="off" value={rpcBind} placeholder={loopback} onChange={e => setRpcBind(e.target.value)}/>
        </label>
        <small>{bindHint}</small></>}
        <label>{t('本机单主机 Agent 令牌', 'Local single-host Agent token')}
          <input type="password" autoComplete="off" spellCheck={false} maxLength={64} value={token} onChange={e => setToken(e.target.value)}/>
        </label>
        <button disabled={!host || (!useRelay && !rpcBind.trim()) || !token.trim()} onClick={() => listen('rpc')}><Radio/>{t('启动 RPC 监听', 'Start RPC listener')}</button>
      </>}
    </>}
    {info.last_sync && <div aria-live="polite"><h3>{t('最近一次接收', 'Last received transfer')}</h3><Result t={t} result={info.last_sync}/></div>}
  </fieldset>
}

export function Pairing(p: PairingProps) {
  const { call, close, refresh, me, t } = p
  const permitted = me.local && me.owner && !me.demo
  const [info, setInfo] = useState<Info>()
  const [confirm, setConfirm] = useState(false)
  const [pollFailed, setPollFailed] = useState(false)
  const revision = useRef(0)
  const { run: execute, error, busy } = useRun(t)
  const listening = info?.initialized && info.sync_addr

  function update(next: Info) {
    revision.current++
    setInfo(next)
    setConfirm(false)
    setPollFailed(false)
  }

  function run(action: () => Promise<unknown>) {
    return execute(async () => {
      revision.current++
      try { await action() } catch (e) {
        const code = e && typeof e === 'object' && 'code' in e ? String(e.code) : ''
        const message = reason(code, t)
        if (message) throw new Error(message)
        throw e
      }
    })
  }

  async function reload() {
    update(await call<Info>('peer_info'))
    await refresh()
  }

  useEffect(() => {
    if (permitted) void run(async () => update(await call<Info>('peer_info')))
  }, [permitted, call])

  // Only poll during the one-shot receive. Never repeat a send, bind or revoke.
  useEffect(() => {
    if (!permitted || !listening || busy) return
    let stopped = false
    let timer: number
    async function poll() {
      const stamp = revision.current
      try {
        const next = await call<Info>('peer_info')
        if (!stopped && stamp === revision.current) {
          setPollFailed(false)
          if (!next.initialized || next.sync_addr !== listening) {
            update(next)
            const latest = revision.current
            try { await refresh() } catch {
              if (latest === revision.current) setPollFailed(true)
            }
            return
          }
          // The Worker can publish the receipt just before closing the listener.
          if (next.last_sync) setInfo(next)
        }
      } catch {
        if (!stopped && stamp === revision.current) setPollFailed(true)
      }
      if (!stopped) timer = window.setTimeout(poll, 1500)
    }
    timer = window.setTimeout(poll, 1200)
    return () => { stopped = true; window.clearTimeout(timer) }
  }, [busy, call, listening, permitted, refresh])

  const controls = { t, busy, run, call, update, hosts: p.hosts }
  return <Dialog t={t} close={() => !busy && close()} title={t('设备配对', 'Pair devices')}>
    <div className="stack pair-pane">
      {!permitted ? <p>{t('请在非演示工作区使用本机所有者身份配对。', 'Pair as the local owner outside demo mode.')}</p> : <>
        <div className="pair-line">
          <b className={info?.paired ? 'mint' : ''}>{info?.paired ? t('本机已配对', 'Paired locally') :
            info?.initialized ? t('交换并核对邀请', 'Exchange and verify invitations') : t('手动配对', 'Manual pairing')}</b>
          {busy ? <Spin/> : <IconButton label={t('刷新配对状态', 'Refresh pairing status')} icon={RefreshCw} onClick={() => run(reload)}/>}
        </div>
        {info && (info.paired ? <Channels {...controls} key={info.invite.sync} info={info} refresh={refresh} onConnect={p.onConnect}/> :
          <Setup {...controls} info={info}/>)}
        {pollFailed && <p className="amber" role="status">{t('暂时无法刷新，请手动核对接收状态。', 'Refresh unavailable. Check receive status manually.')}</p>}
        {error && <div ref={reveal}>{error}</div>}
        {info?.initialized && <div className="pair-revoke">
          {confirm ? <>
            <p>{t('将停止本机的同步与 RPC，清除配对导入的内存凭据，保留主机资料。对端需要另行撤销。',
              'Stops local sync and RPC and clears credentials imported by this pairing. Host profiles remain. Revoke separately on the peer.')}</p>
            <footer ref={reveal}>
              <button autoFocus disabled={busy} onClick={() => setConfirm(false)}>{t('取消', 'Cancel')}</button>
              <button className="danger" disabled={busy} onClick={() => run(async () => {
                await call('peer_revoke')
                update({ initialized: false, paired: false })
                await refresh()
              })}>{t('确认撤销', 'Confirm revocation')}</button>
            </footer>
          </> : <div className="pair-line">
            <small>{t('Worker 重启后需重新配对。', 'Pair again after a Worker restart.')}</small>
            <button disabled={busy} onClick={() => setConfirm(true)}><Unlink/>{info.paired ? t('撤销配对', 'Revoke pairing') : t('撤销邀请', 'Revoke invitation')}</button>
          </div>}
        </div>}
      </>}
    </div>
  </Dialog>
}
