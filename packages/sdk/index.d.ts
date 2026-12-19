import type { AgentRequest } from './request.js'
export type { AgentRequest } from './request.js'

export type Reply<T> = { ok: true, data: T } | { ok: false, code: string, message: string }
export interface Identity {
  instance_id: string
  owner: boolean
  role: string
  version: string
}
export interface Task {
  session_id: string
  task_id: string
  host_id: string
  epoch: number
  seq: number
  can_write: boolean
  status: 'live' | 'ended'
}
export interface Operation { op: string, time: number, status: string }
export interface AgentClient {
  rpc(request: { op: 'whoami' | 'status' }): Promise<Reply<Identity>>
  rpc(request: { op: 'tasks' | 'sessions' }): Promise<Reply<Task[]>>
  rpc(request: { op: 'operation', id: string }): Promise<Reply<Operation>>
  rpc(request: AgentRequest): Promise<Reply<unknown>>
}
export function createClient(options: {
  origin: string
  token: string
  timeoutMs?: number
}): AgentClient
