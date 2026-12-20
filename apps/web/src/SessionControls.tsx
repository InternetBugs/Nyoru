import { ArrowRightLeft, Hand, UserCheck } from 'lucide-react'
import { who, type Frame, type Identity, type Rpc, type Session, type Text } from './api'
import { useRun } from './ui'

type Props = {s:Session;me:Identity;call:Rpc;t:Text;refresh:()=>Promise<void>;frame?:Frame;handoff:()=>void}

export function SessionControls({s,me,call,t,refresh,frame,handoff}:Props){
  const {run,busy,error}=useRun(t)
  const ref={session_id:s.session_id,epoch:s.epoch}
  const act=async(op:string,args:Record<string,unknown>={})=>{
    await call(op,{...ref,...args});await refresh()
  }
  if(s.status==='ended')return null
  const claimable=(!me.owner?s.recipient===me.id:s.recipient==='owner') && me.role!=='observe'
  const mine=claimable&&s.claimed_by===me.id
  const seen=mine&&frame?.session_id===s.session_id&&frame.claimed_by===me.id&&frame.epoch===s.epoch&&frame.seq>=s.seq
  const state = s.can_write
    ? [t('输入已启用','Input enabled'), t('你可以直接输入','You can type directly')]
    : s.claimed_by
      ? [t('等待确认','Waiting for confirmation'), who(s.claimed_by,t,me.id)]
      : s.recipient
        ? [t('等待接手','Ready to claim'), t('交接给','Offered to')+' '+who(s.recipient,t,me.id)]
        : [t('旁观模式','View only'), t('控制者','Controlled by')+' '+who(s.controller,t,me.id)]
  return <><div className={'live-control '+(s.can_write?'can-input':'view-only')} role="status" aria-live="polite">
    <div className="control-summary">
      <i className="control-signal" aria-hidden="true"/>
      <strong>{state[0]}</strong>
      <span>{state[1]}</span>
      <small className="control-seq">#{frame?.seq??s.seq}</small>
    </div>
    {claimable&&<div className="handoff-steps" aria-label={t('接手步骤','Takeover steps')}>
      <span className={s.claimed_by?'done':''}>{s.claimed_by?'✓':'1'} {t('领取','Claim')}</span>
      <span className={seen?'done':''}>{seen?'✓':'2'} {t('读屏并确认','Read and accept')}</span>
    </div>}
    {s.note&&<div className="task-note" title={s.note}><span>{t('交接说明','Handoff note')}</span>{s.note}</div>}
    <div className="control-actions">
      {claimable&&!s.claimed_by&&<button disabled={busy} className="primary" onClick={()=>run(()=>act('claim'))}><Hand/>{t('领取任务','Claim task')}</button>}
      {mine&&<button disabled={!seen||busy} className="primary" title={seen?'':t('领取后先读取最新画面','Read the latest screen first')} onClick={()=>run(()=>act('accept',{seq:frame?.seq}))}><UserCheck/>{t('确认接手','Accept control')}</button>}
      {s.can_write&&!s.private&&<button onClick={handoff}><ArrowRightLeft/>{t('交接','Hand off')}</button>}
      {me.owner&&!mine&&!s.can_write&&<button disabled={busy} onClick={()=>run(()=>act('takeover'))}><Hand/>{t('接管终端','Take control')}</button>}
    </div>
  </div>{error}</>
}
