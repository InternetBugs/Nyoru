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
  private started = false;

  async start() {
    if (this.started) return;
    await Nyoru.start();
    this.started = true;
  }

  async rpc<T>(op: string, args: RpcArgs = {}) {
    const requestId = readOperations.has(op) ? undefined : crypto.randomUUID();
    const request = {
      ...args,
      op,
      ...(requestId ? { request_id: requestId } : {}),
    };
    const raw = await Nyoru.rpc(JSON.stringify(request));
    let reply: Reply<T>;
    try {
      reply = JSON.parse(raw) as Reply<T>;
    } catch {
      throw new RpcError("INVALID_REPLY", "后台返回了无法解析的响应", requestId);
    }
    if (!reply || typeof reply.ok !== "boolean") {
      throw new RpcError("INVALID_REPLY", "后台返回了无效响应", requestId);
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
    if (error.code === "FORBIDDEN" || error.code === "UNAUTHORIZED") return "当前身份没有执行这个操作的权限。";
    if (error.code === "OFFLINE") return "暂时无法连接本地后台。";
    return error.message || error.code;
  }
  return error instanceof Error ? error.message : String(error);
}

