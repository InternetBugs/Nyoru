import { batch, signal } from "nsh";
import { describeError, RpcError, type Rpc } from "./client";
import type { Frame, RpcArgs, SessionSummary } from "./model";

export const inputLimit = 65536;
const bytes = new TextEncoder();
export function oversized(data: string) {
  return data.length > inputLimit || bytes.encode(data).length > inputLimit;
}

export type Control = "claim" | "accept" | "takeover" | "handoff" | "close" | "private" | "share" | "unshare";
type Write = { op: "input"; data: string } | { op: "resize"; cols: number; rows: number };
type Unconfirmed = { id: string; epoch: number; status?: string };
// A tab can be detached and reopened before the result is known. Keep only
// the request reference (never the input or the screen) for this window.
const unconfirmed = new Map<string, Unconfirmed>();

/** One rendered pane. Reads never overlap. Every queued write belongs to
 * the lease and the pane that received it, including deferred clipboard reads. */
export class SessionStream {
  readonly frame = signal<Frame | null>(null);
  readonly pending = signal(false);
  readonly ready = signal(false);
  readonly notice = signal("");
  readonly gap = signal(false);
  readonly generation = signal(0);
  readonly unknown = signal<Unconfirmed | undefined>(undefined);
  private version = 0;
  private stopped = false;
  private reading = false;
  private again = false;
  private writing = false;
  private keepalive = false;
  private failures = 0;
  private timer?: ReturnType<typeof setTimeout>;
  private leaseTimer?: ReturnType<typeof setInterval>;
  private queue: Write[] = [];
  private snapshot = true;
  private minimumEpoch = 0;
  private blocked = false;
  private following?: { text: string; epoch?: number };

  private readonly receiptKey: string;
  constructor(readonly id: string, private rpc: Rpc, private update: (info: SessionSummary) => void, scope = "local") {
    this.receiptKey = scope + "/" + id;
    this.unknown.set(unconfirmed.get(this.receiptKey));
  }

  start() {
    this.leaseTimer = setInterval(() => void this.heartbeat(), 10_000);
    void this.read();
  }

  stop() {
    this.stopped = true;
    clearTimeout(this.timer);
    clearInterval(this.leaseTimer);
    this.invalidate();
    this.frame.set(null);
  }

  writable() {
    const f = this.frame();
    return !this.stopped && this.ready() && !this.pending() && !this.unknown() && !this.blocked &&
      !!f?.can_write && f.status === "live";
  }

  canFollow() {
    const frame = this.frame();
    if (this.following) return true;
    if (!frame?.controller || frame.can_write || frame.private || frame.recipient || frame.status !== "live"
        || this.stopped || !this.ready() || this.pending() || this.unknown() || this.blocked) return false;
    return frame.controller.startsWith("circle@") || (this.receiptKey.includes("/circle@")
      && (frame.controller === "owner" || frame.controller.startsWith("owner@")));
  }

  async follow(data: string) {
    if (!this.canFollow() || !data || oversized(data)) return;
    if (this.following) {
      const text = this.following.text + data;
      if (oversized(text)) {
        this.invalidate();
        throw new Error("待发送按键过多，请核对终端画面。");
      }
      this.following.text = text;
      return;
    }
    const epoch = this.frame()!.epoch;
    this.pending.set(true);
    this.suspend();
    const waiting: { text: string; epoch?: number } = { text: "" };
    this.following = waiting;
    try {
      const result = await this.rpc<SessionSummary>("input", { session_id: this.id, epoch, follow: true, data });
      this.minimumEpoch = Math.max(this.minimumEpoch, result.epoch);
      waiting.epoch = result.epoch;
      if (!this.stopped) this.update(result);
    } catch (cause) {
      this.following = undefined;
      this.remember(cause, epoch + 1);
      throw cause;
    } finally {
      this.pending.set(false);
      await this.read(true);
    }
  }

  // Also used on focus changes. An input already submitted to IPC is never repeated.
  invalidate() {
    this.following = undefined;
    this.queue = [];
    this.generation.set(this.generation() + 1);
  }

  sync(info: SessionSummary) {
    const current = this.frame();
    if (this.stopped || info.session_id !== this.id || info.epoch < this.minimumEpoch) return;
    this.minimumEpoch = info.epoch;
    if (current && (info.epoch > current.epoch || (current.can_write && !info.can_write)
      || (current.status === "live" && info.status === "ended") || current.private !== info.private)) {
      this.suspend();
      void this.read();
    }
  }

  private suspend() {
    this.version++;
    this.ready.set(false);
    this.snapshot = true;
    this.invalidate();
  }

  private remember(cause: unknown, epoch: number) {
    if (!(cause instanceof RpcError) || cause.code !== "RESULT_UNKNOWN") return;
    const lost = { id: cause.requestId ?? "", epoch };
    unconfirmed.set(this.receiptKey, lost);
    this.unknown.set(lost);
  }

  async outcome() {
    const lost = this.unknown();
    if (!lost?.id) return;
    let status: string;
    try {
      status = (await this.rpc<{ status: string }>("operation", { id: lost.id })).status;
    } catch (cause) { status = describeError(cause); }
    if (unconfirmed.get(this.receiptKey) !== lost) return;
    const result = { ...lost, status };
    unconfirmed.set(this.receiptKey, result);
    this.unknown.set(result);
  }

  async read(full = false) {
    if (this.stopped) return;
    if (full) this.snapshot = true;
    if (this.reading || this.pending()) {
      this.again = true;
      return;
    }
    clearTimeout(this.timer);
    this.reading = true;
    this.again = false;
    const version = this.version;
    const prev = this.frame();
    const after = this.snapshot ? undefined : prev?.seq;
    this.snapshot = false;
    let delay = 320;
    try {
      const next = await this.rpc<Frame>("observe", { session_id: this.id, after });
      if (this.stopped || version !== this.version) return;
      if (next.session_id !== this.id || next.epoch < this.minimumEpoch || (prev && next.seq < prev.seq)) {
        throw new Error("后台返回的终端画面已经过期。");
      }
      if (!next.reset && (next.gap || after === undefined || prev?.cols !== next.cols || prev?.rows !== next.rows)) {
        this.gap.set(true);
        throw new Error("正在重新获取完整画面。");
      }
      this.failures = 0;
      this.minimumEpoch = next.epoch;
      const buffered = this.following?.epoch === next.epoch && next.can_write ? this.following.text : "";
      this.following = undefined;
      batch(() => {
        if (prev && (next.epoch !== prev.epoch || next.controller !== prev.controller ||
            next.can_write !== prev.can_write || next.status !== prev.status || next.private !== prev.private)) this.invalidate();
        const lost = unconfirmed.get(this.receiptKey);
        if (lost && next.epoch > lost.epoch && next.can_write) unconfirmed.delete(this.receiptKey);
        this.unknown.set(unconfirmed.get(this.receiptKey));
        this.gap.set(this.gap() || next.gap);
        this.frame.set(next);
        this.ready.set(true);
        this.blocked = false;
        this.notice.set("");
        // Keep large snapshots and scrollback out of the workspace list.
        const { ansi, screen, events, ...summary } = next;
        this.update(summary);
      });
      if (buffered) this.send(buffered);
      if (next.ansi) delay = 85;
    } catch (cause) {
      if (this.stopped || version !== this.version) return;
      this.suspend();
      if (cause instanceof RpcError && ["FORBIDDEN", "UNAUTHORIZED", "NOT_FOUND"].includes(cause.code)) {
        this.frame.set(null);
        this.gap.set(false);
      }
      this.notice.set(describeError(cause));
      delay = Math.min(4500, 400 * 2 ** Math.min(4, this.failures++));
    } finally {
      this.reading = false;
      if (!this.stopped && !this.pending() && (this.again || !this.ready() || this.frame()?.status !== "ended")) {
        this.timer = setTimeout(() => void this.read(), this.again ? 0 : delay);
      }
    }
  }

  async heartbeat() {
    if (!this.writable() || this.keepalive) return;
    this.keepalive = true;
    const version = this.version;
    try {
      const next = await this.rpc<SessionSummary>("heartbeat", { session_id: this.id, epoch: this.frame()!.epoch });
      if (version === this.version) this.sync(next);
    } catch (cause) {
      if (!this.stopped && version === this.version) {
        this.suspend();
        this.notice.set(describeError(cause));
        void this.read();
      }
    } finally { this.keepalive = false; }
  }

  async control(op: Control, args: RpcArgs = {}, expected = this.frame()?.epoch) {
    const current = this.frame();
    if (this.stopped || !current || !this.ready() || current.epoch !== expected || this.pending()
        || current.status !== "live") return false;
    if (["handoff", "close"].includes(op) && !this.writable()) return false;
    this.pending.set(true);
    this.suspend();
    try {
      const next = await this.rpc<SessionSummary>(op, {
        ...args, session_id: this.id, epoch: current.epoch,
        ...(op === "accept" ? { seq: current.seq } : {}),
      });
      if (this.stopped) return false;
      this.minimumEpoch = Math.max(this.minimumEpoch, next.epoch);
      this.update(next);
      return true;
    } catch (cause) {
      this.remember(cause, current.epoch);
      throw cause;
    } finally {
      this.pending.set(false);
      await this.read(true);
    }
  }

  send(data: string, stamp = this.generation()) {
    if (!this.writable() || stamp !== this.generation() || !data || oversized(data)) return false;
    const last = this.queue[this.queue.length - 1];
    if (last?.op === "input" && last.data.length + data.length < 4096) last.data += data;
    else if (this.queue.length < 64) this.queue.push({ op: "input", data });
    else {
      this.invalidate();
      this.notice.set("待发送按键过多，已停止输入。请核对画面。");
      this.blocked = true;
      return false;
    }
    void this.flush();
    return true;
  }

  resize(cols: number, rows: number, stamp: number) {
    if (!this.writable() || stamp !== this.generation()) return;
    cols = Math.min(400, Math.max(2, cols));
    rows = Math.min(200, Math.max(2, rows));
    const last = this.queue[this.queue.length - 1];
    if (last?.op === "resize") this.queue.pop();
    this.queue.push({ op: "resize", cols, rows });
    void this.flush();
  }

  private async flush() {
    if (this.writing) return;
    this.writing = true;
    try {
      while (this.writable() && this.queue.length) {
        const item = this.queue.shift()!;
        const { epoch } = this.frame()!;
        const version = this.version;
        try {
          const info = await this.rpc<SessionSummary>(item.op, { ...item, session_id: this.id, epoch });
          if (version === this.version) this.sync(info);
        } catch (cause) {
          this.remember(cause, epoch);
          if (!this.stopped && this.frame()?.epoch === epoch) {
            this.suspend();
            this.notice.set(describeError(cause));
          }
          break;
        }
      }
    } finally {
      this.writing = false;
      void this.read();
    }
  }
}
