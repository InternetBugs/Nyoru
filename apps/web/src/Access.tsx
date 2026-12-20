import {useCallback, useEffect, useState} from 'react'
import { ArrowRight, Bot, Check, Globe, KeyRound, ListChecks, Plus, Puzzle, ShieldCheck, Trash2 } from 'lucide-react'
import {alive, describe, Fault, timeOf, who, type Activity, type Extension, type ExtensionAdd, type ExtensionList, type Host, type Memory, type Session} from './api'
import {RecoverySection} from './Recovery'
import {CopyText, Dialog, IconButton, Spin, eventName, useRun, type Shared} from './ui'

type Issued={id:string;token:string;expires:number}
type Web={url:string|null}
type Pending={request_id:string;agent:string;op:string;host_id?:string|null;session_id?:string|null;created:number;expires:number;request:Record<string,unknown>}
const approvalOpName=(op:string,t:Shared['t'])=>(({input:t('按键输入','Keystrokes'),exec:t('执行命令','Run command'),remember:t('写入笔记','Write note'),file_write:t('写入文件','Write file')}) as Record<string,string>)[op]||op
function approvalSummary(x:Pending){
  const r=x.request||{}
  const field=(k:string)=>typeof r[k]==='string'?r[k] as string:''
  if(x.op==='input')return field('data')
  if(x.op==='exec')return field('command')
  if(x.op==='remember')return field('text')
  if(x.op==='file_write'){const bytes=Math.floor(field('data').length*3/4);return field('path')+(bytes?` · ≈${bytes} B`:'')}
  try{return JSON.stringify(r).slice(0,140)}catch{return ''}
}
const approvalTarget=(x:Pending,hosts:Host[],t:Shared['t'])=>x.host_id?hosts.find(h=>h.id===x.host_id)?.name||x.host_id:x.session_id?'#'+x.session_id.slice(0,8):t('工作区','Workspace')
function approvalFault(e:unknown,t:Shared['t']){
  if(e instanceof Fault){
    if(e.code==='APPROVAL_STALE')return t('这条请求已失效：授权或目标已变化，未执行。','This request went stale: its grant or target changed. Nothing was executed.')
    if(e.code==='APPROVAL_EXPIRED')return t('这条请求已过期，未执行。','This request expired. Nothing was executed.')
    if(e.code==='NOT_FOUND')return t('这条请求已被处理或清理。','This request was already handled or removed.')
  }
  return describe(e,t)
}
export function Access(p:Shared) {
  const {me,call,agents,hosts,refresh,close,t}=p
  const [tab,show]=useState<'agents'|'grant'|'web'>('agents')
  const [issued,set]=useState<Issued>()
  const [confirm,choose]=useState('')
  const [mode,selectMode]=useState('observe')
  const [web,site]=useState<Web>()
  const [pending,setPending]=useState<Pending[]>([])
  const [notice,setNotice]=useState('')
  const {run,error,busy}=useRun(t)
  useEffect(()=>{if(tab==='web')void run(async()=>site(await call<Web>('web_status')))},[tab])
  const loadPending=useCallback(async()=>{setPending((await call<{items:Pending[]}>('approval_list')).items)},[call])
  // 审批队列只在面板打开期间轮询，关闭（卸载）即停；错误静默，下个周期重试。
  useEffect(()=>{
    if(!me.owner)return
    let stop=false,timer=0
    const loop=async()=>{
      if(stop)return
      try{await loadPending()}catch{/* the next tick retries */}
      if(!stop)timer=window.setTimeout(loop,5000)
    }
    void loop()
    return ()=>{stop=true;window.clearTimeout(timer)}
  },[me.owner,loadPending])
  const approvable=me.owner&&(pending.length>0||agents.some(a=>a.mode==='approve'))
  async function decide(id:string,decision:'approve'|'deny'){
    setNotice('')
    try{await call('approval_decide',{request_id:id,decision})}
    catch(e){setNotice(approvalFault(e,t))}
    await loadPending().catch(()=>{})
  }
  const list=agents.filter(a=>(a.mode==='browser')===(tab==='web')&&!a.id.startsWith('ext-'))
  async function issue(data:FormData) {
    const id=String(data.get('id')).trim()
    const result=await call<Issued>('grant',{id,label:String(data.get('label')).trim()||id,mode,host_ids:data.getAll('host'),ttl_seconds:Number(data.get('ttl'))})
    set(result);show('agents');await refresh()
  }
  return <Dialog t={t} title={t('访问与授权','Access & permissions')} close={()=>!busy&&close()}>
    <div className="stack">
      {issued?<>
        <h3 className="mint"><ShieldCheck/>{t('授权已生成','Access granted')}</h3>
        <p>{t('令牌只在这里显示一次。请保存到接入端的安全设置中。','Shown only once. Store this token in the client’s secure settings.')}</p>
        <div className="well"><div className="row"><code>{issued.token}</code><CopyText value={issued.token} t={t}/></div></div>
        <small>{issued.id} · {new Date(issued.expires*1000).toLocaleString()} {t('到期','expiry')}</small>
        {tab==='web'&&web?.url?<div className="row"><code>{web.url}</code><CopyText value={web.url} t={t}/></div>:<p className="tip"><Bot/>{t('Codex 可通过环境变量 NYORU_TOKEN 运行 nyoru mcp。HTTP 调用用 Bearer 认证。','Use NYORU_TOKEN with nyoru mcp for Codex. HTTP clients use Bearer authentication.')}</p>}
        <footer><button className="primary" onClick={()=>set(undefined)}>{t('我已保存','Done')}</button></footer>
      </>:<>
        {approvable&&<div className="stack tight approvals">
          <h3><ListChecks/>{t('待审批','Pending approvals')}<small className={pending.length?'amber':''}>{pending.length}</small></h3>
          {!pending.length&&<p className="muted">{t('没有等待批准的操作。approve 档的 Agent 在执行写操作前会先请求批准。','Nothing waiting. Approve-mode agents request approval before each write.')}</p>}
          {pending.map(x=>{const full=approvalSummary(x),brief=full.replace(/\s+/g,' ').trim().slice(0,96);return <div className="item" key={x.request_id}>
            <div className="grow">
              <b>{agents.find(a=>a.id===x.agent)?.label||x.agent} · {approvalOpName(x.op,t)}</b>
              {brief&&<code className="preview" title={full}>{brief}</code>}
              <small>{approvalTarget(x,hosts,t)} · {t('发起','raised')} {new Date(x.created*1000).toLocaleTimeString()} · {t('截止','expires')} {new Date(x.expires*1000).toLocaleTimeString()}</small>
            </div>
            <div className="row">
              <button className="danger" disabled={busy} onClick={()=>run(()=>decide(x.request_id,'deny'))}>{t('拒绝','Deny')}</button>
              <button className="primary" disabled={busy} onClick={()=>run(()=>decide(x.request_id,'approve'))}>{t('批准','Approve')}</button>
            </div>
          </div>})}
          {notice&&<p className="error" role="alert">{notice}</p>}
        </div>}
        <div className="segments"><button aria-pressed={tab!=='web'} onClick={()=>show('agents')}><Bot/>Agent</button><button aria-pressed={tab==='web'} onClick={()=>show('web')}><Globe/>Web</button></div>
        {tab==='grant'?<form className="stack" onSubmit={e=>{e.preventDefault();const data=new FormData(e.currentTarget);void run(()=>issue(data))}}>
          <div className="fields"><label>{t('实例 ID','Instance ID')}<input autoFocus name="id" required pattern="[A-Za-z0-9_.\-]+" maxLength={96} placeholder="codex-local"/></label><label>{t('显示名','Display name')}<input name="label" maxLength={68} placeholder="Codex"/></label></div>
          <div className="fields"><label>{t('权限','Permission')}<select value={mode} onChange={e=>selectMode(e.target.value)}><option value="observe">{t('只读','Read only')}</option><option value="operate">{t('操作终端','Operate')}</option></select></label>
          <label>{t('有效期','Lifetime')}<select name="ttl"><option value="3600">{t('1 小时','1 hour')}</option><option value="86400">{t('1 天','1 day')}</option><option value="604800">{t('7 天','7 days')}</option><option value="2592000">{t('30 天','30 days')}</option></select></label></div>
          <div className="stack tight"><h3>{t('可访问的主机','Allowed hosts')}</h3>{hosts.map(h=><label key={h.id} className="check"><input type="checkbox" name="host" value={h.id}/>{h.name}</label>)}</div>
          <p className="tip"><KeyRound/>{mode==='observe'?t('只能查看授权主机的笔记和单独分享给它的终端。','Can read host notes and sessions explicitly shared with this instance.'):t('可用已解锁的身份执行命令、新建 SSH 和接手终端。请仅授予可信实例。','May execute commands, open SSH sessions with unlocked identities and accept handoffs. Grant only to a trusted instance.')}</p>
          <footer><button type="button" onClick={()=>show('agents')}>{t('返回','Back')}</button><button disabled={busy} className="primary">{t('生成令牌','Issue token')}</button></footer>
        </form>:<>
          {tab==='web'?<>
            <div className="between"><h3>{t('本机 Web 入口','Local web gateway')}</h3>
              {web&&<button disabled={busy} onClick={()=>run(async()=>site(await call<Web>(web.url?'web_stop':'web_start')))}>{web.url?t('关闭入口','Stop'):t('开启入口','Start')}</button>}</div>
            <p>{t('仅在本机回环地址提供服务。浏览器凭证可接管所有终端，最长有效 1 小时。','Listens on loopback only. Browser tokens can take over all terminals for up to one hour.')}</p>
            {web?.url&&<><div className="well between"><code>{web.url}</code><CopyText value={web.url} t={t}/></div>
              <button className="primary" disabled={busy} onClick={()=>run(async()=>{set(await call<Issued>('web_login'));await refresh()})}><Plus/>{t('生成浏览器令牌','Issue browser token')}</button></>}
          </>:<div className="between"><h3>{t('Agent 实例','Agent instances')}</h3><button className="primary" disabled={!hosts.length||busy} onClick={()=>show('grant')}><Plus/>{t('添加授权','New grant')}</button></div>}
          {list.length===0&&<p className="muted">{tab==='agents'&&!hosts.length?t('请先添加主机，再设置 Agent 的访问范围。','Add a host first to scope Agent access.'):t('还没有签发过令牌。','No tokens have been issued yet.')}</p>}
          <div className="items">{list.map(a=><div className="item" key={a.id}><div className="grow"><b>{a.label}</b><small>{a.id} · {a.mode} · {alive(a)?new Date(a.expires*1000).toLocaleString():a.revoked?t('已撤销','Revoked'):t('已过期','Expired')}</small>
            {a.mode!=='browser'&&<small>{a.host_ids.map(id=>hosts.find(h=>h.id===id)?.name||'—').join(' / ')}</small>}</div>
            {alive(a)&&(confirm===a.id?<button className="danger" disabled={busy} onClick={()=>run(async()=>{await call('revoke',{id:a.id});choose('');await refresh()})}>{t('确认撤销','Revoke')}</button>:<IconButton icon={Trash2} label={t('撤销','Revoke')} onClick={()=>choose(a.id)}/>)}</div>)}</div>
          {tab==='agents'&&me.owner&&<Extensions call={call} t={t} refresh={refresh}/>}
          {tab==='agents'&&<RecoverySection call={call} t={t} me={me}/>}
        </>}
      </>}
      {busy&&<Spin/>}{error}
    </div>
  </Dialog>
}

// Q43 扩展：带固定 op 边界的外部程序身份。owner 签发只显示一次的 token，
// 执行期由 Worker 按 allowed_ops 与启用状态逐请求校验。
const extensionGroups=(t:Shared['t'])=>[
  {label:t('状态与只读','Status & reads'),ops:['whoami','status','prepare','hosts','sessions','tasks','session','operation','events','memory','remember']},
  {label:t('终端与会话','Terminal & sessions'),ops:['open','exec','input','resize','takeover','claim','observe','accept','heartbeat','close','handoff','share','unshare','private','branch','resources']},
  {label:t('远程文件','Remote files'),ops:['file_list','file_read','file_write','file_mkdir','file_rename','file_delete','file_upload','file_download']},
  {label:t('主机与连接','Hosts & connections'),ops:['probe','add_host','unlock','lock','set_host_group','set_host_jump','forget_host','import_scan','import_commit']},
]
function Extensions({call,t,refresh}:Pick<Shared,'call'|'t'|'refresh'>){
  const {run,error,busy}=useRun(t)
  const [items,see]=useState<Extension[]>()
  const [form,showForm]=useState(false)
  const [confirm,choose]=useState('')
  const [issued,setIssued]=useState<ExtensionAdd>()
  const load=()=>call<ExtensionList>('extension_list')
  useEffect(()=>{void run(async()=>see((await load()).items))},[])
  return <div className="stack tight extensions">
    <div className="between"><h3><Puzzle/>{t('扩展','Extensions')}</h3>
      {issued||form?null:<button className="primary" disabled={busy} onClick={()=>showForm(true)}><Plus/>{t('新建扩展','New extension')}</button>}</div>
    {issued?<>
      <p>{t('令牌只在这里显示一次。程序用它以扩展身份调用勾选范围内的 op。','Shown only once. The program uses it to call ops inside its boundary.')}</p>
      <div className="well"><div className="row"><code>{issued.token}</code><CopyText value={issued.token} t={t}/></div></div>
      <footer><button className="primary" onClick={()=>{setIssued(undefined);void run(async()=>see((await load()).items))}}>{t('我已保存','Done')}</button></footer>
    </>:form?
      <form className="stack tight" onSubmit={e=>{e.preventDefault();const data=new FormData(e.currentTarget);void run(async()=>{
        const created=await call<ExtensionAdd>('extension_add',{name:String(data.get('name')).trim(),allowed_ops:data.getAll('ops').map(String)})
        setIssued(created);showForm(false);await refresh()
      })}}>
        <div className="fields"><label>{t('名称','Name')}<input name="name" required maxLength={80} autoFocus placeholder="export-sync"/></label></div>
        <label>{t('允许的 op（多选）','Allowed ops (multi-select)')}<select className="ext-ops" name="ops" multiple required size={10}>{extensionGroups(t).map(g=><optgroup key={g.label} label={g.label}>{g.ops.map(o=><option key={o} value={o}>{o}</option>)}</optgroup>)}</select></label>
        <p className="tip"><ShieldCheck/>{t('扩展只能调用勾选的 op，不继承任何主机授权；停用后立即拒绝，删除后令牌失效。','Extensions may only call the selected ops and inherit no host grants. Disable refuses at once; delete revokes the token.')}</p>
        <footer><button type="button" onClick={()=>showForm(false)}>{t('返回','Back')}</button><button disabled={busy} className="primary">{t('创建扩展','Create')}</button></footer>
      </form>
    :<>
      {!items?.length&&<p className="muted">{t('还没有扩展。扩展是有固定 op 边界的外部程序身份。','No extensions yet. An extension is an external program identity with a fixed op boundary.')}</p>}
      {items?.map(x=><div className="item" key={x.id}>
        <div className="grow"><b>{x.name}</b><small>{x.allowed_ops.join(' · ')}</small><small>{x.id} · {new Date(x.created*1000).toLocaleString()}</small></div>
        <div className="row">
          <button disabled={busy} className={x.enabled?'mint':''} onClick={()=>run(async()=>{await call('extension_enable',{id:x.id,enabled:!x.enabled});see((await load()).items);await refresh()})}>{x.enabled?t('停用','Disable'):t('启用','Enable')}</button>
          {confirm===x.id?<button className="danger" disabled={busy} onClick={()=>run(async()=>{await call('extension_remove',{id:x.id});choose('');see((await load()).items);await refresh()})}>{t('确认删除','Delete')}</button>:<IconButton icon={Trash2} label={t('删除','Delete')} onClick={()=>choose(x.id)}/>}
        </div>
      </div>)}
    </>}
    {error}
  </div>
}
type Mem=Memory&{layer?:'global'|'group'|'host'|'service';scope?:string}
const layerName=(l:Mem['layer'],t:Shared['t'])=>({global:t('全局','Global'),group:t('分组','Group'),host:t('主机','Host'),service:t('服务','Service')})[l||'host']

export function Notes({call,close,t,me,hostId,sessionId,hosts}:Shared&{hostId:string;sessionId?:string}) {
  const [notes,set]=useState<Mem[]>()
  const [draft,edit]=useState('')
  const [layer,pickLayer]=useState<NonNullable<Mem['layer']>>('host')
  const [group,editGroup]=useState('')
  const [service,editService]=useState('')
  const {run,busy,error}=useRun(t)
  const load=async()=>set(await call<Mem[]>('memory',{host_id:hostId}))
  useEffect(()=>{void run(load)},[hostId])
  const groups=[...new Set(hosts.map(h=>(h as Host&{group?:string|null}).group).filter((g):g is string=>!!g))]
  const incomplete=layer==='group'?!group.trim():layer==='service'&&!service.trim()
  return <Dialog t={t} close={close} title={t('主机记忆','Host memory')+' · '+hosts.find(h=>h.id===hostId)?.name}>
    <div className="stack"><p>{t('给之后维护这台主机的人和 Agent 留下说明。内容保存在本机，请勿填写密码或密钥。','Leave notes for future operators and agents. Stored locally. Never include secrets.')}</p>
      {me.role!=='observe'&&<form className="stack tight" onSubmit={e=>{e.preventDefault();if(incomplete)return;void run(async()=>{await call('remember',{host_id:hostId,text:draft.trim(),session_id:sessionId,layer,group:layer==='group'?group.trim():undefined,service:layer==='service'?service.trim():undefined});edit('');editService('');await load()})}}>
        <textarea rows={3} value={draft} onChange={e=>edit(e.target.value)} placeholder={t('例如，部署前先检查磁盘余量…','For example, check free space before deploying…')} maxLength={1300}/>
        <div className="fields">
          <label>{t('层级','Layer')}<select value={layer} onChange={e=>pickLayer(e.target.value as NonNullable<Mem['layer']>)}><option value="global">{t('全局','Global')}</option><option value="group">{t('分组','Group')}</option><option value="host">{t('主机','Host')}</option><option value="service">{t('服务','Service')}</option></select></label>
          {layer==='group'&&<label>{t('所属分组','Group')}<input list="nyoru-groups" value={group} maxLength={64} placeholder={t('例如 prod','For example, prod')} onChange={e=>editGroup(e.target.value)}/></label>}
          {layer==='service'&&<label>{t('服务名','Service')}<input value={service} maxLength={64} placeholder={t('例如 nginx','For example, nginx')} onChange={e=>editService(e.target.value)}/></label>}
        </div>
        <datalist id="nyoru-groups">{groups.map(g=><option key={g} value={g}/>)}</datalist>
        <footer><button className="primary" disabled={!draft.trim()||busy||incomplete}><Plus/>{me.owner?t('保存笔记','Save note'):t('提交审核','Submit for review')}</button></footer>
      </form>}{error}
      {notes?.length===0&&<p>{t('暂无笔记','No notes yet')}</p>}
      <div className="items">{notes?.map(n=><div key={n.id} className="note"><p>{n.text}</p><small>{who(n.author,t)} · {new Date(n.created*1000).toLocaleString()} · v{n.version} {n.session_id&&' · #'+n.session_id.slice(0,8)}</small>
        {n.layer&&<span className="tag" title={n.scope}>{layerName(n.layer,t)}{n.scope?' · '+n.scope:''}</span>}
        <div className="between"><span className={n.confirmed?'mint':'amber'}>{n.confirmed?t('已确认','Approved')+(n.reviewer?' · '+who(n.reviewer,t):''):t('待确认','Pending')}</span>
        {!n.confirmed&&me.owner&&<button disabled={busy} onClick={()=>run(async()=>{await call('approve_memory',{id:n.id});await load()})}><Check/>{t('确认并共享','Approve & share')}</button>}</div></div>)}</div>
    </div>
  </Dialog>
}

export function History({call,t,close,me}:Shared){
  const [events,set]=useState<Activity[]>([])
  const {error,busy,run}=useRun(t)
  useEffect(()=>{void run(async()=>set(await call<Activity[]>('events')))},[])
  return <Dialog close={close} t={t} title={t('操作记录','Activity')}><div className="stack"><small>{t('显示最近 100 次成功操作，不记录按键和终端输出。','Latest 100 successful actions. Keystrokes and terminal output are excluded.')}</small>
    {busy?<Spin/>:!events.length&&<p>{t('暂无操作','No activity yet')}</p>}{error}
    <div className="items">{events.map((event,i)=><div key={i} className="item"><time title={new Date(event.time*1000).toLocaleString()}>{timeOf(event.time)}</time><b>{who(event.actor,t,me.id)}</b><span>{eventName(event.op,t)}</span><code className="end" title={event.target}>{event.target?.slice(0,9)}</code></div>)}</div>
  </div></Dialog>
}

export function Share({call,t,close,me,agents,refresh,s,handoff}:Shared&{s:Session;handoff:boolean}){
  const [to,choose]=useState(''), [note,edit]=useState(''), [stage,setStage]=useState<'compose'|'review'>('compose'), [notice,setNotice]=useState('')
  const {busy,run,error}=useRun(t)
  const eligible=agents.filter(a=>alive(a)&&a.host_ids.includes(s.host_id)&&(!handoff||a.mode==='operate'))
  const target=to.trim()
  const recipient=eligible.find(a=>a.id===target)
  const doIt=async(op:string,id:string)=>{
    await call(op,{session_id:s.session_id,epoch:s.epoch,to:id,note:handoff?note.trim():undefined})
    if(handoff){close();await refresh().catch(()=>{});return}
    await refresh()
    setNotice(op==='share'?t('已邀请旁观者。','Viewer invited.'):t('已移除旁观者。','Viewer removed.'))
  }
  return <Dialog title={handoff?t('交接终端','Hand off terminal'):t('管理旁观者','Session viewers')} t={t} close={close}>
    <div className="stack"><p>{handoff?t('交接会立即释放当前输入权。接收者需要先领取并读取最新画面，确认后才可以输入。','A handoff releases your input control immediately. The recipient must claim the session, read the latest screen, and accept before typing.'):t('受邀实例可以看到当前画面和可用的终端历史。输入权仍由当前控制者持有。','Invited instances can see the current screen and available terminal history. Input remains with the current controller.')}</p>
      {handoff?<>
        {stage==='compose'?<>
          <div className="handoff-summary"><div><small>{t('当前会话','Current session')}</small><b>{s.name}</b></div><div><small>{t('控制者','Controller')}</small><b>{who(s.controller,t,me.id)}</b></div><div><small>{t('画面序号','Screen sequence')}</small><b>#{s.seq} · {s.epoch}</b></div></div>
          <label>{t('接收实例','Recipient')}{me.local?<select value={to} onChange={e=>{choose(e.target.value);setNotice('')}}><option value="">{t('请选择已授权实例','Choose a granted instance')}</option>{eligible.map(a=><option key={a.id} value={a.id}>{a.label} · {a.id}</option>)}</select>:
            <input placeholder={me.owner?'codex':'owner'} value={to} onChange={e=>{choose(e.target.value);setNotice('')}}/>}</label>
          {recipient&&<small className="handoff-recipient"><ArrowRight/>{recipient.label} · {recipient.mode} · {t('可操作此主机','Can operate this host')}</small>}
          {me.local&&!eligible.length&&<small>{t('请先在访问与授权中授予该主机的操作权限。','Grant operating permissions for this host in Access first.')}</small>}
          <label>{t('交接说明','Handoff note')}<textarea rows={4} maxLength={650} value={note} onChange={e=>{edit(e.target.value);setNotice('')}} placeholder={t('已完成什么，下一步要做什么？请勿填写凭据。','What is done and what comes next? Leave out secrets.')}/></label>
          <footer><button onClick={close}>{t('取消','Cancel')}</button><button className="primary" disabled={!note.trim()||!target||busy} onClick={()=>setStage('review')}>{t('检查交接','Review handoff')}<ArrowRight/></button></footer>
        </>:<>
          <div className="handoff-review"><h3>{t('发送前确认','Confirm before sending')}</h3><dl><dt>{t('接收实例','Recipient')}</dt><dd>{recipient?.label||target}</dd><dt>{t('会话','Session')}</dt><dd>{s.name}</dd><dt>{t('交接说明','Handoff note')}</dt><dd className="preserve">{note.trim()}</dd></dl></div>
          <p className="tip"><ShieldCheck/>{t('发送后当前输入权会立刻失效。结果未知时请先检查会话状态，不要重复发送。','Your input control ends immediately after sending. If the outcome is unknown, check the session before trying again.')}</p>
          <footer><button onClick={()=>setStage('compose')} disabled={busy}>{t('返回修改','Back')}</button><button className="primary" disabled={busy} onClick={()=>run(()=>doIt('handoff',target))}>{t('确认并发送','Confirm and send')}</button></footer>
        </>}
      </>:<> {!eligible.length&&<small>{t('没有可用的授权实例。','No eligible grants.')}</small>}
        {eligible.map(a=>{const visible=s.participants.includes(a.id);return <div className="between" key={a.id}><span>{a.label} · {a.id}</span><button disabled={busy||s.controller===a.id||s.recipient===a.id} onClick={()=>run(()=>doIt(visible?'unshare':'share',a.id))}>{visible?t('移除','Remove'):t('邀请旁观','Invite')}</button></div>})}</>}
      {notice&&<p className="success" role="status">{notice}</p>}
      {error}
    </div>
  </Dialog>
}
