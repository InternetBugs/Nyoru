import { expect, test } from "nsh/test";
import { RpcError, type Rpc } from "./src/client";
import type { Frame, RpcArgs } from "./src/model";
import { SessionStream, oversized } from "./src/session-stream";

function fixture(id: string, handle: (op: string, args: RpcArgs, frame: Frame) => unknown) {
  const frame: Frame = { session_id: id, host_id: "example", name: id, controller: "owner", can_write: true,
    epoch: 4, seq: 3, status: "live", rows: 22, cols: 80, events: [], screen: "ok", ansi: "ok", reset: true, gap: false, alt: false };
  const rpc = (async (op, args = {}) => (await handle(op, args, frame)) ?? { ...frame }) as Rpc;
  return new SessionStream(id, rpc, () => {});
}

test("freezes an uncertain write across reads and only queries its receipt", async () => {
  const writes: string[] = [];
  const stream = fixture("lost", (op, args, f) => {
    if (op === "input") {
      writes.push(String(args.data));
      throw new RpcError("RESULT_UNKNOWN", "lost", "req1");
    }
    if (op === "operation") return { status: args.id === "req1" ? "RECORDED" : "other" };
    if (op === "takeover") f.epoch++;
  });
  await stream.read();
  stream.send("first");
  stream.send("queued");
  await Promise.resolve();
  await stream.read();
  expect(stream.send("late")).toBe(false);
  await stream.outcome();
  expect(stream.unknown()?.status).toBe("RECORDED");
  expect(writes).toEqual(["first"]);
  await stream.control("takeover");
  expect(stream.writable()).toBe(true);
  stream.stop();
});

test("stops old keys, resyncs a dropped connection and clears denied history", async () => {
  let reads = 0;
  const offsets: unknown[] = [];
  const stream = fixture("lost-lease", (op, args, f) => {
    if (op !== "observe") throw new Error("unexpected write");
    offsets.push(args.after);
    if (++reads === 2) throw new RpcError("OFFLINE", "offline");
    if (reads === 3) { f.epoch++; f.gap = true; }
    if (reads === 4) throw new RpcError("FORBIDDEN", "revoked");
  });
  await stream.read();
  const stamp = stream.generation();
  await stream.read();
  expect(stream.writable()).toBe(false);
  await stream.read();
  expect(stream.gap()).toBe(true);
  expect(stream.send("stale", stamp)).toBe(false);
  expect(offsets).toEqual([undefined, 3, undefined]);
  await stream.read();
  expect(stream.frame()).toBe(null);
  stream.stop();
});

test("requires a fresh observed frame to accept and never resizes a spectator", async () => {
  const ops: string[] = [];
  const stream = fixture("handoff", (op, args, f) => {
    ops.push(op);
    if (ops.length === 1) { f.can_write = false; f.recipient = "owner"; }
    if (op === "claim") { f.claimed_by = "owner"; f.seq = 5; }
    if (op === "accept") { f.can_write = args.seq === 5 && args.epoch === f.epoch; f.epoch++; }
  });
  await stream.read();
  stream.resize(38, 20, stream.generation());
  expect(stream.send("ignored")).toBe(false);
  await stream.control("claim");
  await stream.control("accept");
  expect(stream.writable()).toBe(true);
  expect(ops).toEqual(["observe", "claim", "observe", "accept", "observe"]);
  stream.stop();
});

test("caps terminal input in UTF-8 bytes", () => {
  expect(oversized("测".repeat(22000))).toBe(true);
  expect(oversized("x".repeat(65536))).toBe(false);
});

test("queues typing during a circle takeover only for the newly verified lease", async () => {
  const writes: unknown[] = [];
  const stream = fixture("follow", (op, args, frame) => {
    if (op === "observe" && !writes.length) {
      frame.controller = "circle@remote.viewer";
      frame.can_write = false;
    }
    if (op === "input") {
      writes.push([args.data, args.epoch]);
      if (args.follow) {
        frame.can_write = true;
        frame.controller = "owner";
        frame.epoch++;
      }
    }
  });
  await stream.read();
  const first = stream.follow("a");
  await stream.follow("b");
  await first;
  expect(writes).toEqual([["a", 4], ["b", 5]]);
  stream.stop();
});
