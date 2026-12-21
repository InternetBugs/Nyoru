import { Nyoru } from "nyoru-native";
import type { Reply, RpcArgs } from "./model";

const readOperations = new Set([
  "whoami",
  "status",
  "prepare",
  "hosts",
  "sessions",
  "session",
  "observe",
  "heartbeat",
  "operation",
  "probe", "memory", "events", "agents", "tasks", "peer_info", "web_status",
  "file_list", "file_read", "file_download", "file_transfer_status", "import_scan",
  "snippet_list", "resources", "approval_list", "recovery_list", "forward_list",
  "reverse_list", "reminder_list", "extension_list", "recording_list", "recording_read",
  "backup_config_get", "ssh_key_list", "system_known_hosts", "system_ssh_scan", "connection_log",
]);

export class RpcError extends Error {
  constructor(
    readonly code: string,
    message: string,
    readonly requestId?: string,
  ) {
    super(message);
    this.name = "RpcError";
  }
}

export class NyoruClient {
  // The owner credential stays in Rust. Each window gets a separate Worker lease.
  private readonly viewer = crypto.randomUUID();
  private starting?: Promise<string>;
  constructor(private transport: Pick<typeof Nyoru, "start" | "rpc"> = Nyoru) {}

  async start() {
    this.starting ??= this.transport.start().catch((cause) => {
      this.starting = undefined;
      throw cause;
    });
    return this.starting;
  }

  async rpc<T>(op: string, args: RpcArgs = {}) {
    // approval_decide consumes the composite agent/request reference from approval_list.
    const requestId = op === "approval_decide" ? String(args.request_id ?? "") :
      readOperations.has(op) ? undefined : crypto.randomUUID();
    const request = {
      ...args,
      op,
      viewer: this.viewer,
      ...(requestId ? { request_id: requestId } : {}),
    };
    let raw: string;
    try {
      raw = await this.transport.rpc(JSON.stringify(request));
    } catch {
      this.starting = undefined;
      throw new RpcError(requestId ? "RESULT_UNKNOWN" : "OFFLINE", "后台连接中断", requestId);
    }
    let reply: Reply<T>;
    try {
      reply = JSON.parse(raw) as Reply<T>;
    } catch {
      throw new RpcError(requestId ? "RESULT_UNKNOWN" : "INVALID_REPLY", "后台返回了无法解析的响应", requestId);
    }
    if (!reply || typeof reply.ok !== "boolean" || (reply.ok ? !("data" in reply) : !reply.code)) {
      throw new RpcError(requestId ? "RESULT_UNKNOWN" : "INVALID_REPLY", "后台返回了无效响应", requestId);
    }
    if (!reply.ok) throw new RpcError(reply.code, reply.message, requestId);
    return reply.data;
  }

  async call<T>(op: string, args: RpcArgs = {}) {
    await this.start();
    return this.rpc<T>(op, args);
  }
}

export function describeError(error: unknown) {
  if (error instanceof RpcError) {
    if (error.code === "RESULT_UNKNOWN") {
      return "无法确认操作结果，请先核对当前会话。程序没有自动重试。";
    }
    if (error.code === "CREDENTIAL_REQUIRED") return "这台主机的凭据仍处于锁定状态。";
    if (error.code === "STALE_CONTROL") return "控制权已变化，已清空待发送的按键。";
    if (error.code === "STALE_SCREEN") return "画面已更新，请查看后再次确认。";
    if (error.code === "FORBIDDEN" || error.code === "UNAUTHORIZED") return "当前身份没有执行这个操作的权限。";
    if (error.code === "OFFLINE") return "暂时无法连接本地后台。";
    return error.message || error.code;
  }
  return error instanceof Error ? error.message : String(error);
}

export type Rpc = <T>(op: string, args?: RpcArgs) => Promise<T>;
export let client = new NyoruClient();
export function useTransport(transport: Pick<typeof Nyoru, "start" | "rpc">) {
  client = new NyoruClient(transport);
}
export type Transport = { addr: string } | { relay_addr: string; relay_route: string; relay_token: string };
const peerOperations = new Set(["whoami", "status", "hosts", "sessions", "tasks", "operation", "open", "session",
  "memory", "remember", "observe", "input", "resize", "heartbeat", "close", "claim", "accept", "handoff"]);
export function peerRpc(target: Transport): Rpc {
  return async <T>(op: string, args: RpcArgs = {}) => {
    // The local viewer is not an identity on the peer. The receiving Worker
    // uses the credential explicitly bound to its listener instead.
    if (!peerOperations.has(op) || ["viewer", "token", "agent_token", "worker_token", "web", "auth"].some(k => k in args)) {
      throw new RpcError("FORBIDDEN", "对端不支持此操作");
    }
    const requestId = readOperations.has(op) ? undefined : crypto.randomUUID();
    const request = { ...args, op, request_id: requestId };
    try {
      const reply = await client.call<Reply<T>>("peer_rpc", { ...target, request });
      if (!reply || typeof reply.ok !== "boolean" || (reply.ok ? !("data" in reply) : !reply.code)) throw new Error("对端响应无效");
      if (!reply.ok) throw new RpcError(reply.code, reply.message, requestId);
      return reply.data;
    } catch (e) {
      if (e instanceof RpcError && !["RESULT_UNKNOWN", "PEER_TIMEOUT", "PEER_FAILED", "OFFLINE"].includes(e.code)) throw e;
      throw new RpcError(requestId ? "RESULT_UNKNOWN" : "OFFLINE", "对端响应中断", requestId);
    }
  };
}
export const localCall: Rpc = (op, args) => client.call(op, args);
let route = localCall;
export function currentRoute() { return route; }
export function setRoute(rpc: Rpc) { route = rpc; }
export const call: Rpc = (op, args) => route(op, args);

