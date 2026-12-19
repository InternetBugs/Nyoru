import { useEffect, useId, useRef, useState, type ReactNode, type ButtonHTMLAttributes } from 'react'
import { Check, Copy, LoaderCircle, X, type LucideIcon } from 'lucide-react'
import { describe, type Text, type Activity, type Rpc, type Identity, type Agent, type Host } from './api'

export type Shared = {t:Text;call:Rpc;me:Identity;agents:Agent[];hosts:Host[];refresh:()=>Promise<void>;close:()=>void}
export function IconButton({label, icon:Icon, className='',...rest}:ButtonHTMLAttributes<HTMLButtonElement>&{label:string;icon:LucideIcon}) {
  return <button type="button" className={'icon '+className} title={label} aria-label={label} {...rest}><Icon size={17}/></button>
}
export function Spin() {return <LoaderCircle size={16} className="spin"/>}
export function CopyText({value,t}:{value:string;t:Text}) {
  const [copied,set]=useState(false)
  const [manual,show]=useState(false)
  const copy=async()=>{
    try {await navigator.clipboard.writeText(value);set(true);setTimeout(()=>set(false),1700)} catch {show(true)}
  }
  return manual?<input readOnly onFocus={e=>e.target.select()} autoFocus value={value} aria-label={t('按 Ctrl+C 复制','Press Ctrl+C to copy')}/>:
    <IconButton label={copied?t('已复制','Copied'):t('复制','Copy')} icon={copied?Check:Copy} className={copied?'mint':''} onClick={copy}/>
}
export function Dialog({title,children,close,t,wide=false}:{title:string;children:ReactNode;close:()=>void;t:Text;wide?:boolean}) {
  const ref=useRef<HTMLDialogElement>(null)
  const id=useId()
  useEffect(()=>{const d=ref.current!; d.showModal(); return ()=>d.close()},[])
  return <dialog ref={ref} className={wide?'wide':''} aria-labelledby={id} onCancel={e=>{e.preventDefault();close()}}>
    <header><h2 id={id}>{title}</h2><IconButton icon={X} label={t('关闭','Close')} onClick={close}/></header>
    {children}
  </dialog>
}
export function useRun(t:Text) {
  const [busy,setBusy]=useState(false), [error,setError]=useState('')
  const pending=useRef(false)
  async function run(action:()=>Promise<unknown>) {
    if(pending.current) return
    pending.current=true; setBusy(true); setError('')
    try {await action()} catch(err){setError(describe(err,t))} finally {pending.current=false; setBusy(false)}
  }
  return {busy,run,error:error?<p className="error" role="alert">{error}</p>:null}
}
export function eventName(op:Activity['op'],t:Text) {
  const names:Record<string,string>={open:'新建终端',handoff:'发起交接',takeover:'接管终端',claim:'领取任务',accept:'接手终端',share:'邀请旁观',unshare:'移除成员',private:'切为私密',expired:'控制权到期',revoked:'权限失效',ended:'终端已结束',close:'断开连接',grant:'添加授权',revoke:'撤销访问',add_host:'保存主机',unlock:'解锁凭据',lock:'锁定凭据',remember:'写入维护笔记',approve_memory:'确认笔记',web_login:'签发网页凭证',demo:'启动演示',dismiss:'清理会话',exec:'单次执行',forget_host:'移除主机',shutdown:'关闭后台'}
  return t(names[op]||op,op.replaceAll('_',' '))
}
export type ConfirmAction={title:string;body:string;ok:string;danger?:boolean;action:()=>Promise<void>}
export function Confirm({info,t,close}:{info:ConfirmAction;t:Text;close:()=>void}){
  const {run,busy,error}=useRun(t)
  return <Dialog title={info.title} close={()=>!busy&&close()} t={t}><div className="stack"><p>{info.body}</p>{error}
    <footer><button onClick={close} disabled={busy}>{t('取消','Cancel')}</button><button className={info.danger?'danger':'primary'} disabled={busy} onClick={()=>run(async()=>{await info.action();close()})}>{busy&&<Spin/>}{info.ok}</button></footer></div></Dialog>
}
