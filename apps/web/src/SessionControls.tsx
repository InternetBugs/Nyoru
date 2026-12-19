import { useState } from 'react'
import { ArrowRight, ArrowRightLeft, CheckCheck, CirclePlay, Eye, Hand, RotateCcw, UserCheck } from 'lucide-react'
import { who, type Frame, type Identity, type Rpc, type Session, type Text } from './api'
import { Spin, useRun } from './ui'

type Props = {s:Session;me:Identity;call:Rpc;t:Text;refresh:()=>Promise<void>;frame?:Frame;restart:()=>Promise<void>;handoff:()=>void}
export function SessionControls({s,me,call,t,refresh,frame,restart,handoff}:Props){
  const {run,busy,error}=useRun(t)
  const [snapshot,read]=useState<Frame>()
  const ref={session_id:s.session_id,epoch:s.epoch}
  const act=async(op:string,args:Record<string,unknown>={})=>{
    await call(op,{...ref,...args});await refresh()
  }
  const codex={demo_as:'codex'}
  const claimable=(!me.owner?s.recipient===me.id:s.recipient==='owner') && me.role!=='observe'
  if(!s.demo){
    if(s.status==='ended')return null
    const mine=claimable&&s.claimed_by===me.id
    const seen=mine&&frame?.claimed_by===me.id&&frame.epoch===s.epoch
    return <><div className="live-control">
      <span>{s.can_write?t('你正在控制终端','You have control'):s.recipient?t('等待接手','Offered to')+' · '+who(s.recipient,t,me.id):t('当前控制者','In control')+' · '+who(s.controller,t,me.id)}</span>
      {s.note&&<span className="task-note" title={s.note}>{s.note}</span>}
      {claimable&&!s.claimed_by&&<button disabled={busy} className="primary" onClick={()=>run(()=>act('claim'))}><Hand/>{t('领取任务','Claim task')}</button>}
      {mine&&<button disabled={!seen||busy} className="primary" onClick={()=>run(()=>act('accept',{seq:frame?.seq}))}><UserCheck/>{t('确认接手','Accept control')}</button>}
      {s.can_write&&!s.private&&<button onClick={handoff}><ArrowRightLeft/>{t('交接','Hand off')}</button>}
      {me.owner&&!mine&&!s.can_write&&<button disabled={busy} onClick={()=>run(()=>act('takeover'))}><Hand/>{t('接管终端','Take control')}</button>}
    </div>{error}</>
  }
  const confirmed=snapshot?.session_id===s.session_id && snapshot.epoch===s.epoch && snapshot.seq===s.seq
  const steps=[
    [t('Muse 正在等待确认','Muse is waiting'),t('先看终端里的第一个问题。接管只切换控制者。','Look at the first prompt. Taking over sends no keys.'),t('接管终端','Take control'),()=>act('takeover')],
    [t('现在由你输入','You have control'),t('回答第一个问题，留意进程号 4821。','Answer the first prompt. Keep an eye on PID 4821.'),t('回复 first','Send first'),()=>act('input',{data:'first\r'})],
    [t('把第二步留给 Codex','Pass the next step to Codex'),t('交接会暂时停用输入，远程程序仍在等待。','Release control while the program keeps waiting.'),t('交给 Codex','Hand off to Codex'),()=>act('handoff',{to:'codex',note:t('预览已确认，请核对第二个问题后回复 second。','Preview confirmed. Check prompt 2 and reply second.')})],
    [t('等待 Codex 领取','Waiting for Codex'),t('领取后仍需核对最新终端，才能输入。','After claiming, the recipient still has to read the terminal.'),t('模拟领取','Simulate claim'),()=>act('claim',codex)],
    [t('Codex 已领取','Claimed by Codex'),t('读取同一会话的当前画面，检查第二个提示。','Read the current screen in this session and check prompt 2.'),t('读取现场','Read screen'),async()=>read(await call<Frame>('observe',{...ref,...codex}))],
    [t('核对完成','Screen reviewed'),t('进程号和标记仍是 4821 和 LUNA-17。','PID 4821 and marker LUNA-17 are unchanged.'),t('确认接手','Accept control'),()=>act('accept',{...codex,seq:snapshot?.seq})],
    [t('Codex 已接手','Codex has control'),t('让 Codex 在原来的终端回答第二个问题。','Let Codex answer the second prompt in the original terminal.'),t('回复 second','Send second'),()=>act('input',{...codex,data:'second\r'})],
    [t('交接完成','Handoff complete'),t('同一进程收到两个答案，各一次。','The same process received each answer once.'),t('再来一次','Start over'),restart]
  ] as const
  const index=s.stage===2?7:s.controller==='codex'?6:s.claimed_by?(confirmed?5:4):s.recipient?3:!s.can_write?0:s.stage===0?1:2
  const [title,subtitle,label,action]=steps[index]
  const Icon=[Hand,ArrowRight,ArrowRightLeft,UserCheck,Eye,UserCheck,CirclePlay,RotateCcw][index]
  return <section className="guide" aria-label={t('模拟交接','Handoff demo')}>
    <div className="steps">{steps.slice(0,7).map((_,i)=><i key={i} className={index>i?'done':index===i?'current':''}/>)}</div>
    <div className="step-title"><span>{index===7?<CheckCheck/>:'0'+(index+1)+' / 07'}</span><b>{title}</b></div>
    <p>{subtitle}</p>
    <button className="primary" disabled={busy} onClick={()=>run(action)}>{busy?<Spin/>:<Icon/>}{label}</button>{error}
  </section>
}
