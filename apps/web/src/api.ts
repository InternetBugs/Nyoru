export type Rpc = <T = unknown>(op: string, args?: Record<string, unknown>) => Promise<T>
export type Identity = { id: string; owner: boolean; local: boolean; demo: boolean; role: 'owner'|'operate'|'observe'; version: string }
export type Host = { id:string; name:string; host?:string; username?:string; port?:number; tags:string; fingerprint?:string; protected?:boolean; keychain?:boolean; unlocked:boolean; jump?:string[] }
export type Agent = { id:string; label:string; mode:'browser'|'operate'|'observe'|'approve'; host_ids:string[]; expires:number; revoked:boolean }
export type Session = {
  session_id:string; task_id:string; host_id:string; name:string; epoch:number; seq:number; created:number;
  controller:string|null; recipient:string|null; claimed_by:string|null; status:'live'|'ended'; private:boolean;
  can_write:boolean; note:string; participants:string[]; demo:boolean; stage:number
}
export type Activity = {actor:string; op:string; time:number; target?:string}
export type Frame = Session & {events:Activity[]; screen:string; ansi:string; cols:number; rows:number; reset:boolean; gap:boolean; alt:boolean}
export type Memory = {id:string;text:string;author:string;confirmed:boolean;created:number;version:number;reviewer?:string;session_id?:string}
export type Text = (zh:string, en:string) => string
export type MkdirReply = { created: boolean }
export type RenameReply = { renamed: boolean }
export type DeleteReply = { deleted: boolean }
export type UploadReply = { written: number }
export type DownloadReply = { content_b64: string; size: number }
export type TransferStart = { transfer_id:string; direction:'upload'|'download'; size:number; version?:string; chunk_size:number }
export type TransferChunk = { transfer_id:string; offset:number; size:number; data_b64?:string; confirmed:[number,number][]; complete:boolean; already_confirmed?:boolean }
export type TransferStatus = { transfer_id:string; offset:number; size:number; confirmed:[number,number][]; complete:boolean; already_confirmed?:boolean }
// 会话录像（Q41/Q12）：只录输出帧，输入从不落盘。
export type RecordingMeta = {
  session_id:string; host_id:string; host_label:string; started:number; ended:number
  ended_reason:string; cols:number; rows:number; frames:number; truncated:boolean
}
export type RecordingFrame = { seq:number; t_ms:number; data_b64:string }
export type RecordingPage = { meta:RecordingMeta; frames:RecordingFrame[]; last_seq:number }
export type RecordingList = { recordings: RecordingMeta[] }
// 本地端口转发（路线图三）：仅 owner 可管理，监听端口随 Worker 重启失效。
export type Forward = { id:string; listen_port:number; target_host:string; target_port:number; live:boolean }
export type ForwardList = { forwards: Forward[] }
export type ForwardAdd = { id:string; listen_port:number }
export type ForwardRemove = { removed: boolean }
// 反向端口转发（路线图三，-R）：仅 owner 可管理。服务端监听 remote_port，
// 进来的连接转回 Worker 本机 127.0.0.1:local_port；重启后 live=false。
export type ReverseForward = { id:string; host_id:string; remote_port:number; local_port:number; created:number; live:boolean }
export type ReverseList = { items: ReverseForward[] }
export type ReverseAdd = { id:string; remote_port:number; local_port:number }
// 资产到期提醒（路线图三）：凭据/续费等到期事项，仅 owner 可读写。
export type Reminder = { id:string; host_id:string; title:string; note:string; due:number; created:number }
export type ReminderList = { reminders: Reminder[] }
// Q34 可选辅助程序：目标机装有 nyoru CLI 时 resources 响应附带 extended。
// 未装辅助程序时省略；UI 显示灰色提示而不是报错。
export type HelperProc = { pid:number; name:string; cpu_percent:number }
export type HelperDisk = { mount:string; total:number; free:number }
export type ResourceSample = {
  cpu_percent:number|null; mem_used_mb:number|null; mem_total_mb:number|null;
  disk_used_gb:number|null; disk_total_gb:number|null; net_rx_kb:number|null; net_tx_kb:number|null;
  extended?: { procs: HelperProc[]; disks: HelperDisk[] }
}
// Q43 扩展（里程碑三）：带固定 op 边界的外部程序身份。owner 创建并发放
// token，执行期由 Worker 按 allowed_ops 逐请求校验（owner/Agent 面不可达）。
export type Extension = { id:string; name:string; allowed_ops:string[]; enabled:boolean; created:number }
export type ExtensionList = { items: Extension[] }
export type ExtensionAdd = { id:string; token:string }

type Reply<T> = {ok:true; data:T} | {ok:false; code:string; message:string}
type DesktopWindow = {minimize():Promise<void>;toggleMaximize():Promise<void>;close():Promise<void>;isMaximized():Promise<boolean>;onResized(handler:()=>void):Promise<()=>void>}
type Desktop = {core: {invoke: <T>(name:string, data:{request:Record<string,unknown>})=>Promise<Reply<T>>};window:{getCurrentWindow:()=>DesktopWindow}}
const desktop = (window as unknown as {__TAURI__?: Desktop}).__TAURI__
export const native = Boolean(desktop)
export const desktopWindow = () => desktop?.window.getCurrentWindow()
export class Fault extends Error {
  constructor(readonly code:string, message:string, readonly requestId?:string) { super(message) }
}
const reads: Record<string, true> = {
  whoami: true, status: true, prepare: true, hosts: true, probe: true, observe: true, memory: true,
  events: true, agents: true, sessions: true, session: true, tasks: true, heartbeat: true, operation: true,
  peer_info: true, web_status: true, approval_list: true, recovery_list: true, forward_list: true,
  reverse_list: true,
  file_transfer_status: true,
  reminder_list: true,
  extension_list: true,
  recording_list: true, recording_read: true,
  backup_config_get: true,
}

export type PeerTransport = string | { relay_addr: string; relay_route: string; relay_token: string }
export function peerClient(local:Rpc,target:PeerTransport):Rpc {
  return async <T>(op:string,args:Record<string,unknown>={})=>{
    const request_id=reads[op]!==undefined?undefined:crypto.randomUUID()
    const transport=typeof target==='string'?{addr:target}:target
    const result=await local<Reply<T>>('peer_rpc',{...transport,request:{...args,op,request_id}})
    if(!result.ok)throw new Fault(result.code,result.message,request_id)
    return result.data
  }
}

// Credentials and viewer IDs stay in this window only. Only retry reads in the UI.
export function connect(token=''):Rpc {
  const viewer = crypto.randomUUID()
  return async function call<T>(op:string, args:Record<string,unknown>={}):Promise<T> {
    const requestId = reads[op]!==undefined ? undefined : crypto.randomUUID()
    const request = {...args, op, viewer, request_id:requestId}
    let reply:Reply<T>
    try {
      if (desktop) reply = await desktop.core.invoke<T>('nyoru_rpc',{request})
      else {
        const response = await fetch('/v1/rpc', { method:'POST',cache:'no-store',credentials:'omit',redirect:'error',
          headers:{'Content-Type':'application/json','Authorization':'Bearer '+token},
          signal:AbortSignal.timeout(65000), body:JSON.stringify(request) })
        reply = await response.json()
      }
      if (typeof reply?.ok!=='boolean') throw new Error()
    } catch (e) {
      throw new Fault(requestId?'RESULT_UNKNOWN':'OFFLINE',typeof e==='string'?e:'',requestId)
    }
    if(!reply.ok) throw new Fault(reply.code,reply.message,requestId)
    return reply.data
  }
}
export function describe(error:unknown,t:Text) {
  if(error instanceof Fault){
    if(error.code==='RESULT_UNKNOWN') return t('无法确认结果，请核对现场。未自动重试。','Outcome unknown. Check the session. Nothing was retried.')+(error.requestId?' · '+error.requestId:'')
    if(error.code==='OFFLINE') return error.message || t('暂时无法连接后台，正在尝试恢复读取。','Service unavailable. Retrying reads.')
    if(error.code==='FORBIDDEN'||error.code==='UNAUTHORIZED') return t('访问被拒绝。请检查授权及有效期。','Access denied. Check your grant and its expiry.')
    if(error.code==='KEYCHAIN_UNAVAILABLE') return t('系统密钥库不可用，凭据保持锁定。','The system credential store is unavailable. The credential remains locked.')
    if(error.code==='KEYCHAIN_MISSING') return t('系统密钥库中没有这条凭据。','This credential is missing from the system credential store.')
    if(error.code==='KEYCHAIN_INVALID') return t('系统密钥库中的凭据无效。','The credential in the system credential store is invalid.')
    if(error.code==='KEYCHAIN_READ_FAILED') return t('读取系统密钥库失败。','The system credential store could not be read.')
    if(error.code==='KEYCHAIN_WRITE_FAILED') return t('写入系统密钥库失败，凭据没有保存。','The credential was not saved because the system credential store could not be written.')
    if(error.code==='KEYCHAIN_DELETE_FAILED') return t('删除系统密钥库条目失败，主机资料没有移除。','The host was not removed because its system credential entry could not be deleted.')
    return t(error.message || error.code, error.code.replaceAll('_',' ').toLowerCase())
  }
  return error instanceof Error?error.message:t('操作未完成','Action was not completed')
}
export const alive = (a:Agent) => !a.revoked && a.expires*1000>Date.now()
export const timeOf = (seconds:number) => new Date(seconds*1000).toTimeString().slice(0,8)
export function who(id:string|null,t:Text,me?:string) {
  if(!id) return t('无人控制','Unclaimed')
  if(id===me) return t('你','You')
  if(id==='owner'||id.startsWith('owner@')) return t('本人','Owner')
  if(id==='codex'||id==='muse') return id[0].toUpperCase()+id.slice(1)
  return id
}
