import {useEffect,useState} from 'react'
import {Copy,Minus,Plus,Square,X} from 'lucide-react'
import {desktopWindow,timeOf,who,type Host,type Identity,type Reminder,type Session,type Text} from './api'
import {IconButton,useRun,type Shared} from './ui'

export function TagsField({call,t,refresh,me,host}:Shared&{host:Host}) {
  const [draft,edit]=useState(host.tags||'')
  const {run,busy,error}=useRun(t)
  const save=async(clear?:boolean)=>{await call('set_host_tags',{host_id:host.id,tags:clear?'':draft});await refresh()}
  return <div className="stack tight">
    <div className="between"><b>{t('标签','Tags')}</b>{!me.owner&&host.tags&&<span className="tag">{host.tags}</span>}</div>
    {me.owner?<div className="fields"><input value={draft} maxLength={500} disabled={busy} placeholder={t('可选，用逗号分隔','Optional, comma separated')} onChange={e=>edit(e.target.value)}/>
      <button disabled={busy} onClick={()=>run(()=>save())}>{t('保存','Save')}</button>
      {host.tags&&<button disabled={busy} onClick={()=>run(async()=>{edit('');await save(true)})}>{t('清除','Clear')}</button>}</div>
      :host.tags&&<small>{host.tags}</small>}
    {error}
  </div>
}
export function GroupField({call,t,refresh,me,host}:Shared&{host:Host}) {
  const group=host.group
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
export function ForwardField({call,t,host}:Shared&{host:Host}) {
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
export function ReminderField({call,t,host,hosts}:Shared&{host:Host;hosts:Host[]}) {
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
export type BackupConfig={enabled:boolean;dir:string;interval_hours:number;keep:number;last_run:number|null;last_result:string|null;last_path:string|null}
export function BackupField({call,t,me}:Shared) {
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
export function accountLabel(me:Identity,t:Text) {
  return me.local?t('本机所有者','Local owner'):me.owner?t('网页所有者','Web owner'):me.id
}
export function preference(name:string,fallback:string){
  try{return localStorage.getItem('nyoru.'+name)??fallback}catch{return fallback}
}
export function save(name:string,value:string){
  try{localStorage.setItem('nyoru.'+name,value)}catch{/* optional preferences */}
}
export type SavedLayout={tabs?:unknown;active?:unknown;split?:unknown;second?:unknown;maximized?:unknown}
export function readLayout(id:string){
  try{
    const raw=localStorage.getItem('nyoru.layout.'+id)
    if(!raw)return
    const saved=JSON.parse(raw) as SavedLayout
    return saved&&typeof saved==='object'?saved:undefined
  }catch{return}
}

export function sessionTarget(session:Session,host?:Host) {
  if(host?.host)return `${host.username?host.username+'@':''}${host.host}${host.port&&host.port!==22?':'+host.port:''}`
  return session.name
}

export function sessionLabel(session:Session,t:Text,me:Identity) {
  if(session.status==='ended')return t('已结束','Ended')
  if(session.can_write)return t('输入已启用','Input enabled')
  if(session.claimed_by)return t('等待确认','Waiting for confirmation')
  if(session.recipient)return t('等待接手','Ready to claim')
  return t('旁观中','View only')+' · '+who(session.controller,t,me.id)
}

export function WindowControls({t}:{t:Text}) {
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

