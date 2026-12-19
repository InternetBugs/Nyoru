import {useEffect, useState} from 'react'
import {Pencil, Plus, ShieldCheck, Users} from 'lucide-react'
import {type Identity, type Rpc, type Text} from './api'
import {CopyText, IconButton, Spin, useRun} from './ui'

// Q63 joint recovery. Contract fixed with the Rust side (recovery ops):
// recovery_list -> {device,configured,workspace,devices:[{id,label}],required,ready,requests,intakes,managed};
// recovery_set {workspace?,devices:[{id,label?}],required} is owner-only. Device ids are
// 64-char lowercase hex device fingerprints; candidates come from the paired peer (peer_info.peer_device).
type RecoveryDevice={id:string;label?:string|null}
type RecoveryRequest={workspace:string;intake:string;device:string;asker:string;created:number;confirmed:boolean}
type RecoveryIntake={id:string;workspace:string;device:string;confirmed:string[];granted:boolean;created:number}
type RecoveryManaged={workspace:string;intake:string;device:string;granted_by:string;created:number}
type Recovery={
  device:string
  configured:boolean
  workspace:string|null
  devices:RecoveryDevice[]
  required:number
  ready:boolean
  requests:RecoveryRequest[]
  intakes:RecoveryIntake[]
  managed:RecoveryManaged[]
}
const hex64=/^[0-9a-f]{64}$/
const hasStr=(v:unknown,k:string) => typeof v==='object'&&v!=null&&typeof (v as Record<string,unknown>)[k]==='string'
const isRequest=(v:unknown):v is RecoveryRequest => hasStr(v,'intake')&&hasStr(v,'device')&&hasStr(v,'asker')&&typeof (v as RecoveryRequest).confirmed==='boolean'
const isIntake=(v:unknown):v is RecoveryIntake => hasStr(v,'id')&&hasStr(v,'device')&&Array.isArray((v as RecoveryIntake).confirmed)
const isManaged=(v:unknown):v is RecoveryManaged => hasStr(v,'workspace')&&hasStr(v,'device')
function listed<T>(v:unknown,is:(x:unknown)=>x is T):T[] {return Array.isArray(v)?v.filter(is):[]}
const name=(d:RecoveryDevice) => d.label||d.id
const brief=(id:string) => id.slice(0,10)+'…'

export function RecoverySection({call,t,me}:{call:Rpc;t:Text;me:Identity}) {
  const [state,setState]=useState<Recovery>()
  const [editing,edit]=useState(false)
  const [picked,select]=useState<RecoveryDevice[]>([])
  const [required,setRequired]=useState(2)
  const [id,editId]=useState('')
  const [label,editLabel]=useState('')
  const [workspace,editWorkspace]=useState('')
  const [peer,pairedDevice]=useState<string>()
  const {run,busy,error}=useRun(t)
  useEffect(()=>{void run(async()=>{
    setState(await call<Recovery>('recovery_list'))
    // Candidates come from the current peer pairing; only the local owner can read it.
    try{const pid=(await call<{peer_device?:string|null}>('peer_info'))?.peer_device;if(typeof pid==='string'&&hex64.test(pid))pairedDevice(pid)}catch{/* web owners add devices by id instead */}
  })},[])
  const startEdit=()=>{
    select(state?.devices??[])
    setRequired(state&&state.required>0?state.required:2)
    editWorkspace(state?.workspace??'')
    edit(true)
  }
  const toggle=(d:RecoveryDevice,on:boolean)=>{
    const next=on?[...picked.filter(x=>x.id!==d.id),d]:picked.filter(x=>x.id!==d.id)
    select(next)
    if(required>next.length)setRequired(Math.max(next.length,2))
  }
  const add=()=>{
    const trimmed=id.trim().toLowerCase()
    if(!hex64.test(trimmed)||picked.some(d=>d.id===trimmed))return
    toggle({id:trimmed,label:label.trim()||undefined},true)
    editId('');editLabel('')
  }
  const known=[...new Map([...(state?.devices??[]),...(peer?[{id:peer}]:[]),...picked].map(d=>[d.id,d])).values()]
  const open=state?listed(state.requests,isRequest).filter(r=>!r.confirmed):[]
  const intakes=state?listed(state.intakes,isIntake).filter(i=>!i.granted):[]
  const managed=state?listed(state.managed,isManaged):[]
  return <div className="stack tight recovery">
    <div className="between"><h3><Users/>{t('联合恢复','Joint recovery')}</h3>
      {me.owner&&!editing&&<IconButton icon={Pencil} label={t('编辑配置','Edit setup')} onClick={startEdit}/>}</div>
    {busy&&!editing&&<Spin/>}
    {state&&<div className="row"><small>{t('本机设备','This device')}</small><code title={state.device}>{brief(state.device)}</code>
      {state.workspace&&<><small>· {t('受保护工作区','Protected workspace')}</small><code>{state.workspace}</code><CopyText key={state.workspace} value={state.workspace} t={t}/></>}</div>}
    {open.length>0&&<p className="amber">{t('待本机确认的恢复请求','Recovery requests awaiting this device’s confirmation')} · {open.map(r=><code key={r.intake} title={`${r.asker} → ${r.device} · ${new Date(r.created*1000).toLocaleString()}`}>{brief(r.asker)}→{brief(r.device)}</code>)}</p>}
    {intakes.length>0&&<p className="amber">{t('进行中的设备接入','Device intakes in progress')} · {intakes.map(i=><code key={i.id} title={`${i.device} · ${i.confirmed.length}/${state?.required}`}>{brief(i.device)} {i.confirmed.length}/{state?.required}</code>)}</p>}
    {managed.length>0&&<p className="mint">{t('已认领的管理身份','Claimed management identities')} · {managed.map(m=><code key={m.workspace+m.intake} title={`${m.device} · ${m.granted_by}`}>{m.workspace}</code>)}</p>}
    {state&&editing?<form className="stack tight" onSubmit={e=>{e.preventDefault();void run(async()=>{
      await call('recovery_set',{workspace:state.workspace??(workspace.trim()||undefined),devices:picked.map(d=>d.label?{id:d.id,label:d.label}:{id:d.id}),required})
      edit(false)
      setState(await call<Recovery>('recovery_list'))
    })}}>
      {state.workspace?<div className="row"><small>{t('受保护工作区','Protected workspace')}</small><code>{state.workspace}</code></div>:
      <label>{t('受保护工作区 ID','Protected workspace ID')}<input value={workspace} maxLength={96} placeholder={t('留空自动生成','Leave blank to generate')} onChange={e=>editWorkspace(e.target.value)}/></label>}
      {!state.workspace&&workspace.trim()&&<small className="amber">{t('各指定设备必须使用同一个工作区 ID 配置，才能互相认可。','All designated devices must be configured with the same workspace ID to recognize each other.')}</small>}
      <div className="stack tight">{known.map(d=><label className="check" key={d.id}><input type="checkbox" checked={picked.some(x=>x.id===d.id)} onChange={e=>toggle(d,e.target.checked)}/>{name(d)}{d.label&&<small>{d.id}</small>}</label>)}</div>
      <div className="fields">
        <label>{t('设备 ID','Device ID')}<input value={id} maxLength={64} placeholder="64-hex" onChange={e=>editId(e.target.value)}/></label>
        <label>{t('设备名','Device label')}<input value={label} maxLength={68} onChange={e=>editLabel(e.target.value)}/></label>
      </div>
      <button type="button" disabled={busy} onClick={add}><Plus/>{t('添加设备','Add device')}</button>
      {!hex64.test(id.trim().toLowerCase())&&id.trim()&&<small className="amber">{t('设备 ID 是 64 位小写十六进制指纹，可在对端的「设备配对」中查看。','Device ids are 64-char lowercase hex fingerprints, shown in the peer’s Device pairing.')}</small>}
      <div className="fields"><label>{t('所需确认数','Confirmations required')}<select value={required} onChange={e=>setRequired(Number(e.target.value))}>
        {Array.from({length:Math.max(picked.length-1,0)},(_,i)=>i+2).map(n=><option key={n} value={n}>{n}</option>)}</select></label></div>
      <p className="tip"><ShieldCheck/>{t('恢复设备仅在管理权恢复时联合确认：达到所需数量的设备共同确认后，新设备才能加入工作区。需 2–8 台设备。','Recovery devices confirm jointly only for management recovery: a new device can join the workspace after the required number confirm. Use 2–8 devices.')}</p>
      <footer><button type="button" disabled={busy} onClick={()=>edit(false)}>{t('取消','Cancel')}</button><button className="primary" disabled={picked.length<2||picked.length>8||required<2||required>picked.length||busy}>{t('保存配置','Save setup')}</button></footer>
    </form>:state&&<>
      {!state.configured&&<p className="amber">{t('未配置联合恢复：建议指定三台可信设备，任意两台可联合确认。','Joint recovery is not configured. Designate three trusted devices; any two of them can confirm together.')}</p>}
      {state.configured&&<>
        <div className="state"><span>{t(`${state.devices.length} 台设备 · 需 ${state.required} 台联合确认`,`${state.devices.length} device${state.devices.length===1?'':'s'} · ${state.required} joint confirmation${state.required===1?'':'s'} required`)}</span>
          <span className={state.ready?'mint':'amber'}>{state.ready?t('已就绪','Ready'):t('未就绪','Not ready')}</span></div>
        <div className="devices">{state.devices.map(d=><span className="tag" key={d.id} title={d.id}>{name(d)}</span>)}</div>
        {!state.ready&&<small className="amber">{t('设备数量不足：联合恢复在确认设备达到所需数量前不会生效。','Not enough devices: joint recovery stays inactive until the required number of devices is designated.')}</small>}
      </>}
    </>}
    {error}
  </div>
}
