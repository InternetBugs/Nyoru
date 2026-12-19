import {useCallback,useEffect,useState} from 'react'
import {ArrowDown,ArrowUp,RotateCcw} from 'lucide-react'
import {Fault,describe,type Host,type ResourceSample} from './api'
import {Dialog,Spin,type Shared} from './ui'

// Q102 资源概览：采样只在用户点「刷新」或切换主机时各做一次，不轮询。
// 后端坏字段为 null，这里统一显示「—」；采样时间用本地时钟格式化。
// Q34：目标机装有可选辅助程序时附带 extended（进程 Top10），未装则灰字提示。
type Sample=ResourceSample
type Reading={sample:Sample;at:number}

const dash='—'
function num(value:number|null,digits:number){return value==null?dash:value.toFixed(digits)}
function pair(used:number|null,total:number|null,digits:number,unit:string){
  if(used==null&&total==null)return dash
  return num(used,digits)+' / '+num(total,digits)+' '+unit
}
function share(used:number|null,total:number|null){
  if(used==null||total==null||total<=0)return null
  return Math.min(100,Math.max(0,used/total*100))
}

export function Resources({call,close,t,hosts,host}:Shared&{host?:Host}){
  const unlocked=hosts.filter(h=>h.unlocked)
  const [hostId,setHostId]=useState(host?.unlocked?host.id:unlocked[0]?.id??'')
  const [reading,setReading]=useState<Reading>()
  const [busy,setBusy]=useState(false),[error,setError]=useState('')
  const explain=(e:unknown)=>e instanceof Fault&&e.code==='CREDENTIAL_REQUIRED'?t('凭据已锁定。请先在执行设备上解锁该主机。','Credentials are locked. Unlock this host on the execution device first.')
    :e instanceof Fault&&e.code==='FORBIDDEN'?t('当前身份没有此主机的资源读取权限（旁观为只读）。','Your role has no resource access to this host. Observe is read-only.')
    :e instanceof Fault&&e.code==='RESOURCES_FAILED'?t('采样失败，无法读取主机资源。','Sampling failed. Host resources could not be read.')
    :describe(e,t)
  async function attempt(action:()=>Promise<void>){
    if(busy||!hostId)return
    setBusy(true);setError('')
    try{await action()}catch(e){setError(explain(e))}finally{setBusy(false)}
  }
  const load=useCallback(()=>{void attempt(async()=>{const sample:Sample=await call('resources',{host_id:hostId});setReading({sample,at:Date.now()})})},[hostId,call,t])
  useEffect(()=>{void load()},[load])
  function switchHost(id:string){setHostId(id);setReading(undefined);setError('')}
  const current=unlocked.find(h=>h.id===hostId)
  const s=reading?.sample
  const cpu=s?.cpu_percent??null
  const mem=share(s?.mem_used_mb??null,s?.mem_total_mb??null)
  const disk=share(s?.disk_used_gb??null,s?.disk_total_gb??null)
  const title=t('资源','Resources')+(current&&unlocked.length<2?' · '+current.name:'')
  return <Dialog t={t} close={close} title={title}><div className="stack resources">
    {!unlocked.length?<p>{t('没有已解锁的主机。请先在执行设备上解锁主机凭据。','No unlocked hosts. Unlock host credentials on the execution device first.')}</p>
    :<>
      {unlocked.length>1&&<label>{t('主机','Host')}<select value={hostId} onChange={e=>switchHost(e.target.value)}>{unlocked.map(h=><option key={h.id} value={h.id}>{h.name}</option>)}</select></label>}
      <div className="res-meta">
        <button className="primary" disabled={busy} onClick={load}>{busy?<Spin/>:<RotateCcw/>}{t('刷新','Refresh')}</button>
        {reading&&<small>{t('采样于','Sampled at')+' '+new Date(reading.at).toLocaleTimeString()}</small>}
      </div>
      {busy&&!reading?<div className="waiting"><Spin/>{t('采样中…','Sampling…')}</div>
      :reading?<>
        <div className="res-row"><span>CPU</span><div className="res-track" role="progressbar" aria-label="CPU" aria-valuemin={0} aria-valuemax={100} aria-valuenow={cpu==null?undefined:Math.round(cpu)}><i className="res-fill" style={{width:(cpu==null?0:Math.min(100,Math.max(0,cpu)))+'%'}}/></div><b>{num(cpu,1)+'%'}</b></div>
        <div className="res-row"><span>{t('内存','Memory')}</span><div className="res-track" role="progressbar" aria-label={t('内存','Memory')} aria-valuemin={0} aria-valuemax={100} aria-valuenow={mem==null?undefined:Math.round(mem)}><i className="res-fill" style={{width:(mem??0)+'%'}}/></div><b>{pair(s?.mem_used_mb??null,s?.mem_total_mb??null,0,'MB')}</b></div>
        <div className="res-row"><span>{t('磁盘','Disk')}</span><div className="res-track" role="progressbar" aria-label={t('磁盘','Disk')} aria-valuemin={0} aria-valuemax={100} aria-valuenow={disk==null?undefined:Math.round(disk)}><i className="res-fill" style={{width:(disk??0)+'%'}}/></div><b>{pair(s?.disk_used_gb??null,s?.disk_total_gb??null,1,'GB')}</b></div>
        <div className="res-row net"><span>{t('网络','Network')}</span>
          <b className="res-net"><span><ArrowDown/>{num(s?.net_rx_kb??null,1)} KB/s</span><span><ArrowUp/>{num(s?.net_tx_kb??null,1)} KB/s</span></b>
        </div>
        {s?.extended
          ?<div className="res-helper">
            <h4>{t('进程 Top10','Top processes')}</h4>
            <table className="res-procs">
              <thead><tr><th>PID</th><th>{t('名称','Name')}</th><th>{t('占用','CPU')}</th></tr></thead>
              <tbody>{s.extended.procs.map(p=><tr key={p.pid}><td>{p.pid}</td><td title={p.name}>{p.name}</td><td>{p.cpu_percent.toFixed(1)}%</td></tr>)}</tbody>
            </table>
          </div>
          :<p className="res-nohelper">{t('目标机未装辅助程序（可选）','Companion helper not installed on the target host (optional)')}</p>}
      </>:null}
      {error&&<p className="error" role="alert">{error}</p>}
    </>}
  </div></Dialog>
}
