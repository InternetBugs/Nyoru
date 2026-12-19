import { useRef, useState } from 'react'
import { Check, FileDown, FileUp, ScanSearch } from 'lucide-react'
import { Dialog, Spin, useRun, type Shared } from './ui'

type ScanEntry = {hostname:string;port:number;user:string;label:string;exists:boolean}
type Source = 'openssh'|'csv'|'json'
const sources:{key:Source;zh:string;en:string;hintZh:string;hintEn:string}[] = [
  {key:'openssh',zh:'OpenSSH 配置',en:'OpenSSH config',hintZh:'粘贴 ~/.ssh/config 内容',hintEn:'Paste your ~/.ssh/config'},
  {key:'csv',zh:'CSV',en:'CSV',hintZh:'每行：主机,端口,用户,备注',hintEn:'One host per line: hostname,port,user,label'},
  {key:'json',zh:'JSON',en:'JSON',hintZh:'粘贴主机数组 JSON',hintEn:'Paste a JSON array of hosts'},
]

export function ImportDialog({call,t,close,refresh}:Shared) {
  const [source,setSource]=useState<Source>('openssh')
  const [content,setContent]=useState('')
  const [entries,setEntries]=useState<ScanEntry[]|undefined>()
  const [chosen,choose]=useState<boolean[]>([])
  const [added,setAdded]=useState(-1)
  const file=useRef<HTMLInputElement>(null)
  const {busy,error,run}=useRun(t)
  const current=sources.find(s=>s.key===source)!
  const load=async(list:FileList|null)=>{
    const text=list?.[0]?await list[0].text():''
    if(text)setContent(text)
    if(file.current)file.current.value=''
  }
  const scan=()=>run(async()=>{
    const result=await call<{entries:ScanEntry[]}>('import_scan',{source,content})
    setEntries(result.entries)
    choose(result.entries.map(e=>!e.exists))
  })
  const commit=()=>run(async()=>{
    const picked=(entries??[]).filter((_,i)=>chosen[i])
    const result=await call<{added:string[]}>('import_commit',{entries:picked.map(e=>({hostname:e.hostname,port:e.port,user:e.user,label:e.label}))})
    setAdded(result.added.length)
    await refresh()
  })
  const checked=chosen.filter(Boolean).length
  return <Dialog t={t} close={()=>!busy&&close()} wide title={t('导入主机','Import hosts')}>
    <div className="stack">
      {added>=0?<>
        <p className="files-note">{t(`已导入 ${added} 台主机。`,'Imported '+added+' hosts.')}</p>
        <footer><button className="primary" autoFocus onClick={close}><Check/>{t('完成','Done')}</button></footer>
      </>:<>
        <div className="segments" role="radiogroup" aria-label={t('来源格式','Source format')}>
          {sources.map(s=><button key={s.key} type="button" role="radio" aria-checked={source===s.key} aria-pressed={source===s.key} onClick={()=>{setSource(s.key);setEntries(undefined)}}>{s.key===source?<Check/>:null}{t(s.zh,s.en)}</button>)}
        </div>
        <label className="between"><span>{t('内容','Content')}</span>
          <button type="button" className="link" onClick={()=>file.current?.click()}><FileUp/>{t('选择文件','Choose file')}</button></label>
        <input ref={file} type="file" hidden accept=".txt,.conf,.csv,.json,text/*" onChange={e=>void load(e.target.files)}/>
        <textarea rows={5} spellCheck={false} value={content} placeholder={t(current.hintZh,current.hintEn)} onChange={e=>{setContent(e.target.value);setEntries(undefined)}}/>
        {!entries&&<p className="tip"><ScanSearch/>{t('先预览，再选择要导入的主机。导入时不会执行配置中的命令。','Preview first, then pick hosts to import. No config commands are executed.')}</p>}
        {entries&&<>
          <table className="import-table">
            <thead><tr><th/><th>{t('主机','Host')}</th><th>{t('端口','Port')}</th><th>{t('用户','User')}</th><th>{t('名称','Label')}</th></tr></thead>
            <tbody>{entries.map((e,i)=><tr key={i} className={e.exists?'exists':''}>
              <td><input type="checkbox" aria-label={t('导入','Import')+' '+e.hostname} checked={chosen[i]??false} onChange={ev=>choose(list=>list.map((v,j)=>j===i?ev.target.checked:v))}/></td>
              <td>{e.hostname}</td><td>{e.port||22}</td><td>{e.user||'—'}</td>
              <td>{e.label||'—'}{e.exists&&<small>{t('已存在','Already exists')}</small>}</td>
            </tr>)}</tbody>
          </table>
          {!entries.length&&<p>{t('没有解析出主机。检查内容与来源格式是否匹配。','No hosts parsed. Check that the content matches the selected format.')}</p>}
        </>}
        {error}
        <footer>
          <button type="button" disabled={busy} onClick={close}>{t('取消','Cancel')}</button>
          {!entries?<button type="button" className="primary" disabled={busy||!content.trim()} onClick={()=>void scan()}>{busy?<Spin/>:<ScanSearch/>}{t('预览','Preview')}</button>:
          <button type="button" className="primary" disabled={busy||!checked} onClick={()=>void commit()}>{busy?<Spin/>:<FileDown/>}{t('导入','Import')+' ('+checked+')'}</button>}
        </footer>
      </>}
    </div>
  </Dialog>
}
