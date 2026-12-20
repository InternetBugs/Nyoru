import {useCallback,useEffect,useRef,useState} from 'react'
import {AlertTriangle,Download,FileText,Folder,FolderOpen,FolderPlus,Pencil,RotateCcw,Save,Trash2,Upload} from 'lucide-react'
import {DeleteReply,describe,Fault,MkdirReply,type Host,RenameReply,TransferChunk,TransferStart} from './api'
import {Dialog,Spin,type Shared} from './ui'

export type FileEntry={name:string;size:number;is_dir:boolean}
type ReadReply={content?:string;data?:string;version:string}
type Draft={path:string;version:string;text:string;original:string}
type Prompt={kind:'mkdir'|'rename';name:string;from?:string}
type Confirm={path:string;name:string}
const TRANSFER_LIMIT=512*1024*1024

function decodeText(b64:string){
  const binary=atob(b64)
  const bytes=new Uint8Array(binary.length)
  for(let i=0;i<binary.length;i++)bytes[i]=binary.charCodeAt(i)
  return new TextDecoder().decode(bytes)
}
function encodeText(text:string){
  const bytes=new TextEncoder().encode(text)
  return encodeBytes(bytes)
}
function encodeBytes(bytes:Uint8Array){
  let binary=''
  for(let i=0;i<bytes.length;i+=0x8000)binary+=String.fromCharCode(...bytes.subarray(i,i+0x8000))
  return btoa(binary)
}
function decodeBytes(b64:string){
  const binary=atob(b64)
  const bytes=new Uint8Array(binary.length)
  for(let i=0;i<binary.length;i++)bytes[i]=binary.charCodeAt(i)
  return bytes
}
function human(size:number){
  if(size<1024)return size+' B'
  if(size<1024*1024)return (size/1024).toFixed(1)+' KB'
  return (size/1024/1024).toFixed(1)+' MB'
}
function joinPath(base:string,name:string){return base==='/'?'/'+name:base+'/'+name}
async function digest(bytes:Uint8Array){
  const input=new Uint8Array(bytes.byteLength)
  input.set(bytes)
  const hash=await crypto.subtle.digest('SHA-256',input.buffer)
  return [...new Uint8Array(hash)].map(x=>x.toString(16).padStart(2,'0')).join('')
}

export function Files({call,close,t,me,hosts,host}:Shared&{host?:Host}){
  const unlocked=hosts.filter(h=>h.unlocked)
  const [hostId,setHostId]=useState(host?.unlocked?host.id:unlocked[0]?.id??'')
  const [dir,setDir]=useState('/')
  const [entries,setEntries]=useState<FileEntry[]>()
  const [draft,setDraft]=useState<Draft>()
  const [conflict,setConflict]=useState(false),[leaving,setLeaving]=useState(false)
  const [busy,setBusy]=useState(false),[error,setError]=useState(''),[note,setNote]=useState('')
  const [prompt,setPrompt]=useState<Prompt>()
  const [confirmDel,setConfirmDel]=useState<Confirm>()
  const uploadRef=useRef<HTMLInputElement>(null)
  const explain=(e:unknown)=>e instanceof Fault&&e.code==='CREDENTIAL_REQUIRED'?t('凭据已锁定。请先在执行设备上解锁该主机。','Credentials are locked. Unlock this host on the execution device first.')
    :e instanceof Fault&&e.code==='FORBIDDEN'?t('当前身份没有此主机的文件权限（旁观为只读）。','Your role has no file access to this host. Observe is read-only.')
    :e instanceof Fault&&e.code==='SFTP_TOO_LARGE'?t('文件过大，无法在编辑器中打开。','This file is too large to open in the editor.')
    :e instanceof Fault&&e.code==='FILE_TOO_LARGE'?t('文件超出当前传输上限。','This file exceeds the current transfer limit.')
    :e instanceof Fault&&e.code==='TRANSFER_INCOMPLETE'?t('传输尚未完整确认，未提交远端文件。','The transfer is incomplete and was not committed.')
    :e instanceof Fault&&e.code==='TRANSFER_HASH_MISMATCH'?t('文件校验失败，未提交远端文件。','The file checksum did not match. Nothing was committed.')
    :e instanceof Fault&&e.code==='NOT_EMPTY'?t('目录不为空，不能删除。请先移除其中的内容。','This folder is not empty and cannot be deleted. Remove its contents first.')
    :e instanceof Fault&&e.code==='SFTP_NOT_FOUND'||e instanceof Fault&&e.code==='NOT_FOUND'?t('路径不存在。请返回上级目录后刷新。','Path not found. Go back to the parent folder and refresh.')
    :e instanceof Fault&&e.code==='SFTP_PERMISSION'?t('远程主机拒绝了此文件操作。','The remote host refused this file operation.')
    :e instanceof Fault&&e.code==='SFTP_FAILED'?t('远程文件操作失败。','The remote file operation failed.')
    :e instanceof Fault&&e.code==='INVALID_ARGUMENT'?t('请检查输入和必填字段。','Check the input and required fields.')
    :describe(e,t)
  async function attempt(action:()=>Promise<void>){
    if(busy||!hostId)return
    setBusy(true);setError('');setNote('')
    try{await action()}catch(e){setError(explain(e))}finally{setBusy(false)}
  }
  async function cancelTransferIfSafe(transferId:string|undefined,error:unknown){
    if(!transferId||error instanceof Fault&&(error.code==='RESULT_UNKNOWN'||error.code==='OFFLINE'))return
    try{await call('file_transfer_cancel',{host_id:hostId,transfer_id:transferId})}catch{}
  }
  const list=useCallback(()=>{setEntries(undefined);void attempt(async()=>{const r=await call<{entries:FileEntry[]}>('file_list',{host_id:hostId,path:dir});setEntries([...r.entries].sort((a,b)=>a.is_dir===b.is_dir?a.name.localeCompare(b.name):a.is_dir?-1:1))})},[hostId,dir,call,t])
  useEffect(()=>{void list()},[list])
  function switchHost(id:string){setHostId(id);setDir('/');setDraft(undefined);setConflict(false);setLeaving(false)}
  function enter(next:string){setDraft(undefined);setConflict(false);setLeaving(false);setPrompt(undefined);setConfirmDel(undefined);setDir(next)}
  function submitPrompt(){
    const p=prompt
    if(!p||busy)return
    const name=p.name.trim()
    if(!name){setError(t('名称不能为空。','The name cannot be empty.'));return}
    void attempt(async()=>{
      if(p.kind==='mkdir')await call<MkdirReply>('file_mkdir',{host_id:hostId,path:joinPath(dir,name)})
      else await call<RenameReply>('file_rename',{host_id:hostId,path:joinPath(dir,p.from??''),to:joinPath(dir,name)})
      setPrompt(undefined)
      list()
    })
  }
  function removeEntry(c:Confirm){
    void attempt(async()=>{
      await call<DeleteReply>('file_delete',{host_id:hostId,path:c.path})
      setConfirmDel(undefined)
      list()
    })
  }
  function download(entry:FileEntry){
    void attempt(async()=>{
      if(entry.size>TRANSFER_LIMIT)throw new Fault('FILE_TOO_LARGE',t('文件超出当前传输上限。','This file exceeds the current transfer limit.'))
      let transferId:string|undefined
      let finished=false
      try{
        const started=await call<TransferStart>('file_transfer_start',{host_id:hostId,path:joinPath(dir,entry.name),direction:'download',size:entry.size})
        transferId=started.transfer_id
        const chunks:Uint8Array[]=[]
        const chunkSize=Math.min(started.chunk_size,512*1024)
        for(let offset=0;offset<entry.size;offset+=chunkSize){
          const length=Math.min(chunkSize,entry.size-offset)
          const piece=await call<TransferChunk>('file_transfer_chunk',{host_id:hostId,transfer_id:transferId,offset,length})
          if(!piece.data_b64)throw new Fault('TRANSFER_INCOMPLETE',t('下载分块没有返回内容。','The download chunk contained no data.'))
          chunks.push(decodeBytes(piece.data_b64))
          setNote(t('已下载 ','Downloaded ')+entry.name+' · '+Math.min(entry.size,offset+length)+' / '+entry.size)
        }
        const bytes=new Uint8Array(entry.size)
        let at=0
        for(const chunk of chunks){bytes.set(chunk,at);at+=chunk.length}
        await call('file_transfer_finish',{host_id:hostId,transfer_id:transferId,sha256:await digest(bytes)})
        finished=true
        const url=URL.createObjectURL(new Blob([bytes]))
        const a=document.createElement('a')
        a.href=url
        a.download=entry.name
        a.click()
        URL.revokeObjectURL(url)
        setNote(t('已下载 ','Downloaded ')+entry.name)
      }catch(error){
        if(!finished)await cancelTransferIfSafe(transferId,error)
        throw error
      }
    })
  }
  function upload(file:File){
    void attempt(async()=>{
      if(file.size>TRANSFER_LIMIT)throw new Fault('FILE_TOO_LARGE',t('文件超出当前传输上限。','This file exceeds the current transfer limit.'))
      const bytes=new Uint8Array(await file.arrayBuffer())
      let transferId:string|undefined
      let finished=false
      try{
        const started=await call<TransferStart>('file_transfer_start',{host_id:hostId,path:joinPath(dir,file.name),direction:'upload',size:bytes.length,overwrite:true})
        transferId=started.transfer_id
        const chunkSize=Math.min(started.chunk_size,512*1024)
        for(let offset=0;offset<bytes.length;offset+=chunkSize){
          const chunk=bytes.subarray(offset,Math.min(bytes.length,offset+chunkSize))
          await call<TransferChunk>('file_transfer_chunk',{host_id:hostId,transfer_id:transferId,offset,data_b64:encodeBytes(chunk)})
          setNote(t('已上传 ','Uploaded ')+file.name+' · '+Math.min(bytes.length,offset+chunk.length)+' / '+bytes.length)
        }
        await call('file_transfer_finish',{host_id:hostId,transfer_id:transferId,sha256:await digest(bytes)})
        finished=true
        setNote(t('已上传 ','Uploaded ')+file.name)
        list()
      }catch(error){
        if(!finished)await cancelTransferIfSafe(transferId,error)
        throw error
      }
    })
  }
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
        {me.role!=='observe'&&<>
          <button title={t('新建目录','New folder')} aria-label={t('新建目录','New folder')} disabled={busy} onClick={()=>{setError('');setPrompt({kind:'mkdir',name:''})}}><FolderPlus/>{t('新建目录','New folder')}</button>
          <button title={t('上传','Upload')} aria-label={t('上传','Upload')} disabled={busy} onClick={()=>uploadRef.current?.click()}><Upload/>{t('上传','Upload')}</button>
        </>}
        <input ref={uploadRef} type="file" hidden onChange={e=>{const f=e.target.files?.[0];e.target.value='';if(f)upload(f)}}/>
        <button className="icon" title={t('刷新','Refresh')} aria-label={t('刷新','Refresh')} disabled={busy} onClick={list}><RotateCcw size={17}/></button>
      </div>
      {prompt&&<div className="conflict" role="group">
        <div>
          <b>{prompt.kind==='mkdir'?t('新建目录','New folder'):t('重命名','Rename')}</b>
          <div className="row">
            <input value={prompt.name} autoFocus onChange={e=>setPrompt({...prompt,name:e.target.value})}
              onKeyDown={e=>{if(e.key==='Enter')submitPrompt();if(e.key==='Escape')setPrompt(undefined)}}/>
            <button disabled={busy} onClick={submitPrompt}>{busy?<Spin/>:t('确定','OK')}</button>
            <button disabled={busy} onClick={()=>setPrompt(undefined)}>{t('取消','Cancel')}</button>
          </div>
        </div>
      </div>}
      {confirmDel&&<div className="conflict" role="alert"><AlertTriangle/><div>
        <b>{t('确认删除','Confirm delete')}</b>
        <p>{t('将删除 ','This will delete ')}{confirmDel.name}{t('，且不可恢复。',' permanently. This cannot be undone.')}</p>
        <div className="row">
          <button className="danger" disabled={busy} onClick={()=>removeEntry(confirmDel)}>{t('删除','Delete')}</button>
          <button disabled={busy} onClick={()=>setConfirmDel(undefined)}>{t('取消','Cancel')}</button>
        </div>
      </div></div>}
      {busy&&!entries?<div className="waiting"><Spin/>{t('读取目录…','Loading folder…')}</div>
      :entries?.length?entries.map(e=><div key={e.name} className="file-row">
        <button className="file-open" onClick={()=>e.is_dir?enter(joinPath(dir,e.name)):openFile(joinPath(dir,e.name))}>
          {e.is_dir?<Folder/>:<FileText/>}<span>{e.name}</span><small>{e.is_dir?'':human(e.size)}</small>
        </button>
        {me.role!=='observe'&&<span className="file-actions">
          {!e.is_dir&&<button className="icon" title={t('下载','Download')} aria-label={t('下载','Download')} disabled={busy} onClick={()=>download(e)}><Download size={15}/></button>}
          <button className="icon" title={t('重命名','Rename')} aria-label={t('重命名','Rename')} disabled={busy} onClick={()=>{setError('');setPrompt({kind:'rename',name:e.name,from:e.name})}}><Pencil size={15}/></button>
          <button className="icon danger" title={t('删除','Delete')} aria-label={t('删除','Delete')} disabled={busy} onClick={()=>{setError('');setConfirmDel({path:joinPath(dir,e.name),name:e.name})}}><Trash2 size={15}/></button>
        </span>}
      </div>)
      :<p>{t('空目录','Empty folder')}</p>}
      {note&&<small className="files-note">{note}</small>}
      {error&&<p className="error" role="alert">{error}</p>}
    </>}
  </div></Dialog>
}
