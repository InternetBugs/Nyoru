import { Buffer } from "buffer";
import { createHash } from "crypto";
import { Nyoru } from "nyoru-native";
import { signal } from "nsh";
import { call, RpcError, type Rpc } from "./client";

export const maxFileSize = 512 * 1024 * 1024;
export function joinRemote(dir: string, name: string) {
  if (!name.trim() || name === "." || name === ".." || /[\\/\x00-\x1f\x7f]/.test(name) || /^[a-z]:/i.test(name)) throw new Error("无效的文件名。");
  if (dir === "/") return "/" + name;
  return dir === "." ? name : dir.replace(/\/+$/, "") + "/" + name;
}

type Start = { transfer_id: string; size: number; chunk_size: number };
type Progress = { confirmed: [number, number][]; data_b64?: string };
type Direction = { file: Blob; overwrite: boolean } | { destination: string; size: number };

// A paused job holds only the picker handle and the incremental hash. A resume
// is explicit and starts by checking the Worker's durable byte ranges.
export class Transfer {
  readonly offset = signal(0);
  readonly state = signal<"new" | "running" | "paused" | "done" | "unknown" | "failed">("new");
  readonly size: number;
  private id = "";
  private chunkSize = 0;
  private staged = "";
  private pauseRequested = false;
  private hash = createHash("sha256");
  private digest?: string;

  constructor(readonly host: string, readonly path: string, private source: Direction, private rpc: Rpc = call) {
    this.size = "file" in source ? source.file.size : source.size;
    if (!Number.isSafeInteger(this.size) || this.size < 0 || this.size > maxFileSize) throw new Error("文件上限为 512 MiB。");
  }

  pause() { this.pauseRequested = true; }

  async cancel() {
    if (this.state() === "running" || this.state() === "done") return;
    if (this.staged) await Nyoru.endDownload(this.staged, false);
    this.staged = "";
    if (this.id && this.state() !== "unknown") {
      await this.rpc("file_transfer_cancel", { host_id: this.host, transfer_id: this.id });
    }
  }

  async run() {
    if (!["new", "paused"].includes(this.state())) return;
    this.state.set("running");
    this.pauseRequested = false;
    const host_id = this.host;
    let finishing = false;
    try {
      let confirmed: [number, number][] = [];
      if (!this.id) {
        if ("destination" in this.source) {
          this.staged = crypto.randomUUID();
          await Nyoru.beginDownload(this.staged, this.source.destination, this.size);
        }
        const start = await this.rpc<Start>("file_transfer_start", {
          host_id, path: this.path, size: this.size,
          direction: "file" in this.source ? "upload" : "download",
          overwrite: "file" in this.source && this.source.overwrite,
        });
        this.id = start.transfer_id;
        this.chunkSize = start.chunk_size;
        if (!this.id || this.size !== start.size || !Number.isInteger(this.chunkSize) || this.chunkSize <= 0 || this.chunkSize > 524288) {
          this.state.set("failed");
          throw new Error("传输大小或分块协议不匹配。");
        }
      } else {
        confirmed = (await this.rpc<Progress>("file_transfer_status", { host_id, transfer_id: this.id })).confirmed;
      }
      const job = { host_id, transfer_id: this.id };
      while (this.offset() < this.size) {
        if (this.pauseRequested) { this.state.set("paused"); return; }
        const offset = this.offset();
        const end = Math.min(offset + this.chunkSize, this.size);
        let chunk: Uint8Array;
        if ("file" in this.source) {
          chunk = new Uint8Array(await this.source.file.slice(offset, end).arrayBuffer());
          if (chunk.length !== end - offset) throw new Error("本地文件已变化。");
          if (!confirmed.some(([lo, hi]) => lo <= offset && hi >= end)) {
            const result = await this.rpc<Progress>("file_transfer_chunk", { ...job, offset, data_b64: Buffer.from(chunk).toString("base64") });
            if (!result.confirmed.some(([lo, hi]) => lo <= offset && hi >= end)) throw new Error("后台尚未确认这个分块，请核对后继续。");
          }
        } else {
          const piece = await this.rpc<Progress>("file_transfer_chunk", { ...job, offset, length: end - offset });
          chunk = Buffer.from(piece.data_b64 ?? "", "base64");
          if (chunk.length !== end - offset) throw new Error("下载内容长度不符。");
          await Nyoru.appendDownload(this.staged, offset, piece.data_b64!);
        }
        this.hash.update(chunk);
        this.offset.set(end);
      }
      if (this.pauseRequested) { this.state.set("paused"); return; }
      finishing = true;
      this.digest ??= this.hash.digest("hex");
      const result = await this.rpc<{ sha256: string; complete: boolean }>("file_transfer_finish", { ...job, sha256: this.digest });
      this.id = "";
      if (!result.complete || result.sha256 !== this.digest) throw new Error("文件校验失败。");
      if (this.staged) await Nyoru.endDownload(this.staged, true);
      this.staged = "";
      this.state.set("done");
    } catch (cause) {
      if (this.state() === "running") {
        const unknown = cause instanceof RpcError && cause.code === "RESULT_UNKNOWN";
        this.state.set((finishing || !this.id) && unknown ? "unknown" : !this.id || finishing ? "failed" : "paused");
      }
      throw cause;
    }
  }
}
