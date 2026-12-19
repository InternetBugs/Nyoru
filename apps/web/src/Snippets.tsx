import {useCallback,useEffect,useState} from 'react'
import {Pencil,Plus,SquareTerminal,Trash2} from 'lucide-react'
import {type Session} from './api'
import {Dialog,IconButton,Spin,useRun,type Shared} from './ui'

export type Snippet={id:string;name:string;body:string;updated_at:number}
type Draft={id:string|null;name:string;body:string}
type Pending={body:string;names:string[]}

// Q103 参数占位符：扫描全部 {{name}}，保持出现顺序去重，替换在 UI 侧完成。
export function placeholders(body:string){
  const names:string[]=[]
  for(const match of body.matchAll(/\{\{([^{}]+)\}\}/g)){
    const name=match[1].trim()
    if(!names.includes(name))names.push(name)
  }
  return names
}
function fill(body:string,values:Record<string,string>){
  return body.replace(/\{\{([^{}]+)\}\}/g,(_,name)=>values[name.trim()]??'')
}

export function Snippets({call,close,t,session,onInsert}:Shared&{session?:Session;onInsert:(text:string)=>Promise<void>}){
  const [list,setList]=useState<Snippet[]>()
  const [draft,setDraft]=useState<Draft>()
  const [pending,setPending]=useState<Pending>()
  const [values,setValues]=useState<Record<string,string>>({})
  const [removing,setRemoving]=useState<string>()
  const {busy,run,error}=useRun(t)
  const reload=useCallback(()=>{void run(async()=>{const r=await call<{snippets:Snippet[]}>('snippet_list');setList(r.snippets)})},[call,run])
  useEffect(()=>{reload()},[reload])
  const insertable=!!session&&session.status==='live'&&session.can_write
  function begin(body:string){
    const names=placeholders(body)
    if(!names.length)return void insert(body)
    setPending({body,names});setValues({})
  }
  function insert(body:string){
    return run(async()=>{
      await onInsert(body)
      close()
    })
  }
  return <Dialog t={t} close={close} title={t('命令片段','Snippets')}><div className="stack snippets">
    {pending?<form onSubmit={e=>{
      e.preventDefault()
      const filled=Object.fromEntries(pending.names.map(name=>[name,(values[name]??'').trim()]))
      if(pending.names.some(name=>!filled[name]))return
      setPending(undefined)
      void insert(fill(pending.body,filled))
    }}>
      <p>{t('填写参数后插入终端。插入后不会自动执行。','Fill in the parameters. Nothing runs until you press Enter.')}</p>
      {pending.names.map(name=><label key={name}>{name}
        <input value={values[name]??''} required autoFocus={name===pending.names[0]} autoComplete="off" spellCheck={false}
          onChange={e=>setValues(v=>({...v,[name]:e.target.value}))}/>
      </label>)}
      {error}
      <footer>
        <button type="button" onClick={()=>setPending(undefined)} disabled={busy}>{t('取消','Cancel')}</button>
        <button className="primary" disabled={busy}>{busy&&<Spin/>}{t('插入终端','Insert')}</button>
      </footer>
    </form>:draft!==undefined?<form onSubmit={e=>{
      e.preventDefault()
      const name=draft.name.trim()
      if(!name||!draft.body.trim())return
      void run(async()=>{
        await call<{id:string;updated_at:number}>('snippet_save',{id:draft.id,name,body:draft.body})
        setDraft(undefined);reload()
      })
    }}>
      <label>{t('名称','Name')}<input value={draft.name} autoFocus autoComplete="off" spellCheck={false} required maxLength={100}
        onChange={e=>setDraft({...draft,name:e.target.value})}/></label>
      <label>{t('正文，可用 {{参数}} 占位符','Body, with {{parameter}} placeholders')}
        <textarea className="files-editor" rows={7} value={draft.body} required spellCheck={false}
          onChange={e=>setDraft({...draft,body:e.target.value})}/></label>
      {error}
      <footer>
        <button type="button" onClick={()=>setDraft(undefined)} disabled={busy}>{t('取消','Cancel')}</button>
        <button className="primary" disabled={busy}>{busy&&<Spin/>}{t('保存','Save')}</button>
      </footer>
    </form>:<><div className="row between">
      <small>{insertable?t('插入到当前会话，按回车前不会执行。','Inserted into the current session. Press Enter to run.'):t('打开一个终端后才能插入。','Open a terminal to insert snippets.')}</small>
      <button className="quiet" onClick={()=>setDraft({id:null,name:'',body:''})} disabled={busy}><Plus/>{t('新建片段','New snippet')}</button>
    </div>
    {error}
    {(list??[]).map(x=><div key={x.id} className="item">
      <div><b>{x.name}</b><small>{x.body.split(/\r?\n/)[0]}</small></div>
      <IconButton icon={SquareTerminal} label={t('插入','Insert')+' '+x.name} disabled={!insertable||busy} onClick={()=>begin(x.body)}/>
      <IconButton icon={Pencil} label={t('编辑','Edit')+' '+x.name} disabled={busy} onClick={()=>setDraft({id:x.id,name:x.name,body:x.body})}/>
      {removing===x.id?<div className="row">
        <button className="quiet" onClick={()=>setRemoving(undefined)}>{t('取消','Cancel')}</button>
        <button className="danger" disabled={busy} onClick={()=>void run(async()=>{await call('snippet_delete',{id:x.id});setRemoving(undefined);reload()})}>{t('删除','Delete')}</button>
      </div>:<IconButton icon={Trash2} label={t('删除','Delete')+' '+x.name} disabled={busy} onClick={()=>setRemoving(x.id)}/>}
    </div>)}
    {list&&!list.length&&<p>{t('还没有片段。常用命令可以带 {{参数}} 保存，插入前再填写。','No snippets yet. Save frequent commands with {{parameters}} and fill them in before inserting.')}</p>}
    {!list&&<div className="row"><Spin/>{t('读取片段…','Loading snippets…')}</div>}
    </>}
  </div></Dialog>
}
