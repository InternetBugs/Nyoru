import { useState } from 'react'
import { ArrowRight, Check, ChevronUp, Fingerprint, KeyRound, LockKeyhole, Plus, ShieldCheck, X } from 'lucide-react'
import { Dialog, Spin, useRun, type Shared } from './ui'
import type { Host } from './api'

export function HostDialog({call,t,close,host,done,hosts=[]}:Shared&{host?:Host;done:(host:Host,connect:boolean)=>Promise<void>;hosts?:Host[]}) {
  const [fingerprint,setFingerprint]=useState(host?.fingerprint||'')
  const [address,setAddress]=useState(host?.host||'')
  const [port,setPort]=useState(String(host?.port||22))
  const [verified,verify]=useState(!!host)
  const [auth,setAuth]=useState('password')
  const [savePassword,setSavePassword]=useState(true)
  const [saveKey,setSaveKey]=useState(false)
  const [connect,open]=useState(true)
  const [jump,setJump]=useState<string[]>(host?.jump?[...host.jump].reverse():[])
  const {busy,error,run}=useRun(t)
  const needsVault=!!host?.protected&&!host.keychain
  const locked=needsVault||!!host?.keychain||!!host?.saved_login
  const pinned=!!fingerprint
  const chainChanged=host?!host.jump||host.jump.length!==jump.length||host.jump.some((id,i)=>id!==[...jump].reverse()[i]):false
  const chain=(<div className="jump-edit"><b>{t('跳板链（可选）','Jump chain (optional)')}</b>
    {jump.length?<ol className="jump-chain">
      {jump.map((id,i)=><li key={id}><span>{hosts.find(h=>h.id===id)?.name||id.slice(0,8)}</span>
        <span className="file-actions"><button type="button" className="icon" title={t('上移','Move up')} disabled={i===0} onClick={()=>setJump(jump.slice(0,i-1).concat(jump[i],jump[i-1],jump.slice(i+1)))}><ChevronUp/></button>
        <button type="button" className="icon" title={t('移除','Remove')} onClick={()=>setJump(jump.filter(x=>x!==id))}><X/></button></span></li>)}
    </ol>:<p className="tip">{t('直连。需要跳板时从下方选择，按连接顺序排列。','Direct connection. Pick jump hosts below in connection order.')}</p>}
    <div className="jump-pick">{hosts.filter(h=>!jump.includes(h.id)&&h.id!==host?.id).map(h=><button type="button" key={h.id} onClick={()=>setJump([...jump,h.id])}><Plus/>{h.name}</button>)}</div>
    <small>{t('连接路径','Route')}: {t('本机','local')}{' → '}{jump.map(id=>hosts.find(h=>h.id===id)?.name||id.slice(0,8)).join(' → ')} → {host?host.name:address.trim()||t('目标','target')}</small>
    {host&&<button type="button" disabled={busy||!chainChanged} onClick={()=>run(async()=>{const result=await call<{id:string;jump:string[]}>('set_host_jump',{host_id:host.id,jump:[...jump].reverse()});setJump(result.jump?[...result.jump].reverse():[])})}>{t('保存跳板链','Save jump chain')}</button>}
  </div>)
  const save=async(form:FormData)=>{
    const get=(id:string)=>String(form.get(id)||'')
    if(!pinned) {
      const result=await call<{fingerprint:string}>('probe',{host:address.trim(),port:Number(port)})
      setFingerprint(result.fingerprint)
      return
    }
    if(!verified)throw new Error(t('先通过独立渠道确认主机指纹','Verify the fingerprint independently first'))
    const credentials=locked?undefined:auth==='key'?{kind:'key',pem:get('pem'),passphrase:get('passphrase')||undefined}:{kind:auth, secret:get('secret')}
    const record=host?{host_id:host.id,fingerprint}:{name:get('name').trim()||address.trim(),host:address.trim(),port:Number(port),username:get('username').trim(),fingerprint,tags:get('tags').trim(),group:get('group').trim()||undefined,jump:[...jump].reverse()}
    const result=await call<Host>(host?'unlock':'add_host',{
      ...record,auth:credentials,save_credential:locked?undefined:auth==='key'?saveKey:savePassword,
      ...(needsVault?{vault_passphrase:get('vault')}:{})
    })
    await done(result,connect)
  }
  return <Dialog t={t} title={host?t('解锁主机','Unlock host')+' · '+host.name:t('新建 SSH 连接','New SSH connection')} close={()=>!busy&&close()}>
    <form className="stack" autoComplete="off" onSubmit={e=>{e.preventDefault();const data=new FormData(e.currentTarget);void run(()=>save(data))}}>
      {!host&&<>
        <div className="fields endpoint"><label>{t('主机地址','Hostname')}<input required autoFocus name="host" placeholder="example.net" maxLength={253} disabled={busy||pinned} value={address} onChange={e=>setAddress(e.target.value)}/></label>
          <label>{t('端口','Port')}<input type="number" required min={1} max={65535} disabled={busy||pinned} value={port} onChange={e=>setPort(e.target.value)}/></label></div>
        {!pinned?<p className="tip"><ShieldCheck/>{t('先读取主机公钥。核对指纹后再填写登录信息。','Read the public host key first. Verify its fingerprint before entering credentials.')}</p>:
        <section className="verify"><div className="between"><b><Fingerprint size={16}/> {t('主机指纹','Host fingerprint')}</b><button type="button" className="link" onClick={()=>{setFingerprint('');verify(false)}}>{t('更改地址','Edit address')}</button></div><code>{fingerprint}</code>
          <label className="check"><input type="checkbox" checked={verified} onChange={e=>verify(e.target.checked)}/>{t('我已通过可信渠道核对该指纹','I verified this key through a trusted channel')}</label></section>}
        {verified&&<><div className="fields"><label>{t('显示名称','Display name')}<input name="name" placeholder={address} maxLength={80}/></label>
          <label>{t('登录用户','SSH user')}<input required name="username" placeholder="deploy" maxLength={120}/></label></div>
          <div className="fields"><label>{t('分组','Group')}<input name="group" placeholder={t('可选，同组主机可共享分组级记忆','Optional. Hosts in a group share group-level memory')} maxLength={96}/></label>
          <label>{t('标签','Tags')}<input name="tags" placeholder={t('可选，用逗号分隔','Optional, comma separated')} maxLength={500}/></label></div>
          {chain}</>}
      </>}
      {verified&&<>
        {!locked&&<><div className="segments">{['password','key'].map(key=><button key={key} type="button" aria-pressed={auth===key} onClick={()=>setAuth(key)}>{key==='key'?<><KeyRound/>{t('私钥','Private key')}</>:<><LockKeyhole/>{t('密码','Password')}</>}</button>)}</div>
          {auth==='key'?<><label>{t('私钥内容','Private key')}<textarea spellCheck={false} required name="pem" rows={4} placeholder="-----BEGIN OPENSSH PRIVATE KEY-----"/></label><label>{t('私钥口令（可选）','Key passphrase (optional)')}<input type="password" name="passphrase" autoComplete="new-password"/></label></>:<label>{t('SSH 密码','SSH password')}<input required type="password" name="secret" autoComplete="new-password"/></label>}</>}
        {host&&chain}
        {!locked&&<label className="check">
          <input type="checkbox" checked={auth==='key'?saveKey:savePassword}
            onChange={e=>auth==='key'?setSaveKey(e.target.checked):setSavePassword(e.target.checked)}/>
          {auth==='key'?t('保存私钥','Save private key'):t('保存密码','Save password')}
        </label>}
        {needsVault&&<label>{t('凭据保管口令','Vault passphrase')}
          <input name="vault" type="password" required autoComplete="off"/>
        </label>}
        <label className="check"><input type="checkbox" checked={connect} onChange={e=>open(e.target.checked)}/>{t('立即打开终端','Open a terminal now')}</label>
      </>}
      {error}<footer><button type="button" disabled={busy} onClick={close}>{t('取消','Cancel')}</button><button disabled={busy||(pinned&&!verified)} className="primary">{busy?<Spin/>:pinned?<Check/>:<ArrowRight/>}{!pinned?t('读取指纹','Read fingerprint'):host?t('解锁','Unlock'):t('保存主机','Save host')}</button></footer>
    </form>
  </Dialog>
}
