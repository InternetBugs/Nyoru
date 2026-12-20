import { expect, test } from "nsh/test";
import { type Rpc, RpcError } from "./src/client";
import { Transfer, joinRemote } from "./src/transfer";

test("upload resumes with a status read and skips confirmed bytes", async () => {
  const ops: string[] = [];
  const sent: unknown[] = [];
  const rpc = (async (op, args = {}) => {
    ops.push(op);
    if (op === "file_transfer_start") return { transfer_id: "upload", size: 3, chunk_size: 2 };
    if (op === "file_transfer_status") return { confirmed: [[0, 2]] };
    if (op === "file_transfer_chunk") {
      sent.push(args.data_b64);
      if (args.offset === 0) throw new RpcError("RESULT_UNKNOWN", "lost", "chunk");
      return { confirmed: [[0, 3]] };
    }
    if (op === "file_transfer_finish") return { complete: true, sha256: "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad" };
  }) as Rpc;
  const t = new Transfer("example", "/file", { file: new Blob(["abc"]), overwrite: false }, rpc);
  await expect(t.run()).rejects.toMatchObject({ code: "RESULT_UNKNOWN" });
  expect(t.state()).toBe("paused");
  await t.run();
  expect(ops[2]).toBe("file_transfer_status");
  expect(sent).toEqual(["YWI=", "Yw=="]);
  expect(t.state()).toBe("done");
});

test("keeps file operations within the selected directory", () => {
  expect(joinRemote("/tmp", "中文.txt")).toBe("/tmp/中文.txt");
  expect(() => joinRemote("/tmp", "..")).toThrow();
  expect(() => joinRemote("/tmp", "a/b")).toThrow();
});
