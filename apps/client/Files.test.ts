import { expect, test } from "nsh/test";
import { fixture } from "./fixture";

const host = { id: "host", name: "dev", unlocked: true };
test("rechecks a remote editor conflict without overwriting a newer version", async () => {
  let version = "a";
  const { app, requests } = await fixture([], (op, r) => {
    if (op === "hosts") return { ok: true, data: [host] };
    if (op === "file_list") return { ok: true, data: { entries: [{ name: "file.txt", size: 3, is_dir: false }] } };
    if (op === "file_read") return { ok: true, data: { version, data: version === "a" ? "YWJj" : "eHl6" } };
    if (op === "file_write" && r.expected_version === "a") {
      version = "b"; return { ok: false, code: "SFTP_CONFLICT", message: "changed" };
    }
  });
  await app.press("id:manage-host");
  await app.press("文件");
  await app.press("file.txt");
  await app.type("id:file-editor", "draft");
  await app.press("保存并复查");
  await app.waitFor("text:保留草稿，以最新版本为基准");
  expect(app.value("id:file-editor")).toContain("draft");
  expect(requests.filter(r => r.op === "file_write").length).toBe(1);
  await app.press("保留草稿，以最新版本为基准");
  await app.press("保存并复查");
  expect(requests.filter(r => r.op === "file_write").map(r => r.expected_version)).toEqual(["a", "b"]);
});

test("loads the selected upload from the system picker only on confirmation", async () => {
  const { app, requests } = await fixture([], (op, r) => {
    if (op === "hosts") return { ok: true, data: [host] };
    if (op === "file_list") return { ok: true, data: { entries: [] } };
    if (op === "file_transfer_start") return { ok: true, data: { transfer_id: "a", size: 3, chunk_size: 100 } };
    if (op === "file_transfer_chunk") return { ok: true, data: { confirmed: [[0, 3]] } };
    if (op === "file_transfer_finish") return { ok: true, data: { sha256: r.sha256, complete: true } };
  });
  app.onPick(() => [{ name: "demo.txt", data: new Uint8Array([97,98,99]) }]);
  await app.press("id:manage-host");
  await app.press("文件");
  await app.press("上传");
  expect(requests.some(r => r.op === "file_transfer_start")).toBe(false);
  await app.press("确认上传");
  await app.waitFor("text:文件已传输，SHA-256 校验通过。");
  expect(requests.find(r => r.op === "file_transfer_start")).toMatchObject({ path: "/demo.txt", overwrite: false });
  expect(requests.find(r => r.op === "file_transfer_chunk")?.data_b64).toBe("YWJj");
});
