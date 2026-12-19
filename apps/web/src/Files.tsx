import {useCallback,useEffect,useState} from 'react'
import {AlertTriangle,FileText,Folder,FolderOpen,RotateCcw,Save} from 'lucide-react'
import {Fault,describe,type Host} from './api'
import {Dialog,Spin,type Shared} from './ui'

export type FileEntry={name:string;size:number;is_dir:boolean}
type ReadReply={content?:string;data?:string;version:string}
type Draft={path:string;version:string;text:string;original:string}

function decodeText(b64:string){
  const binary=atob(b64)
  const bytes=new Uint8Array(binary.length)
  for(let i=0;i<binary.length;i++)bytes[i]=binary.charCodeAt(i)
  return new TextDecoder().decode(bytes)
}
function encodeText(text:string){
  const bytes=new TextEncoder().encode(text)
  let binary=''
  for(let i=0;i<bytes.length;i+=0x8000)binary+=String.fromCharCode(...bytes.subarray(i,i+0x8000))
  return btoa(binary)
}
function human(size:number){
  if(size<1024)return size+' B'
  if(size<1024*1024)return (size/1024).toFixed(1)+' KB'
  return (size/1024/1024).toFixed(1)+' MB'
}
function joinPath(base:string,name:string){return base==='/'?'/'+name:base+'/'+name}

export function Files({call,close,t,me,hosts,host}:Shared&{host?:Host}){
  const unlocked=hosts.filter(h=>h.unlocked)
  const [hostId,setHostId]=useState(host?.unlocked?host.id:unlocked[0]?.id??'')
  const [dir,setDir]=useState('/')
  const [entries,setEntries]=useState<FileEntry[]>()
  const [draft,setDraft]=useState<Draft>()
  const [conflict,setConflict]=useState(false),[leaving,setLeaving]=useState(false)
  const [busy,setBusy]=useState(false),[error,setError]=useState(''),[note,setNote]=useState('')
  const explain=(e:unknown)=>e instanceof Fault&&e.code==='CREDENTIAL_REQUIRED'?t('凭据已锁定。请先在执行设备上解锁该主机。','Credentials are locked. Unlock this host on the execution device first.')
    :e instanceof Fault&&e.code==='FORBIDDEN'?t('当前身份没有此主机的文件权限（旁观为只读）。','Your role has no file access to this host. Observe is read-only.')
    :e instanceof Fault&&e.code==='SFTP_TOO_LARGE'?t('文件过大，无法在编辑器中打开。','This file is too large to open in the editor.')
    :e instanceof Fault&&e.code==='SFTP_NOT_FOUND'?t('路径不存在。请返回上级目录后刷新。','Path not found. Go back to the parent folder and refresh.')
    :describe(e,t)
  async function attempt(action:()=>Promise<void>){
    if(busy||!hostId)return
    setBusy(true);setError('');setNote('')
    try{await action()}catch(e){setError(explain(e))}finally{setBusy(false)}
  }
  const list=useCallback(()=>{setEntries(undefined);void attempt(async()=>{const r=await call<{entries:FileEntry[]}>('file_list',{host_id:hostId,path:dir});setEntries([...r.entries].sort((a,b)=>a.is_dir===b.is_dir?a.name.localeCompare(b.name):a.is_dir?-1:1))})},[hostId,dir,call,t])
  useEffect(()=>{void list()},[list])
  function switchHost(id:string){setHostId(id);setDir('/');setDraft(undefined);setConflict(false);setLeaving(false)}
  function enter(next:string){setDraft(undefined);setConflict(false);setLeaving(false);setDir(next)}
  function openFile(path:string){
    void attempt(async()=>{
      const r=await call<ReadReply>('file_read',{host_id:hostId,path})
      const text=decodeText(r.content??r.data??'')
      if(text.includes('\u0000'))throw new Fault('SFTP_BINARY',t('该文件疑似二进制内容，不能在文本编辑器中打开。','This looks like a binary file and cannot be opened in the text editor.'))
      setDraft({path,version:r.version,text,original:text});setConflict(false);setLeaving(false)
    })
  }
  function reloadRemote(){
    const d=draft
    if(!d)return
    void attempt(async()=>{
      const r=await call<ReadReply>('file_read',{host_id:hostId,path:d.path})
      const text=decodeText(r.content??r.data??'')
      setDraft({path:d.path,version:r.version,text,original:text});setConflict(false)
    })
  }
  function save(override:boolean){
    const d=draft
    if(!d||busy)return
    setBusy(true);setError('');setNote('')
    void (async()=>{
      try{
        await call('file_write',{host_id:hostId,path:d.path,data:encodeText(d.text),overwrite:true,expected_version:override?null:d.version})
        const fresh=await call<ReadReply>('file_read',{host_id:hostId,path:d.path})
        setConflict(false)
        setDraft(prev=>prev?{...prev,version:fresh.version,original:prev.text===d.text?prev.text:prev.original}:prev)
        setNote(t('已保存','Saved'))
      }catch(e){
        if(e instanceof Fault&&e.code==='SFTP_CONFLICT')setConflict(true)
        else setError(explain(e))
      }finally{setBusy(false)}
    })()
  }
  const current=unlocked.find(h=>h.id===hostId)
  const parts=dir.split('/').filter(Boolean)
  const title=t('文件','Files')+(current&&unlocked.length<2?' · '+current.name:'')
  return <Dialog t={t} close={close} title={title} wide><div className="stack files">
    {!unlocked.length?<p>{t('没有已解锁的主机。请先在执行设备上解锁主机凭据。','No unlocked hosts. Unlock host credentials on the execution device first.')}</p>
    :draft?<>
      <div className="files-bar"><span className="files-path" title={draft.path}>{draft.path}</span><div className="spacer"/><button onClick={()=>{if(draft.text!==draft.original&&!leaving){setLeaving(true);return}setDraft(undefined);setConflict(false);setLeaving(false);setError('');setNote('')}}><FolderOpen/>{t('返回目录','Back to files')}</button></div>
      {leaving&&<div className="conflict" role="alert"><AlertTriangle/><div><b>{t('有未保存的修改','You have unsaved edits')}</b><div className="row">
        <button onClick={()=>{setDraft(undefined);setConflict(false);setLeaving(false);setError('');setNote('')}}>{t('放弃修改并返回','Discard and go back')}</button>
        <button onClick={()=>setLeaving(false)}>{t('继续编辑','Keep editing')}</button></div></div></div>}
      {conflict&&<div className="conflict" role="alert"><AlertTriangle/><div><b>{t('远端已被修改，保存被拒绝。','The remote file changed. Save was refused.')}</b>
        <p>{t('不会自动覆盖。可以重新加载远端内容，或选择覆盖写入。','Nothing was overwritten automatically. Reload the remote content, or overwrite it on purpose.')}</p>
        <div className="row">
          <button disabled={busy} onClick={reloadRemote}><RotateCcw/>{t('重新加载远端内容','Reload remote content')}</button>
          <button className="danger" disabled={busy} onClick={()=>save(true)}>{t('覆盖写入','Overwrite remote')}</button>
        </div></div></div>}
      <textarea className="files-editor" spellCheck={false} value={draft.text} onChange={e=>setDraft({...draft,text:e.target.value})}/>
      {error&&<p className="error" role="alert">{error}</p>}
      <footer>
        <small className="files-note">{note||draft.text!==draft.original?t('未保存','Unsaved'):''}</small>
        <div className="spacer"/>
        {me.role==='observe'?<small>{t('旁观身份只读，无法保存。','Observe role is read-only and cannot save.')}</small>
        :<button className="primary" disabled={busy||draft.text===draft.original} onClick={()=>save(false)}>{busy?<Spin/>:<Save/>}{t('保存','Save')}</button>}
      </footer>
    </>
    :<>
      {unlocked.length>1&&<label>{t('主机','Host')}<select value={hostId} onChange={e=>switchHost(e.target.value)}>{unlocked.map(h=><option key={h.id} value={h.id}>{h.name}</option>)}</select></label>}
      <div className="files-bar">
        <nav className="crumbs" aria-label={t('当前路径','Current path')}>
          <button className={'crumb'+(dir==='/'?' current':'')} onClick={()=>enter('/')}><FolderOpen/>/</button>
          {parts.map((p,i)=><button key={i} className={'crumb'+(i===parts.length-1?' current':'')} onClick={()=>enter('/'+parts.slice(0,i+1).join('/'))}>{p}</button>)}
        </nav>
        <button className="icon" title={t('刷新','Refresh')} aria-label={t('刷新','Refresh')} disabled={busy} onClick={list}><RotateCcw size={17}/></button>
      </div>
      {busy&&!entries?<div className="waiting"><Spin/>{t('读取目录…','Loading folder…')}</div>
      :entries?.length?entries.map(e=><button key={e.name} className="file-row" onClick={()=>e.is_dir?enter(joinPath(dir,e.name)):openFile(joinPath(dir,e.name))}>
        {e.is_dir?<Folder/>:<FileText/>}<span>{e.name}</span><small>{e.is_dir?'':human(e.size)}</small></button>)
      :<p>{t('空目录','Empty folder')}</p>}
      {error&&<p className="error" role="alert">{error}</p>}
    </>}
  </div></Dialog>
}
