import {useCallback,useEffect,useRef,useState} from 'react'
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
        <Metrics t={t} sample={reading.sample}/>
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

function Metric({label,percent,value}:{label:string;percent:number|null;value:string}) {
  const width = Math.min(100,Math.max(0,percent ?? 0))
  return <div className="res-row">
    <span>{label}</span>
    <div className="res-track" role="progressbar" aria-label={label} aria-valuemin={0}
      aria-valuemax={100} aria-valuenow={percent == null ? undefined : Math.round(width)}>
      <i className="res-fill" style={{width:width+'%'}}/>
    </div>
    <b>{value}</b>
  </div>
}

function Metrics({t,sample:s}:{t:Shared['t'];sample:Sample}) {
  const speed = (value:number|null) => value == null ? dash : num(value,1)+' KiB/s'
  return <>
    <Metric label="CPU" percent={s.cpu_percent} value={s.cpu_percent == null ? dash : num(s.cpu_percent,1)+'%'}/>
    <Metric label={t('内存','Memory')} percent={share(s.mem_used_mb,s.mem_total_mb)}
      value={pair(s.mem_used_mb,s.mem_total_mb,0,'MiB')}/>
    <Metric label={t('磁盘','Disk')} percent={share(s.disk_used_gb,s.disk_total_gb)}
      value={pair(s.disk_used_gb,s.disk_total_gb,1,'GiB')}/>
    <div className="res-row net">
      <span>{t('网络','Network')}</span>
      <b className="res-net">
        <span><ArrowDown/>{speed(s.net_rx_kb)}</span>
        <span><ArrowUp/>{speed(s.net_tx_kb)}</span>
      </b>
    </div>
  </>
}

type MonitorReading = {
  status:'online'|'unavailable'|'pending'|'locked'|'unverified'|'disabled'
  sampled_at?:number; code?:string; sample?:Sample; history?:number[]
}
type MonitorReadings = Record<string,MonitorReading>

function probeError(code:string|undefined,t:Shared['t']) {
  if(code==='RESOURCES_FAILED') return t('采样失败，无法读取主机资源。','Sampling failed. Host resources could not be read.')
  if(code==='SSH_TIMEOUT') return t('连接超时，请检查网络或跳板链。','Connection timed out. Check the network or jump chain.')
  if(code==='CREDENTIAL_REQUIRED'||code==='FORBIDDEN') return t('凭据不可用，请重新解锁该主机。','Credentials unavailable. Unlock this host again.')
  return code?t('采样失败（'+code+'）。','Sampling failed ('+code+').'):t('采样失败。','Sampling failed.')
}

function probeStatus(reading:MonitorReading|undefined,t:Shared['t']) {
  switch(reading?.status){
    case 'online': return {label:t('在线','Online'),tone:'mint'}
    case 'unavailable': return {label:t('采样失败','Unavailable'),tone:'amber'}
    case 'locked': return {label:t('凭据已锁定','Locked'),tone:'amber'}
    case 'unverified': return {label:t('等待核对指纹','Verify fingerprint'),tone:'amber'}
    case 'disabled': return {label:t('已关闭探测','Probing off'),tone:''}
    default: return {label:t('采样中…','Sampling…'),tone:''}
  }
}

export function ServerMonitor({call,close,t,hosts,details}:Shared & {details:(host:Host)=>void}) {
  const [readings, setReadings] = useState<MonitorReadings>({})
  const [busy, setBusy] = useState(false)
  const [toggling, setToggling] = useState<Record<string,boolean>>({})
  const [error, setError] = useState('')
  const refresh = useRef<() => void>(() => {})
  // The workspace replaces host objects on every poll; keep the latest value out of the timer effect.
  const targets = hosts.map(host => host.id).join(',')
  useEffect(() => {
    let stopped = false
    async function load() {
      if (stopped) return
      try {
        const next = await call<MonitorReadings>('monitor_list')
        if (!stopped) { setReadings(next); setError('') }
      } catch (cause) {
        if (!stopped) setError(describe(cause,t))
      }
    }
    async function sampleAll() {
      if (stopped) return
      setBusy(true)
      try {
        await call('monitor_refresh')
        await load()
      } catch (cause) {
        if (!stopped) setError(describe(cause,t))
      } finally {
        if (!stopped) setBusy(false)
      }
    }
    refresh.current = sampleAll
    void load()
    const timer = setInterval(() => { void load() },15000)
    return () => { stopped = true; clearInterval(timer) }
  },[call,t,targets])

  async function toggle(host:Host, enable:boolean) {
    if (toggling[host.id]) return
    setToggling(previous => ({...previous,[host.id]:true}))
    try {
      await call('monitor_set',{host_id:host.id,enabled:enable})
      setReadings(await call<MonitorReadings>('monitor_list'))
      setError('')
    } catch (cause) {
      setError(describe(cause,t))
    } finally {
      setToggling(previous => ({...previous,[host.id]:false}))
    }
  }

  const online = hosts.filter(host => readings[host.id]?.status === 'online').length
  return <Dialog t={t} close={close} title={t('服务器监控','Server monitoring')} wide>
    <div className="stack monitor">
      <div className="res-meta">
        <strong>{online} / {hosts.length} {t('台在线','online')}</strong>
        <small>{t('后台每 15 秒采样','Background samples every 15 s')}</small>
        <button className="end" disabled={busy || !targets} onClick={()=>refresh.current()}>
          {busy ? <Spin/> : <RotateCcw/>}{t('刷新','Refresh')}
        </button>
      </div>
      {error && <p className="error" role="alert">{error}</p>}
      {!hosts.length && <p>{t('还没有服务器。','No servers yet.')}</p>}
      {hosts.map(host => {
        const reading = readings[host.id]
        const status = probeStatus(reading,t)
        const off = reading?.status === 'disabled'
        return <article className="well" key={host.id}>
          <div className="row">
            <strong>{host.name}</strong>
            <span className={status.tone}>{status.label}</span>
            <button className="quiet end" disabled={!!toggling[host.id]} onClick={()=>void toggle(host,!off)}>
              {off ? t('开启探测','Enable probing') : t('关闭探测','Disable probing')}
            </button>
            <button className="quiet" onClick={()=>details(host)}>{t('详情','Details')}</button>
          </div>
          {reading?.status === 'online' && reading.sample && <>
            <Metrics sample={reading.sample} t={t}/>
            <div className="row">
              <small>{t('CPU 趋势','CPU trend')}</small>
              <div className="cpu-history">{(reading.history ?? []).map((cpu,index) =>
                <i key={index} title={num(cpu,1)+'%'} style={{height:Math.max(2,Math.min(100,cpu))+'%'}}/>
              )}</div>
              <small>{reading.sampled_at ? new Date(reading.sampled_at*1000).toLocaleTimeString() : dash}</small>
            </div>
          </>}
          {off && <p>{t('探测已关闭，不会自动采样，也不会出现在公网状态中。','Probing is off. This host is not sampled and is hidden from public status.')}</p>}
          {reading?.status === 'locked' && <p>{t('解锁凭据后会自动开始采样。','Sampling starts automatically once credentials are unlocked.')}</p>}
          {reading?.status === 'unverified' && <p>{t('请先核对主机指纹。','Verify the host fingerprint first.')}</p>}
          {reading?.status === 'unavailable' && <p className="error">{probeError(reading.code,t)}</p>}
          {!reading && <p>{t('正在等待后台首次采样。','Waiting for the first background sample.')}</p>}
        </article>
      })}
    </div>
  </Dialog>
}
