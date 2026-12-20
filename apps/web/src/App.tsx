import {lazy,Suspense,useCallback,useEffect,useMemo,useRef,useState,type CSSProperties,type KeyboardEvent as ReactKeyboardEvent,type PointerEvent as ReactPointerEvent} from 'react'
import {ArrowRightLeft,Bell,BookOpen,ChevronRight,CircleHelp,ClipboardList,Columns2,Copy,Ellipsis,Eye,FileDown,FolderOpen,Gauge,Globe,History,Home,KeyRound,Languages,Link2,Lock,LogOut,Maximize2,Minimize2,Minus,Monitor,PanelLeft,PanelRight,Plus,Power,RotateCcw,Search,Server,Settings2,ShieldCheck,Square,SquareTerminal,Unplug,Users,X} from 'lucide-react'
import {connect,desktopWindow,describe,Fault,native,peerClient,timeOf,who,type Agent,type Frame,type Host,type Identity,type PeerTransport,type Reminder,type Rpc,type Session,type Text} from './api'
import {Access,History as HistoryDialog,Notes,Share} from './Access'
import {askNotifyPermission,loadNotifyPrefs,saveNotifyPrefs,sendNotify,type NotifyPrefs} from './notify'
import {Files} from './Files'
import {HostDialog} from './HostDialog'
import {ImportDialog} from './Import'
import {Pairing} from './Pairing'
import {Recording} from './Recording'
import {Resources} from './Resource'
import {Confirm,CopyText,Dialog,IconButton,Spin,useRun,eventName,type ConfirmAction,type Shared} from './ui'
import {SessionControls} from './SessionControls'
import {Snippets} from './Snippets'

const TerminalPane=lazy(()=>import('./Terminal').then(m=>({default:m.TerminalPane})))
type Modal='host'|'options'|'access'|'history'|'notes'|'pair'|'inbox'|'files'|'resources'|'import'|'help'|'share'|'handoff'|'pick'|'bind'|'settings'|'snippets'|'tools'
type Route={call:Rpc;me:Identity;peer?:string}
type Snapshot={hosts:Host[];sessions:Session[];agents:Agent[]}
const empty:Snapshot={hosts:[],sessions:[],agents:[]}
const lang=(zh:string)=> (a:string,b:string)=>zh==='zh'?a:b

function GroupField({call,t,refresh,me,host}:Shared&{host:Host}) {
  const group=(host as Host&{group?:string|null}).group
  const [draft,edit]=useState(group||'')
  const {run,busy,error}=useRun(t)
  const save=async(clear?:boolean)=>{await call('set_host_group',{host_id:host.id,group:clear?undefined:draft.trim()||undefined});await refresh()}
  return <div className="stack tight">
    <div className="between"><b>{t('分组','Group')}</b>{group&&!me.owner&&<span className="tag">{group}</span>}</div>
    {me.owner?<div className="fields"><input value={draft} maxLength={64} disabled={busy} placeholder={t('可选，同组主机可共享分组级记忆','Optional. Hosts in a group share group-level memory')} onChange={e=>edit(e.target.value)}/>
      <button disabled={busy} onClick={()=>run(()=>save())}>{t('保存','Save')}</button>
      {group&&<button disabled={busy} onClick={()=>run(async()=>{edit('');await save(true)})}>{t('清除','Clear')}</button>}</div>
      :group&&<small>{t('同组主机可共享分组级记忆','Hosts in a group share group-level memory')}</small>}
    {error}
  </div>
}
function ForwardField({call,t,host}:Shared&{host:Host}) {
  const [items,setItems]=useState<{id:string;listen_port:number;target_host:string;target_port:number;live:boolean}[]>([])
  const [target,editTarget]=useState('')
  const [port,editPort]=useState('22')
  // 反向（-R）：服务端监听 remote_port，进来的连接转回本机 local_port。
  const [ritems,setRItems]=useState<{id:string;remote_port:number;local_port:number;created:number;live:boolean}[]>([])
  const [rport,editRPort]=useState(''),[lport,editLPort]=useState('')
  const {run,busy,error}=useRun(t)
  const reload=()=>call<{forwards:typeof items}>('forward_list',{host_id:host.id}).then(r=>setItems(r.forwards))
  const rreload=()=>call<{items:typeof ritems}>('reverse_list',{host_id:host.id}).then(r=>setRItems(r.items))
  useEffect(()=>{void reload().catch(()=>{});void rreload().catch(()=>{})},[host.id])
  const add=()=>run(async()=>{await call('forward_add',{host_id:host.id,target_host:target.trim(),target_port:Number(port)});editTarget('');await reload()})
  const radd=()=>run(async()=>{await call('reverse_add',{host_id:host.id,remote_port:Number(rport)||undefined,local_port:Number(lport)});editRPort('');await rreload()})
  return <div className="stack tight">
    <b>{t('端口转发','Port forwarding')}</b>
    {items.length?<ul className="fwd-list">{items.map(f=><li key={f.id} className="between"><span className="mono">127.0.0.1:{f.listen_port} → {f.target_host}:{f.target_port}</span>
      <span className="between"><small>{f.live?t('活跃','live'):t('已断开','down')}</small>
      <IconButton label={t('删除转发','Remove forward')} icon={X} disabled={busy} onClick={()=>run(async()=>{await call('forward_remove',{id:f.id});await reload()})}/></span></li>)}</ul>
    :<small>{t('暂无转发。','No forwards yet.')}</small>}
    <div className="fields">
      <label>{t('目标地址','Target host')}<input value={target} disabled={busy} placeholder="10.0.0.8" onChange={e=>editTarget(e.target.value)}/></label>
      <label>{t('目标端口','Target port')}<input type="number" min={1} max={65535} value={port} disabled={busy} onChange={e=>editPort(e.target.value)}/></label>
      <button disabled={busy||!target.trim()} onClick={add}><Plus/>{t('添加本地转发','Add local forward')}</button>
    </div>
    {ritems.length?<ul className="fwd-list">{ritems.map(f=><li key={f.id} className="between"><span className="mono">{host.name}:{f.remote_port} → 127.0.0.1:{f.local_port}</span>
      <span className="between"><small>{f.live?t('活跃','live'):t('已断开','down')}</small>
      <IconButton label={t('删除反向转发','Remove reverse forward')} icon={X} disabled={busy} onClick={()=>run(async()=>{await call('reverse_remove',{id:f.id});await rreload()})}/></span></li>)}</ul>
    :<small>{t('暂无反向转发。','No reverse forwards yet.')}</small>}
    <div className="fields">
      <label>{t('远程端口','Remote port')}<input type="number" min={0} max={65535} value={rport} disabled={busy} placeholder={t('留空自动','auto')} onChange={e=>editRPort(e.target.value)}/></label>
      <label>{t('本机端口','Local port')}<input type="number" min={1} max={65535} value={lport} disabled={busy} onChange={e=>editLPort(e.target.value)}/></label>
      <button disabled={busy||!Number(lport)} onClick={radd}><Plus/>{t('添加反向转发','Add reverse forward')}</button>
    </div>
    <small>{t('本地转发在本机 127.0.0.1 上监听随机端口；反向（-R）转发让服务器监听远程端口，并把连接转回本机。','Local forwards listen on a random 127.0.0.1 port; reverse (-R) forwards make the server listen on a remote port and tunnel connections back here.')}</small>
    {error}
  </div>
}
// ── 资产到期提醒（路线图三）：owner 在主机详情面板登记/查看/删除
// 到期事项；due ≤ 7 天（含已过期）的条目高亮。每日一次的桌面/webhook
// 通知见 Workspace 内的 reminder 通知 effect。
function ReminderField({call,t,host,hosts}:Shared&{host:Host;hosts:Host[]}) {
  const [items,setItems]=useState<Reminder[]>([])
  const [title,editTitle]=useState(''),[date,editDate]=useState(''),[pick,editPick]=useState(host.id)
  const {run,busy,error}=useRun(t)
  const reload=()=>call<{reminders:Reminder[]}>('reminder_list').then(r=>setItems(r.reminders))
  useEffect(()=>{void reload().catch(()=>{})},[])
  const day=(due:number)=>new Date(due*1000).toLocaleDateString()
  const add=()=>run(async()=>{
    await call('reminder_save',{host_id:pick,title:title.trim(),due:Math.floor(new Date(date).getTime()/1000)})
    editTitle('');await reload()
  })
  const soon=(due:number)=>due<=Math.floor(Date.now()/1000)+7*86400
  return <div className="stack tight">
    <b>{t('到期提醒','Expiry reminders')}</b>
    {items.length?<ul className="rmd-list">{items.map(r=><li key={r.id} className="between">
      <span className={soon(r.due)?'due-soon':''}>{r.title}<small>{hosts.find(h=>h.id===r.host_id)?.name??r.host_id} · {day(r.due)}</small></span>
      <IconButton label={t('删除提醒','Remove reminder')} icon={X} disabled={busy} onClick={()=>run(async()=>{await call('reminder_delete',{id:r.id});await reload()})}/>
    </li>)}</ul>
    :<small>{t('暂无到期事项。','No reminders yet.')}</small>}
    <div className="fields">
      <label>{t('标题','Title')}<input value={title} disabled={busy} maxLength={200} placeholder={t('如：续费域名','e.g. renew domain')} onChange={e=>editTitle(e.target.value)}/></label>
      <label>{t('主机','Host')}<select value={pick} disabled={busy} onChange={e=>editPick(e.target.value)}>{hosts.map(h=><option key={h.id} value={h.id}>{h.name}</option>)}</select></label>
      <label>{t('到期日期','Due date')}<input type="date" value={date} disabled={busy} onChange={e=>editDate(e.target.value)}/></label>
      <button disabled={busy||!title.trim()||!date} onClick={add}><Plus/>{t('添加提醒','Add reminder')}</button>
    </div>
    {error}
  </div>
}
// ── 独立加密备份（Q64）：备份 op 只对本机 owner 面开放，浏览器 owner
// 在 worker 侧结构性拒绝，所以非 local 面只显示 CLI 指引。
type BackupConfig={enabled:boolean;dir:string;interval_hours:number;keep:number;last_run:number|null;last_result:string|null;last_path:string|null}
function BackupField({call,t,me}:Shared) {
  const {run,busy,error}=useRun(t)
  const [cfg,setCfg]=useState<BackupConfig|null>(null)
  const [dir,editDir]=useState(''),[hours,editHours]=useState('24')
  const load=async()=>{const c=await call<BackupConfig>('backup_config_get');setCfg(c);editDir(c.dir);editHours(String(c.interval_hours))}
  useEffect(()=>{if(me.local)void load().catch(()=>{})},[])
  const save=()=>run(async()=>{setCfg(await call<BackupConfig>('backup_config_set',{dir:dir.trim(),interval_hours:Number(hours)||undefined}))})
  const toggle=()=>run(async()=>{setCfg(await call<BackupConfig>('backup_config_set',{enabled:!(cfg?.enabled??false)}))})
  return <div className="stack tight">
    <div className="between"><b>{t('备份','Backup')}</b>{me.local&&<button aria-pressed={cfg?.enabled??false} disabled={busy||!cfg} onClick={toggle}>{cfg?.enabled?t('定时已开启','Scheduled on'):t('定时已关闭','Scheduled off')}</button>}</div>
    {!me.local?<small>{t('备份配置请用本机 CLI：nyoru rpc backup_config_set …','Configure backups from the local CLI: nyoru rpc backup_config_set …')}</small>
    :<>{cfg&&<>
      <label>{t('备份目录','Backup directory')}<input value={dir} maxLength={4096} disabled={busy} spellCheck={false} onChange={e=>editDir(e.target.value)}/></label>
      <div className="fields">
        <label>{t('间隔（小时）','Interval (hours)')}<input type="number" min={1} max={8760} value={hours} disabled={busy} onChange={e=>editHours(e.target.value)}/></label>
        <button disabled={busy} onClick={save}>{t('保存','Save')}</button>
      </div>
      <small>{cfg.last_result?t('上次结果','Last run')+': '+cfg.last_result+(cfg.last_run?' · '+timeOf(cfg.last_run):'')+(cfg.last_path?' · '+cfg.last_path:''):t('定时备份尚未运行。','No scheduled backup has run yet.')}</small>
      <small>{t('定时备份由本机后台执行，需最近在本机解锁过一次凭据；备份口令即保管口令。','Scheduled backups run on this device and need a recent local unlock; the backup passphrase is the vault passphrase.')}</small>
    </>}{error}</>}
  </div>
}
function accountLabel(me:Identity,t:Text) {
  return me.local?t('本机所有者','Local owner'):me.owner?t('网页所有者','Web owner'):me.id
}
function preference(name:string,fallback:string){
  try{return localStorage.getItem('nyoru.'+name)??fallback}catch{return fallback}
}
function save(name:string,value:string){
  try{localStorage.setItem('nyoru.'+name,value)}catch{/* optional preferences */}
}
type SavedLayout={tabs?:unknown;active?:unknown;split?:unknown;second?:unknown;maximized?:unknown}
function readLayout(id:string){
  try{
    const raw=localStorage.getItem('nyoru.layout.'+id)
    if(!raw)return
    const saved=JSON.parse(raw) as SavedLayout
    return saved&&typeof saved==='object'?saved:undefined
  }catch{return}
}

function sessionTarget(session:Session,host?:Host) {
  if(host?.host)return `${host.username?host.username+'@':''}${host.host}${host.port&&host.port!==22?':'+host.port:''}`
  return session.name
}

function sessionLabel(session:Session,t:Text,me:Identity) {
  if(session.status==='ended')return t('已结束','Ended')
  if(session.can_write)return t('输入已启用','Input enabled')
  if(session.claimed_by)return t('等待确认','Waiting for confirmation')
  if(session.recipient)return t('等待接手','Ready to claim')
  return t('旁观中','View only')+' · '+who(session.controller,t,me.id)
}

function WindowControls({t}:{t:Text}) {
  const [maximized,expand]=useState(false)
  useEffect(()=>{
    const win=desktopWindow()
    if(!win)return
    let live=true,off:undefined|(()=>void)
    void win.onResized(()=>{void win.isMaximized().then(expand)}).then(stop=>{if(live)off=stop;else stop()})
    void win.isMaximized().then(expand)
    return()=>{live=false;off?.()}
  },[])
  const win=desktopWindow()
  return <div className="winctl">
    <IconButton icon={Minus} label={t('最小化','Minimize')} onClick={()=>void win?.minimize()}/>
    <IconButton icon={maximized?Copy:Square} label={maximized?t('还原','Restore'):t('最大化','Maximize')} onClick={()=>void win?.toggleMaximize()}/>
    <IconButton icon={X} className="win-close" label={t('关闭窗口','Close window')} onClick={()=>void win?.close()}/>
  </div>
}

export default function App(){
  const [language,languageTo]=useState(()=>preference('language',navigator.language.toLowerCase().startsWith('zh')?'zh':'en'))
  const [pro,setPro]=useState(()=>preference('theme','cat')==='pro')
  const [local,setLocal]=useState<Route>(),[remote,setRemote]=useState<Route>()
  const [stopped,stop]=useState(false),[busy,loading]=useState(false),[failure,fail]=useState<unknown>()
  const [net,up]=useState(()=>navigator.onLine)
  const submitted=useRef(false)
  const t=useMemo(()=>lang(language),[language])
  useEffect(()=>{
    const off=()=>up(false),on=()=>up(true)
    addEventListener('offline',off);addEventListener('online',on)
    const sw='serviceWorker' in navigator?navigator.serviceWorker:null
    const told=({data}:MessageEvent)=>{if(data&&typeof data==='object'&&'type'in data&&data.type==='nyoru-offline')up(false)}
    sw?.addEventListener('message',told)
    return ()=>{removeEventListener('offline',off);removeEventListener('online',on);sw?.removeEventListener('message',told)}
  },[])
  function changeLang(){const l=language==='zh'?'en':'zh';save('language',l);languageTo(l)}
  function theme(){save('theme',pro?'cat':'pro');setPro(!pro)}
  const login=useCallback(async(token='')=>{
    if(submitted.current)return
    submitted.current=true;loading(true);fail(undefined)
    try{
      const call=connect(token)
      const me=await call<Identity>('whoami')
      setLocal({me,call});stop(false)
    }catch(e){fail(e)}finally{submitted.current=false;loading(false)}
  },[])
  useEffect(()=>{if(native)void login()},[login])
  useEffect(()=>{document.documentElement.lang=language==='zh'?'zh-CN':'en'},[language])
  function leave(){if(remote)setRemote(undefined);else setLocal(undefined)}
  const route=remote??local
  const peer=async(target:PeerTransport)=>{
    if(!local?.me.local)return
    const call=peerClient(local.call,target)
    const me=await call<Identity>('whoami')
    if(me.owner||me.local)throw new Error(t('对端身份必须是受限实例','Expected a restricted identity'))
    setRemote({call,me,peer:typeof target==='string'?target:target.relay_addr})
  }
  const banner=!net&&<div className="banner" role="status"><Unplug size={15}/>{t('网络已离线，页面为缓存副本，操作暂不可用。','You are offline. This is a cached copy; actions are unavailable.')}</div>
  if(!route)return <>{banner}<main className="entry" data-tauri-drag-region={native?'':undefined}>
    {native&&<div className="entry-tools"><WindowControls t={t}/></div>}
    <section><div className="brand"><img src="./icon.png" alt=""/>Nyoru</div>
    <h1>{stopped?t('后台已退出','Worker stopped'):native?t('连接本机工作区','Connecting locally'):t('打开工作区','Open workspace')}</h1>
    {(!native)&&<p>{t('在桌面端的「访问与授权」中打开 Web 入口，再粘贴短期令牌。','Enable Web in desktop Access and paste a short-lived browser token.')}</p>}
    <form onSubmit={e=>{e.preventDefault();void login(String(new FormData(e.currentTarget).get('token')||'').trim())}}>
      {!native&&<label>{t('访问令牌','Access token')}<input name="token" type="password" required autoFocus autoComplete="off" maxLength={512} placeholder={t('仅保存在当前标签页内存中','Held only in this tab’s memory')}/></label>}
      {failure!=null&&<p className="error" role="alert">{describe(failure,t)}</p>}
      <button className="primary" disabled={busy}>{busy?<Spin/>:native?<RotateCcw/>:<Globe/>}{native?t('连接后台','Connect'):t('连接','Connect')}</button>
    </form>
    <button className="link" onClick={changeLang}><Languages/>{language==='zh'?'English':'简体中文'}</button></section>
  </main></>
  return <>{banner}<Workspace key={route.me.id+'|'+route.peer} {...route} t={t} en={language==='en'} pro={pro} theme={theme} changeLang={changeLang} leave={leave} onPeer={peer} stopped={()=>{leave();stop(true)}}/></>
}

function Workspace({call,me,t,pro,theme,en,changeLang,peer,leave,onPeer,stopped}:Route&{t:Text;pro:boolean;theme:()=>void;en:boolean;changeLang:()=>void;leave:()=>void;onPeer:(target:PeerTransport)=>Promise<void>;stopped:()=>void}){
  const [data,replace]=useState<Snapshot>(empty), [active,activate]=useState(''), [tabs,openTabs]=useState<string[]>([])
  const [ready,setReady]=useState(false),[offline,disconnected]=useState(false),[fault,report]=useState<unknown>()
  const [side,sidebar]=useState(()=>!matchMedia('(max-width:780px)').matches)
  const [inspector,inspect]=useState(false)
  const [focus,zoom]=useState(false),[search,find]=useState(false),[query,filter]=useState('')
  const [panel,show]=useState<Modal>(),[selected,choose]=useState<Host>(),[confirm,ask]=useState<ConfirmAction>()
  const [frames,setFrames]=useState<Record<string,Frame>>({}),[,setBusy]=useState(false)
  const [split,setSplit]=useState(false),[second,setSecond]=useState(''),[maximized,expand]=useState<'main'|'second'|null>(null)
  const [bindPane,bindTo]=useState<0|1>(0),[paneSearch,findPane]=useState(false)
  const [notify,setNotify]=useState<NotifyPrefs>(loadNotifyPrefs)
  const [pendingCount,countPending]=useState(0)
  const [rail,setRail]=useState(()=>{const saved=Number(preference('rail',''));return saved>=200&&saved<=440?saved:0})
  const [replay,setReplay]=useState<string>()
  const [recorded,setRecorded]=useState<Set<string>>(()=>new Set())
  const railDrag=useRef(false),hydrated=useRef(false)
  const initialized=useRef(false),generation=useRef(0),submitting=useRef(false),alive=useRef(true)
  const input=useRef<HTMLInputElement>(null)
  const tabList=useRef<HTMLDivElement>(null)
  useEffect(()=>{
    const list=tabList.current
    if(!list)return
    const reveal=()=>list.querySelector('.selected')?.scrollIntoView({block:'nearest',inline:'nearest'})
    const observer=new ResizeObserver(reveal)
    observer.observe(list)
    reveal()
    return ()=>observer.disconnect()
  },[active,focus,tabs.length])
  const {hosts,agents,sessions}=data
  const current=sessions.find(s=>s.session_id===active)
  const frame=frames[active]
  const s=frame&&current&&frame.session_id===active&&frame.epoch>=current.epoch&&frame.seq>=current.seq&&frame.status===current.status&&frame.claimed_by===current.claimed_by&&frame.private===current.private?frame:current
  const actualFrame=frame?.session_id===active?frame:undefined
  const host=hosts.find(h=>h.id===s?.host_id)
  const inbox=sessions.filter(x=>x.status==='live'&&x.recipient===(me.owner?'owner':me.id))
  const normal=me.local
  const refresh=useCallback(async()=>{
    const stamp=++generation.current
    const [hosts,sessions,agents]=await Promise.all([call<Host[]>('hosts'),call<Session[]>('sessions'),me.local?call<Agent[]>('agents'):Promise.resolve([])])
    if(!alive.current||stamp!==generation.current)return
    replace({hosts,sessions,agents});disconnected(false);setReady(true)
    if(!initialized.current){
      initialized.current=true
      const saved=readLayout(me.id)
      const keep=(id:string)=>sessions.some(x=>x.session_id===id)
      const savedTabs=Array.isArray(saved?.tabs)?(saved.tabs as unknown[]).filter((id):id is string=>typeof id==='string'&&keep(id)):[]
      const savedActive=typeof saved?.active==='string'&&keep(saved.active)?saved.active:''
      if(savedActive&&!savedTabs.includes(savedActive))savedTabs.push(savedActive)
      if(savedTabs.length){const restored=savedActive&&savedTabs.includes(savedActive)?savedActive:savedTabs[savedTabs.length-1];activate(restored);openTabs(savedTabs)}
      else if(sessions.length){const first=sessions.find(x=>x.status==='live')??sessions[0];activate(first.session_id);openTabs([first.session_id])}
      if(saved?.split===true){
        setSplit(true)
        const savedSecond=typeof saved.second==='string'&&keep(saved.second)?saved.second:''
        setSecond(savedSecond)
        expand(savedSecond&&saved.maximized==='second'?'second':saved.maximized==='main'?'main':null)
      }
      hydrated.current=true
    }
    openTabs(prev=>prev.filter(id=>sessions.some(x=>x.session_id===id)))
    activate(id=>id&&sessions.some(x=>x.session_id===id)?id:'')
    setFrames(prev=>Object.fromEntries(Object.entries(prev).filter(([id])=>sessions.some(x=>x.session_id===id))))
  },[call,me.local,me.id])
  useEffect(()=>{
    let done=false, timer=0
    alive.current=true
    const sync=async()=>{
      if(done)return
      try{await refresh()}catch(e){
        if(done)return
        disconnected(true)
        if(e instanceof Fault&&['FORBIDDEN','UNAUTHORIZED','PEER_UNPAIRED'].includes(e.code)){
          replace(empty);setFrames({});show(undefined);leave();return
        }
        if(!initialized.current)report(e)
      }
      if(!done)timer=window.setTimeout(sync,document.hidden?5000:2000)
    }
    void sync()
    return()=>{done=true;alive.current=false;window.clearTimeout(timer);generation.current++}
  },[refresh])
  useEffect(()=>{
    const narrow=matchMedia('(max-width:780px)')
    const sync=()=>{sidebar(!narrow.matches);inspect(false)}
    narrow.addEventListener('change',sync)
    return ()=>narrow.removeEventListener('change',sync)
  },[])
  // 会话录像（Q41/Q12）：owner 拉取录像索引，仅为有录像的已结束会话
  // 显示回放入口；索引拉取失败时入口保持隐藏，不影响其他功能。
  const endedKey=sessions.filter(x=>x.status==='ended').map(x=>x.session_id).sort().join(',')
  useEffect(()=>{
    if(!me.owner)return
    let stop=false
    void call<{recordings:{session_id:string}[]}>('recording_list')
      .then(list=>{if(!stop)setRecorded(new Set(list.recordings.map(m=>m.session_id)))})
      .catch(()=>{/* 索引可选：失败即隐藏回放入口 */})
    return ()=>{stop=true}
  },[me.owner,endedKey,call])
  useEffect(()=>{
    if(second&&!sessions.some(x=>x.session_id===second)){
      setSecond('');findPane(false)
      if(maximized==='second')expand(null)
    }
  },[sessions,second,maximized])
  useEffect(()=>{
    if(hydrated.current)save('layout.'+me.id,JSON.stringify({tabs,active,split,second,maximized}))
  },[me.id,tabs,active,split,second,maximized])
  useEffect(()=>{if(rail)save('rail',String(rail))},[rail])
  // ── 到期提醒（里程碑三，Q42 最少信息）：owner 每天最多一次桌面/webhook
  // 通知，body 只含最近到期事项的标题与到期日；localStorage 记当日已发。
  useEffect(()=>{
    if(!me.owner)return
    let stop=false
    void call<{reminders:Reminder[]}>('reminder_list')
      .then(({reminders})=>{
        if(stop||!reminders.length)return
        const windowEnd=Math.floor(Date.now()/1000)+7*86400
        const soonest=[...reminders].filter(r=>r.due<=windowEnd).sort((a,b)=>a.due-b.due)[0]
        if(!soonest)return
        const today=new Date().toISOString().slice(0,10)
        if(preference('reminder.day','')===today)return
        save('reminder.day',today)
        sendNotify(notify,'reminder',{host:'',sessionId:'',title:soonest.title,
          body:soonest.title+' · '+new Date(soonest.due*1000).toLocaleDateString()})
      })
      .catch(()=>{/* 提醒可选：失败静默，不影响会话轮询 */})
    return()=>{stop=true}
  },[me.owner,call,notify])
  // Desktop/webhook notifications (Q42). Transitions are read from the polled
  // session list only; sessions this window ends itself never trigger one.
  const endedByUs=useRef(new Set<string>())
  const known=useRef(new Map<string,{live:boolean;controller:string|null;recipient:string|null;claimed_by:string|null}>())
  const primed=useRef(false)
  useEffect(()=>{
    const prev=known.current,next=new Map<string,{live:boolean;controller:string|null;recipient:string|null;claimed_by:string|null}>()
    const myId=me.owner?'owner':me.id
    const silent=!primed.current  // the first snapshot after (re)load never notifies
    if(ready)primed.current=true
    for(const x of sessions){
      next.set(x.session_id,{live:x.status==='live',controller:x.controller,recipient:x.recipient,claimed_by:x.claimed_by})
      const was=prev.get(x.session_id)
      const onScreen=x.session_id===active||x.session_id===second
      const host=hosts.find(h=>h.id===x.host_id)
      const label=host?.host?host.username+'@'+host.host:x.name
      if(was?.live&&x.status==='ended'){
        const ours=endedByUs.current.delete(x.session_id)
        if(!silent&&!ours&&!onScreen){
          if(was.controller&&was.controller!==myId)
            sendNotify(notify,'task_done',{host:label,sessionId:x.session_id,title:x.name,body:who(was.controller,t,me.id)+' · '+t('任务已结束，请查看结果。','The task has ended. Check the outcome.')})
          else if(was.controller===myId||was.recipient===myId||was.claimed_by===myId||tabs.includes(x.session_id))
            sendNotify(notify,'ended',{host:label,sessionId:x.session_id,title:x.name,body:t('连接意外结束，请查看会话。','The session ended unexpectedly. Check the terminal.')})
        }
      }
      const claimable=(!me.owner?x.recipient===me.id:x.recipient==='owner')&&me.role!=='observe'
      const wasClaimable=was?(!me.owner?was.recipient===me.id:was.recipient==='owner'):false
      if(!silent&&x.status==='live'&&claimable&&!x.claimed_by&&(!wasClaimable||was?.claimed_by)&&!onScreen)
        sendNotify(notify,'handoff',{host:label,sessionId:x.session_id,title:x.name,body:t('有任务等待你领取。','A task is waiting for you to claim.')})
    }
    known.current=next
  },[sessions,ready,active,second,tabs,me,hosts,t,notify])
  // 审批徽章（Q24/Q42）：Access 面板打开时由面板自己轮询，这里只在面板
  // 关闭期间低频刷新待审批数；打开即停，避免重复请求。
  useEffect(()=>{
    if(!me.local||panel==='access')return
    let stop=false,timer=0
    const sync=async()=>{
      if(stop)return
      try{const {items}=await call<{items:unknown[]}>('approval_list');if(!stop)countPending(items.length)}catch{/* badge only; the next tick retries */}
      if(!stop)timer=window.setTimeout(sync,5000)
    }
    void sync()
    return ()=>{stop=true;window.clearTimeout(timer)}
  },[me.local,panel,call])
  function toggleSide(){sidebar(!side);inspect(visible=>visible&&(!matchMedia('(max-width:780px)').matches||side))}
  function close(){show(undefined);choose(undefined);ask(undefined)}
  function openPanel(name:Modal,h?:Host){choose(h);show(name);if(matchMedia('(max-width:780px)').matches)sidebar(false)}
  function pick(next?:Session){
    const id=next?.session_id??''
    if(next)openTabs(prev=>prev.includes(id)?prev:[...prev,id])
    activate(id);find(false);findPane(false);if(!next)zoom(false);filter('');report(undefined)
    if(matchMedia('(max-width:780px)').matches)sidebar(false)
    if(!next||matchMedia('(max-width:1000px)').matches)inspect(false)
    close()
  }
  const run=async(fn:()=>Promise<void>)=>{
    if(submitting.current)return
    submitting.current=true;setBusy(true);report(undefined)
    try{await fn()}catch(e){report(e)}finally{submitting.current=false;setBusy(false)}
  }
  async function openHost(h:Host){
    if(!h.unlocked){
      if(me.local)openPanel('host',h)
      else report(new Error(t('请先在执行设备上解锁该主机。','Unlock this host on the execution device first.')))
      return
    }
    close()
    await run(async()=>{
      const next=await call<Session>('open',{host_id:h.id,cols:92,rows:30})
      await refresh();pick(next)
    })
  }

  function closeTab(id:string){
    const index=tabs.indexOf(id)
    const remaining=tabs.filter(x=>x!==id)
    openTabs(remaining)
    if(id===second){setSecond('');findPane(false);if(maximized==='second')expand(null)}
    if(id===active){
      const nextId=remaining[index-1]??remaining[index]??''
      pick(sessions.find(x=>x.session_id===nextId))
    }
  }
  function cycleTab(direction:1|-1){
    const open=tabs.filter(id=>sessions.some(x=>x.session_id===id))
    if(!open.length)return
     const index=open.indexOf(active)
     const currentIndex=index<0?(direction>0?-1:0):index
    const next=open[(currentIndex+direction+open.length)%open.length]
    const session=sessions.find(x=>x.session_id===next)
    if(session)pick(session)
  }
  function toggleSplit(){
    findPane(false)
    if(!split){
      if(!second&&s)setSecond(s.session_id)
    }else expand(null)
    setSplit(!split)
  }
  function closePane(){setSplit(false);setSecond('');expand(null);findPane(false)}
  function openBind(pane:0|1){bindTo(pane);show('bind')}
  function bindSession(x:Session){
    openTabs(prev=>prev.includes(x.session_id)?prev:[...prev,x.session_id])
    if(bindPane===1){setSecond(x.session_id);findPane(false)}else pick(x)
    close()
  }
  function clampRail(px:number){return Math.round(Math.max(200,Math.min(440,px)))}
  function startRail(e:ReactPointerEvent<HTMLDivElement>){
    railDrag.current=true;e.currentTarget.setPointerCapture(e.pointerId)
    setRail(clampRail(e.clientX-e.currentTarget.parentElement!.getBoundingClientRect().left))
  }
  function moveRail(e:ReactPointerEvent<HTMLDivElement>){
    if(!railDrag.current)return
    setRail(clampRail(e.clientX-e.currentTarget.parentElement!.getBoundingClientRect().left))
  }
  function endRail(e:ReactPointerEvent<HTMLDivElement>){
    if(!railDrag.current)return
    railDrag.current=false;e.currentTarget.releasePointerCapture(e.pointerId)
  }
  function keyRail(e:ReactKeyboardEvent<HTMLDivElement>){
    if(e.key!=='ArrowLeft'&&e.key!=='ArrowRight')return
    e.preventDefault()
    const base=rail||(e.currentTarget.previousElementSibling as HTMLElement).offsetWidth
    setRail(clampRail(base+(e.key==='ArrowRight'?16:-16)))
  }
  function showNew(){
    if(!hosts.length&&normal)openPanel('host')
    else openPanel('pick')
  }
  // Q103 片段插入：经 input 通道预填文本，不带换行，回车前不会执行。
  async function prefill(text:string){
    if(!s||s.status!=='live'||!s.can_write)throw new Error(t('请先接管一个活动会话。','Take control of a live session first.'))
    if(/[\r\n]/.test(text))throw new Error(t('片段包含换行，插入后可能立即执行。','This snippet spans multiple lines and would run immediately.'))
    await call('input',{session_id:s.session_id,epoch:s.epoch,data:text})
  }
  function showControl(op:'private'|'close'|'dismiss',item:Session){
    const title=op==='private'?t('设为私密','Make private'):op==='dismiss'?t('清理会话','Clear session'):t('断开 SSH','Disconnect SSH')
    ask({title,ok:title,danger:true,body:op==='private'?t('将立即接管并移除所有 Agent。这个终端之后无法再次分享。','Take control and remove all agents. This session cannot be shared again.'):op==='dismiss'?t('本机将清除此终端画面。','Remove this terminal snapshot.'):t('这会结束远端连接。想让任务继续运行，请仅关闭标签。','This ends the connection. Close the tab to leave work running.'),
      action:async()=>{if(op==='close')endedByUs.current.add(item.session_id);await call(op,{session_id:item.session_id,epoch:item.epoch});await refresh()}})
  }
  useEffect(()=>{
    function keys(e:KeyboardEvent){
      if(document.querySelector('dialog[open]'))return
      if(e.key==='Escape'&&e.target===input.current){filter('');input.current?.blur();return}
      const target=e.target
      const terminalInput=target instanceof HTMLTextAreaElement&&target.classList.contains('xterm-helper-textarea')
      const formField=target instanceof HTMLInputElement||target instanceof HTMLTextAreaElement||target instanceof HTMLSelectElement||target instanceof HTMLElement&&target.isContentEditable
      if(formField&&!terminalInput)return
      const modifier=e.ctrlKey||e.metaKey
      if(modifier&&e.key.toLowerCase()==='f'&&active){e.preventDefault();zoom(false);find(true);return}
      if(modifier&&(e.key==='PageUp'||e.key==='PageDown'||e.key==='Tab')&&tabs.length){e.preventDefault();cycleTab(e.key==='PageUp'||(e.key==='Tab'&&e.shiftKey)?-1:1);return}
      if(modifier&&e.key.toLowerCase()==='w'&&active){e.preventDefault();closeTab(active);return}
      if(modifier&&e.shiftKey&&e.key.toLowerCase()==='t'){e.preventDefault();showNew();return}
      if((e.ctrlKey||e.metaKey)&&e.key.toLowerCase()==='k'){e.preventDefault();zoom(false);sidebar(true);if(matchMedia('(max-width:780px)').matches)inspect(false);window.requestAnimationFrame(()=>input.current?.focus())}
      else if(e.key==='Escape'&&!e.defaultPrevented&&!(e.target instanceof HTMLTextAreaElement)){
        if(matchMedia('(max-width:780px)').matches)sidebar(false)
        inspect(false)
      }
      else if(e.ctrlKey&&e.shiftKey&&e.key==='Enter'&&active){e.preventDefault();zoom(v=>!v)}
    }
    window.addEventListener('keydown',keys);return()=>window.removeEventListener('keydown',keys)
  },[active])
  const shared={call,me,agents,hosts,t,refresh,close}
  const matches=(...values:(string|undefined)[])=>!query||values.join(' ').toLowerCase().includes(query.trim().toLowerCase())
  const treeHosts=hosts.filter(h=>matches(h.name,h.host,h.tags,h.username))
  const treeSessions=sessions.filter(v=>matches(v.name,v.session_id,v.note,v.controller??''))
  const canOpen=me.role!=='observe'
  const controls=s?<SessionControls key={s.session_id} {...{s,t,call,me,refresh}} frame={actualFrame} handoff={()=>openPanel('handoff')}/>:null
  const secondSession=sessions.find(x=>x.session_id===second)
  const secondFrame=secondSession?frames[secondSession.session_id]:undefined
  function paneEmpty(pane:0|1){return <div className="pane-empty"><SquareTerminal size={22}/><p>{t('此窗格还没有绑定会话。','This pane has no session yet.')}</p><button className="primary" onClick={()=>openBind(pane)}><Plus/>{t('选择会话','Choose a session')}</button></div>}
  const flow=s?<>
    {!focus&&<div className="session-top"><i className={'led '+(s.status==='live'?'good':'')}/><b title={s.session_id}>{sessionTarget(s,host)}</b>
      <span className="session-protocol">SSH</span>
      <span className="tag">{s.status==='ended'?t('已结束','Ended'):s.private?t('私密','Private'):s.can_write?t('可输入','In control'):t('旁观','Viewing')}</span>
      <span className="session-state">{sessionLabel(s,t,me)}</span>
      {actualFrame&&<span className="session-grid">{actualFrame.cols}×{actualFrame.rows}</span>}<div className="spacer"/>
      {split&&<IconButton icon={maximized==='main'?Minimize2:Maximize2} label={maximized==='main'?t('恢复布局','Restore layout'):t('最大化窗格','Maximize pane')} onClick={()=>expand(maximized==='main'?null:'main')}/>}
      <>
         {host?.unlocked&&<IconButton icon={FolderOpen} label={t('浏览文件','Browse files')} onClick={()=>openPanel('files',host)}/>}
         <IconButton icon={Ellipsis} label={t('打开会话工具','Open session tools')} onClick={()=>openPanel('tools',host)}/>
        {s.can_write&&<IconButton icon={Unplug} label={t('断开 SSH','Disconnect SSH')} onClick={()=>showControl('close',s)}/>}
        {s.status==='ended'&&me.owner&&recorded.has(s.session_id)&&<button className="quiet" onClick={()=>setReplay(s.session_id)}>{t('回放','Replay')}</button>}
        {s.status==='ended'&&me.owner&&<button className="quiet" onClick={()=>showControl('dismiss',s)}>{t('清理会话','Clear session')}</button>}
      </>
    </div>}
    {!focus&&controls}
    <Suspense fallback={<div className="waiting"><Spin/></div>}><TerminalPane key={s.session_id} session={s} call={call} onFrame={f=>setFrames(prev=>({...prev,[f.session_id]:f}))} onError={report} en={en} search={search} onHideSearch={()=>find(false)} focusId={s.epoch} enabled={!panel&&!confirm&&!offline} sync={true}
      onRetake={me.owner&&s.can_write?()=>run(async()=>{await call('takeover',{session_id:s.session_id,epoch:s.epoch});await refresh()}):undefined}/></Suspense>
  </>:paneEmpty(0)
  const secondFlow=secondSession?<>
    <div className="pane-head"><i className={'led '+(secondSession.status==='live'?'good':'')}/><b title={secondSession.session_id}>{sessionTarget(secondSession,hosts.find(h=>h.id===secondSession.host_id))}</b>
      <span className="session-protocol">SSH</span>
      <span className="tag">{secondSession.status==='ended'?t('已结束','Ended'):secondSession.private?t('私密','Private'):secondSession.can_write?t('可输入','In control'):t('旁观','Viewing')}</span><span className="session-state">{sessionLabel(secondSession,t,me)}</span>{secondFrame&&<span className="session-grid">{secondFrame.cols}×{secondFrame.rows}</span>}<div className="spacer"/>
      <IconButton icon={Search} aria-pressed={paneSearch} label={t('查找此窗格输出','Search this pane')} onClick={()=>findPane(!paneSearch)}/>
      <IconButton icon={SquareTerminal} label={t('更换右侧会话','Change right-pane session')} onClick={()=>openBind(1)}/>
      <IconButton icon={maximized==='second'?Minimize2:Maximize2} label={maximized==='second'?t('恢复布局','Restore layout'):t('最大化窗格','Maximize pane')} onClick={()=>expand(maximized==='second'?null:'second')}/>
      <IconButton icon={X} label={t('关闭窗格','Close pane')} onClick={closePane}/>
    </div>
    <Suspense fallback={<div className="waiting"><Spin/></div>}><TerminalPane key={'second:'+secondSession.session_id} session={secondSession} call={call} onFrame={f=>setFrames(prev=>({...prev,[f.session_id]:f}))} onError={report} en={en} search={paneSearch} onHideSearch={()=>findPane(false)} focusId={secondSession.epoch} enabled={!panel&&!confirm&&!offline} sync={false}
      onRetake={me.owner&&secondSession.can_write?()=>run(async()=>{await call('takeover',{session_id:secondSession.session_id,epoch:secondSession.epoch});await refresh()}):undefined}/></Suspense>
  </>:paneEmpty(1)

  return <main className={'shell '+(pro?'professional ':'')+(focus?'focus':'')} style={rail?({'--rail':rail+'px'} as CSSProperties):undefined}>
    {!focus&&<header className="bar" data-tauri-drag-region={native?'deep':undefined}>
      <button className="brand" onClick={()=>pick()}><img src="./icon.png" alt=""/>Nyoru</button>
      <IconButton icon={PanelLeft} aria-expanded={side} label={t('切换侧栏','Toggle sidebar')} onClick={toggleSide}/>
      <span className="device-name">{peer?<Link2/>:native?<Monitor/>:<Globe/>}{peer||(native?t('本机工作区','Local workspace'):t('网页工作区','Web workspace'))}</span>
      <div className="spacer"/>
      {peer&&<button className="quiet" onClick={leave}>{t('返回本机','Back to local')}</button>}
      <IconButton icon={CircleHelp} label={t('帮助','Help')} onClick={()=>openPanel('help')}/>
      <IconButton icon={Settings2} label={t('设置','Settings')} onClick={()=>openPanel('settings')}/>
      {native&&<WindowControls t={t}/>}
    </header>}
    <div className="panes">
      {!focus&&side&&<><button className="scrim" aria-hidden="true" tabIndex={-1} onClick={toggleSide}/><aside className="rail">
        <div className="drawer-heading"><b>{t('工作区','Workspace')}</b><IconButton icon={X} label={t('收起侧栏','Hide sidebar')} onClick={toggleSide}/></div>
        <label className="filter"><Search/><input placeholder={t('查找主机或会话','Find host or session')} ref={input} value={query} onChange={e=>filter(e.target.value)}/>{query?<IconButton icon={X} label={t('清空','Clear')} onClick={()=>filter('')}/>:<kbd>Ctrl K</kbd>}</label>
        <button className="nav" onClick={()=>openPanel('tools',host)}><Ellipsis/>{t('工具','Tools')}<small>{pendingCount>0?pendingCount:''}</small></button>
        <section className="tree">
          <h3>{t('终端会话','Sessions')}<small>{sessions.length}</small>{canOpen&&<IconButton label={t('新建终端','New terminal')} icon={Plus} onClick={showNew}/>}</h3>
          {treeSessions.map(x=><button key={x.session_id} className={'nav tree-entry '+(active===x.session_id?'active':'')} onClick={()=>pick(x)} title={x.session_id}>
            <SquareTerminal/><span>{x.name}<small>{x.session_id.slice(0,6)} · {x.status==='live'?who(x.controller,t,me.id):t('已结束','Ended')}</small></span><i className={'led '+(x.status==='live'?'good':'')}/>
          </button>)}
          {!treeSessions.length&&<p>{query?t('没有匹配项','No matches'):t('连接后会话会显示在这里','Sessions appear after connecting.')}</p>}
          <><h3>{t('主机','Hosts')}<small>{hosts.length}</small>{normal&&<IconButton label={t('添加主机','Add host')} icon={Plus} onClick={()=>openPanel('host')}/>}{normal&&<IconButton label={t('从配置导入主机','Import hosts from config')} icon={FileDown} onClick={()=>openPanel('import')}/>} {!normal&&<IconButton disabled label={t('导入需要在登录的本机工作区进行','Import requires a signed-in local workspace')} icon={FileDown}/>}</h3>
          {treeHosts.map(h=><div key={h.id} className="host-row"><button className="nav tree-entry" title={h.name} onClick={()=>{const match=sessions.find(x=>x.host_id===h.id&&x.status==='live');if(match)pick(match);else if(canOpen)void openHost(h);else openPanel('options',h)}}>
            {h.unlocked?<Server/>:<Lock/>}<span>{h.name}<small>{(h.jump?.length?h.jump.map(j=>hosts.find(x=>x.id===j)?.name||j.slice(0,8)).reverse().join('→')+'→':'')+(h.host?h.username+'@'+h.host:h.tags||h.id.slice(0,8))}</small></span></button><IconButton icon={Ellipsis} label={t('主机详情','Host details')+' '+h.name} onClick={()=>openPanel('options',h)}/></div>)}
          {!treeHosts.length&&(normal&&!query?<button className="nav add-small" onClick={()=>openPanel('host')}><Plus/>{t('添加第一台主机','Add a host')}</button>:<p>{t('没有匹配的主机','No matching hosts')}</p>)}</>
        </section>
        <div className="rail-bottom">
          {inbox.length>0&&<button className="nav" onClick={()=>openPanel('inbox')}><ArrowRightLeft/>{t('交接收件箱','Handoff inbox')}<small className="amber">{inbox.length}</small></button>}
          {me.local&&<button className="nav" onClick={()=>openPanel('access')}><KeyRound/>{t('访问与授权','Access & grants')}{pendingCount>0&&<small className="amber">{pendingCount}</small>}</button>}
          {normal&&<button className="nav" onClick={()=>openPanel('pair')}><Link2/>{t('设备配对','Pair devices')}</button>}
          {me.local&&<button className="nav" onClick={()=>openPanel('history')}><History/>{t('操作记录','Activity')}</button>}
          {!me.local&&<button className="nav" onClick={leave}><LogOut/>{peer?t('返回本机','Back to local'):t('退出登录','Sign out')}</button>}
        </div>
      </aside><div className="rail-resize" role="separator" aria-orientation="vertical" tabIndex={0} aria-label={t('拖拽或用方向键调整侧栏宽度','Drag or use arrow keys to resize the sidebar')} onPointerDown={startRail} onPointerMove={moveRail} onPointerUp={endRail} onKeyDown={keyRail}/></>}
      <section className="studio">
        {!focus&&<nav className="tabline">
          <div className="tablist" ref={tabList}>
            {!s&&<div className="tab selected"><button onClick={()=>pick()}><Home/>{t('开始','Home')}</button></div>}
            {tabs.map(id=>{const x=sessions.find(v=>v.session_id===id);return x?<div className={'tab '+(active===id?'selected':'')} data-state={x.status} key={id}><button aria-current={active===id?'page':undefined} title={sessionTarget(x,hosts.find(h=>h.id===x.host_id))} onClick={()=>pick(x)}><SquareTerminal/><span>{x.name}</span><i className={'tab-state '+(x.status==='live'?'live':'ended')} aria-hidden="true"/></button><IconButton icon={X} label={t('关闭标签','Close tab')+' '+x.name} onClick={e=>{e.stopPropagation();closeTab(id)}}/></div>:null})}
          </div>
          {canOpen&&<IconButton label={t('新建连接','New connection')} icon={Plus} onClick={showNew}/>}
          <div className="spacer"/>
          {s&&<><IconButton icon={Columns2} aria-pressed={split} label={t('分屏','Split view')} onClick={toggleSplit}/><IconButton icon={Search} label={t('查找终端输出','Search terminal')} onClick={()=>find(!search)}/><IconButton icon={Maximize2} label={t('专注模式','Focus mode')} onClick={()=>zoom(true)}/><IconButton icon={PanelRight} aria-expanded={inspector} label={t('会话详情','Session details')} onClick={()=>inspect(!inspector)}/></>}
        </nav>}
        {focus&&<div className="focus-tools"><IconButton className="exit-focus" icon={Minimize2} label={t('退出专注','Exit focus')} onClick={()=>zoom(false)}/>{native&&<WindowControls t={t}/>}</div>}
        {fault!=null&&<div role="alert" className="flash"><p>{describe(fault,t)}</p><IconButton icon={X} label={t('关闭提示','Dismiss')} onClick={()=>report(undefined)}/></div>}
        {!ready?<div className="waiting"><Spin/>{offline?t('无法读取工作区，正在重连','Workspace offline. Reconnecting…'):t('读取工作区…','Loading workspace…')}</div>:!s&&!split?<div className="welcome">
          <div className="welcome-intro"><img className="welcome-mark" src="./icon.png" alt=""/><div><span className="eyebrow"><i/>{peer?'REMOTE SSH':'NYORU SSH'}</span>
            <h1>{t('打开一个终端','Open a terminal')}</h1>
            <p>{t('从最近主机继续，或输入新的 SSH 连接。','Resume a host or open a new SSH connection.')}</p></div>
            <div className="row actions">{normal&&<button className="primary" onClick={()=>openPanel('host')}><Plus/>{t('新建 SSH 连接','New SSH connection')}</button>}
            {!me.owner&&canOpen&&<button className="primary" onClick={showNew}><Plus/>{t('新建终端','New terminal')}</button>}</div>
          </div>
          <div className="welcome-list"><h2>{sessions.length?t('继续上次的会话','Resume a session'):t('最近主机','Recent hosts')}</h2>
            {sessions.slice(0,4).map(x=><button className="shortcut" key={x.session_id} onClick={()=>pick(x)}><SquareTerminal/><b>{x.name}</b><small>{x.status==='ended'?t('已结束','Ended'):who(x.controller,t,me.id)}</small><ChevronRight/></button>)}
            {!sessions.length&&hosts.slice(0,4).map(h=><button className="shortcut" key={h.id} onClick={()=>void openHost(h)}><Server/><b>{h.name}</b><small>{h.host?`${h.username}@${h.host}`:t('需要配置','Needs setup')}</small><ChevronRight/></button>)}
          </div>
        </div>:split&&!focus?<div className="split">
          <div className={'split-pane'+(maximized==='second'?' off':'')}>{flow}</div>
          <div className={'split-pane'+(maximized==='main'?' off':'')}>{secondFlow}</div>
        </div>:flow}
      </section>
      {s&&inspector&&!focus&&<><button className="scrim right" aria-hidden="true" tabIndex={-1} onClick={()=>inspect(false)}/><aside className="details">
        <header className="between"><h2>{t('会话详情','Session details')}</h2><IconButton label={t('收起详情','Hide details')} icon={PanelRight} onClick={()=>inspect(false)}/></header>
        <div className="controller"><span className="monogram">{who(s.controller,t,me.id).slice(0,1)}</span><div><small>{t('当前控制者','In control')}</small><b>{s.status==='ended'?t('已结束','Ended'):who(s.controller,t,me.id)}</b></div></div>
        <dl><dt>{t('会话','Session')}</dt><dd><code>{s.session_id.slice(0,9)}</code><CopyText value={s.session_id} t={t}/></dd>
        <dt>{t('控制代次','Epoch')}</dt><dd>#{s.epoch}</dd><dt>{t('接收者','Recipient')}</dt><dd>{s.recipient?who(s.recipient,t,me.id):'—'}</dd></dl>
        {s.note&&<section><h3>{t('交接说明','Handoff note')}</h3><p className="preserve">{s.note}</p></section>}
        <section className="trail"><h3>{t('协作记录','Session activity')}</h3>
          {actualFrame?.events.slice(-8).reverse().map((event,i)=><div key={i}><i/><span><b>{who(event.actor,t,me.id)}</b> {eventName(event.op,t)}</span><time>{timeOf(event.time)}</time></div>)}
        </section>
      </aside></>}
    </div>
    {replay&&<Recording sessionId={replay} call={call} t={t} close={()=>setReplay(undefined)}/>}
    {confirm?<Confirm info={confirm} close={close} t={t}/>:<>
      {panel==='tools'&&<Dialog t={t} close={close} title={t('工具','Tools')}><div className="tool-menu">
        {host?.unlocked&&<button onClick={()=>openPanel('files',host)}><FolderOpen/>{t('浏览文件','Browse files')}<ChevronRight/></button>}
        {normal&&host?.unlocked&&<button onClick={()=>openPanel('resources',host)}><Gauge/>{t('查看资源','View resources')}<ChevronRight/></button>}
        {host&&<button onClick={()=>openPanel('notes',host)}><BookOpen/>{t('主机记忆','Host memory')}<ChevronRight/></button>}
        {s&&me.local&&!s.private&&s.status==='live'&&<button onClick={()=>openPanel('share')}><Users/>{t('管理旁观者','Manage viewers')}<ChevronRight/></button>}
        {s&&me.owner&&!s.private&&s.status==='live'&&<button onClick={()=>showControl('private',s)}><ShieldCheck/>{t('设为私密','Make private')}<ChevronRight/></button>}
        {s&&s.can_write&&<button className="danger-row" onClick={()=>showControl('close',s)}><Unplug/>{t('断开 SSH','Disconnect SSH')}<ChevronRight/></button>}
        {normal&&<button onClick={()=>openPanel('snippets')}><ClipboardList/>{t('命令片段','Snippets')}<ChevronRight/></button>}
        <button onClick={()=>openPanel('inbox')}><ArrowRightLeft/>{t('交接收件箱','Handoff inbox')}<small>{inbox.length}</small><ChevronRight/></button>
        {normal&&<button onClick={()=>openPanel('access')}><KeyRound/>{t('访问与授权','Access & grants')}<small>{pendingCount||''}</small><ChevronRight/></button>}
        {normal&&<button onClick={()=>openPanel('pair')}><Link2/>{t('设备配对','Pair devices')}<ChevronRight/></button>}
        {me.local&&<button onClick={()=>openPanel('history')}><History/>{t('操作记录','Activity')}<ChevronRight/></button>}
      </div></Dialog>}
      {panel==='access'&&me.local&&<Access {...shared}/>}
      {panel==='pair'&&normal&&<Pairing {...shared} onConnect={onPeer}/>}
      {panel==='history'&&me.local&&<HistoryDialog {...shared}/>}
      {panel==='host'&&normal&&<HostDialog {...shared} hosts={hosts} host={selected} done={async(h,go)=>{close();await refresh().catch(report);if(go)await openHost(h)}}/>}
      {panel==='import'&&normal&&<ImportDialog {...shared}/>}
      {panel==='snippets'&&normal&&<Snippets {...shared} session={s} onInsert={prefill}/>}
      {panel==='notes'&&selected&&<Notes {...shared} hostId={selected.id} sessionId={selected.id===s?.host_id?s.session_id:undefined}/>}
      {panel==='files'&&<Files {...shared} host={selected}/>}
      {panel==='resources'&&normal&&<Resources {...shared} host={selected}/>}
      {(panel==='share'||panel==='handoff')&&s&&<Share {...shared} s={s} handoff={panel==='handoff'}/>}
      {panel==='pick'&&<Dialog t={t} close={close} title={t('新建终端','New terminal')}><div className="stack">
        {hosts.map(h=><button key={h.id} className="between" onClick={()=>openHost(h)}>{h.unlocked?<Server/>:<Lock/>}{h.name}<ChevronRight/></button>)}
        {!hosts.length&&<p>{t('尚无已授权的主机。','No hosts available.')}</p>}
        {normal&&<button className="primary" onClick={()=>openPanel('host')}><Plus/>{t('添加 SSH 主机','Add SSH host')}</button>}
      </div></Dialog>}
      {panel==='inbox'&&<Dialog t={t} close={close} title={t('交接收件箱','Handoff inbox')}><div className="stack">
        {!inbox.length&&<p>{t('没有待接手的任务。对方把终端交给你后，它会出现在这里。','No pending tasks. Sessions offered to you will appear here.')}
        </p>}
        {inbox.map(x=><button className="handoff-inbox-item" key={x.session_id} onClick={()=>pick(x)}><Eye/><span><b>{x.name}</b><small>{sessionTarget(x,hosts.find(h=>h.id===x.host_id))} · {t('控制者','from')} {who(x.controller,t,me.id)}</small><small className="preserve">{x.note}</small></span><i>{t('先读屏','Read first')}<ChevronRight/></i></button>)}
      </div></Dialog>}
      {panel==='bind'&&<Dialog t={t} close={close} title={bindPane?t('为右侧窗格选择会话','Choose a session for the right pane'):t('为此窗格选择会话','Choose a session for this pane')}><div className="stack">
        {sessions.map(x=><button key={x.session_id} className="between" onClick={()=>bindSession(x)}><SquareTerminal/>{x.name}<small>{x.status==='live'?who(x.controller,t,me.id):t('已结束','Ended')}</small><ChevronRight/></button>)}
        {!sessions.length&&<p>{t('还没有会话。先新建一个终端。','No sessions yet. Open a terminal first.')}</p>}
      </div></Dialog>}
      {panel==='options'&&selected&&<Dialog t={t} close={close} title={selected.name}><div className="stack">
        {selected.host&&<p>{selected.username}@{selected.host} · {selected.port}<br/><code>{selected.fingerprint}</code></p>}
        <div className="row"><code>{selected.id}</code><CopyText value={selected.id} t={t}/></div>
        {selected.tags&&<p>{selected.tags}</p>}
        <GroupField {...shared} host={selected}/>
        {normal&&me.owner&&<ForwardField {...shared} host={selected}/>}
        {normal&&me.owner&&<ReminderField {...shared} host={selected} hosts={hosts}/>}
        {canOpen&&<button className="primary" disabled={!selected.unlocked&&!normal} onClick={()=>openHost(selected)}><SquareTerminal/>{selected.unlocked?t('新建终端','New terminal'):t('解锁凭据','Unlock credentials')}</button>}
        <button onClick={()=>openPanel('notes',selected)}><BookOpen/>{t('主机记忆','Host memory')}</button>
        {selected.unlocked&&<button onClick={()=>openPanel('files',selected)}><FolderOpen/>{t('浏览文件','Browse files')}</button>}
        {normal&&selected.unlocked&&<button onClick={()=>run(async()=>{close();await call('lock',{host_id:selected.id});await refresh()})}><Lock/>{t('锁定凭据，保留已有连接','Lock credentials, keep existing sessions')}</button>}
        {normal&&<button className="danger" onClick={()=>ask({title:t('移除主机','Forget host'),body:t('删除本机的主机资料、凭据和维护笔记。此主机 ID 将不再接受同步。','Delete this profile, credentials and notes on this device. Future syncs for this ID will be blocked.'),ok:t('移除','Remove'),danger:true,action:async()=>{await call('forget_host',{host_id:selected.id});await refresh()}})}>{t('移除主机','Forget host')}</button>}
      </div></Dialog>}
      {panel==='settings'&&<Dialog t={t} close={close} title={t('设置','Settings')}><div className="stack">
        <div className="between"><b>Nyoru v{me.version}</b><span>{accountLabel(me,t)}</span></div>
        <div className="between"><span>{t('语言','Language')}</span><button onClick={changeLang}><Languages/>{en?'简体中文':'English'}</button></div>
        <div className="between"><span>{t('配色','Color theme')}</span><button onClick={theme}>{pro?t('专业主题','Professional'):t('夜猫主题','Night cat')}</button></div>
        <div className="between"><span>{t('桌面通知','Desktop notifications')}</span><button aria-pressed={notify.desktop} onClick={()=>{const next={...notify,desktop:!notify.desktop};if(next.desktop)void askNotifyPermission().then(()=>{setNotify(next);saveNotifyPrefs(next)});else{setNotify(next);saveNotifyPrefs(next)}}}><Bell/>{notify.desktop?t('已开启','On'):t('已关闭','Off')}</button></div>
        <label>{t('Webhook 地址（可选）','Webhook URL (optional)')}<input type="url" placeholder="https://" spellCheck={false} value={notify.webhook} onChange={e=>{const next={...notify,webhook:e.target.value};setNotify(next);saveNotifyPrefs(next)}}/><small>{t('任务事件会以 JSON（类型、主机、会话 ID、时间）POST 到此地址，失败时不重试。','Task events are POSTed here as JSON: type, host, session ID and time. Failures are never retried.')}</small></label>
        {me.owner&&<BackupField {...shared}/>}
        {me.local?<><button onClick={()=>openPanel('access')}><Globe/>{t('管理 Web 入口与授权','Manage web access')}</button>
        <p>{t('关闭窗口后，后台仍会持有 SSH 连接和已解锁的凭据。','After you close the window, the Worker keeps SSH sessions and unlocked credentials.')}</p>
        <button className="danger" onClick={()=>ask({title:t('退出后台','Stop background services'),body:t('需要先断开所有 SSH 终端。退出后会清空内存凭据，配对失效。','Disconnect active SSH sessions first. Stopping clears in-memory credentials and pairing.'),ok:t('退出后台','Stop services'),danger:true,action:async()=>{for(const x of sessions)if(x.status==='live')endedByUs.current.add(x.session_id);await call('shutdown');stopped()}})}><Power/>{t('退出后台','Stop services')}</button></>:<button onClick={leave}><LogOut/>{peer?t('返回本机','Back to local'):t('退出登录','Sign out')}</button>}
      </div></Dialog>}
      {panel==='help'&&<Dialog t={t} close={close} title={t('使用说明','Help')}><div className="stack">
        <p>{t('关掉标签只会离开视图。要结束连接，先接管，再点断开 SSH。停止输入超过租约时，程序仍会运行。','Closing a tab leaves the session running. Take control and disconnect SSH to end it. The program can keep running after a lease expires.')}</p>
        <div className="between"><kbd>Ctrl K</kbd>{t('查找主机和会话','Find host and session')}</div>
        <div className="between"><kbd>Ctrl F</kbd>{t('查找当前终端输出','Find in the active terminal')}</div>
        <div className="between"><kbd>Ctrl Tab</kbd>{t('切换下一个会话标签','Switch to the next session tab')}</div>
        <div className="between"><kbd>Ctrl W</kbd>{t('关闭当前标签，不断开连接','Close the tab without disconnecting')}</div>
        <div className="between"><kbd>Ctrl Shift T</kbd>{t('新建 SSH 会话','Open a new SSH session')}</div>
        <div className="between"><kbd>Ctrl Shift Enter</kbd>{t('切换专注模式','Toggle focus mode')}</div>
        <div className="between"><kbd>Ctrl Shift C</kbd>{t('复制终端选区','Copy the terminal selection')}</div>
        <div className="between"><kbd>Ctrl Shift V</kbd>{t('粘贴，多行时预览','Paste with multiline review')}</div>
        <p>{t('在访问与授权中给每个 Agent 单独签发令牌。接手前先检查画面和说明，不要把凭据粘贴到共享终端。','Grant a separate token to each agent. Review the screen and note before accepting. Keep credentials out of shared terminals.')}</p>
      </div></Dialog>}
    </>}
  </main>
}
