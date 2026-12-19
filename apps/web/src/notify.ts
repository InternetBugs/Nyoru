// Task notifications (product.md Q42): a desktop notification plus an optional
// webhook, derived only from the session snapshots the workspace already polls.
export type NotifyPrefs={desktop:boolean;webhook:string}
export type NotifyKind='task_done'|'handoff'|'ended'|'reminder'
const KEY='nyoru.notify'
export function loadNotifyPrefs():NotifyPrefs{
  let desktop=true,webhook=''
  try{
    const saved:unknown=JSON.parse(localStorage.getItem(KEY)??'')
    if(saved&&typeof saved==='object'){
      const p=saved as{desktop?:unknown;webhook?:unknown}
      if(typeof p.desktop==='boolean')desktop=p.desktop
      if(typeof p.webhook==='string')webhook=p.webhook
    }
  }catch{/* optional preferences */}
  return {desktop,webhook:webhook.trim()}
}
export function saveNotifyPrefs(p:NotifyPrefs){
  try{localStorage.setItem(KEY,JSON.stringify({desktop:p.desktop,webhook:p.webhook.trim()}))}catch{/* optional preferences */}
}
// Only called from the settings toggle. A denial or an unsupported engine
// degrades to silence; nothing is ever surfaced as an error.
export function askNotifyPermission():Promise<void>{
  try{
    if(typeof Notification==='undefined'||Notification.permission!=='default')return Promise.resolve()
    return Promise.resolve(Notification.requestPermission()).then(()=>{}).catch(()=>{})
  }catch{return Promise.resolve()}
}
export function sendNotify(prefs:NotifyPrefs,kind:NotifyKind,info:{host:string;sessionId:string;title:string;body:string}){
  if(prefs.desktop&&typeof Notification!=='undefined'&&Notification.permission==='granted'){
    try{new Notification(info.title,{body:info.body,tag:'nyoru:'+kind+':'+info.sessionId})}catch{/* silent degradation */}
  }
  if(prefs.webhook){
    // Fire-and-forget: one console line on failure, never retried, never blocking the UI.
    try{
      void fetch(prefs.webhook,{method:'POST',headers:{'Content-Type':'application/json'},keepalive:true,
        body:JSON.stringify({type:kind,host:info.host,session_id:info.sessionId,time:new Date().toISOString()})})
        .catch(e=>console.warn('nyoru webhook failed:',e))
    }catch(e){console.warn('nyoru webhook failed:',e)}
  }
}
