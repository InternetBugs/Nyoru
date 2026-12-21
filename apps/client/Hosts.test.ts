import { expect, test } from "nsh/test";
import { fixture } from "./fixture";

const host = { id: "example", name: "开发机", host: "example.test", username: "tester", port: 22, unlocked: false };
const fingerprint = "SHA256:" + "a".repeat(43);

test("requires independent fingerprint confirmation before saving credentials", async () => {
  const { app, requests } = await fixture([], op => {
    if (op === "probe") return { ok: true, data: { fingerprint } };
    if (op === "add_host") return { ok: true, data: { ...host, unlocked: true } };
  });
  await app.press("id:new-ssh");
  await app.type("主机地址", "example.test");
  await app.press("读取指纹");
  expect(app.count("text:保存主机")).toBe(0);
  expect(requests.find(r => r.op === "probe")).toMatchObject({ host: host.host, port: 22 });
  await app.press("我已核对指纹");
  await app.type("登录用户", "tester");
  await app.type("登录密码", "synthetic-only");
  await app.press("保存主机");
  expect(requests.find(r => r.op === "add_host")).toMatchObject({ username: "tester", fingerprint, system_keychain: false });
  expect(requests.find(r => r.op === "open")?.host_id).toBe(host.id);
  expect(JSON.stringify(app.storage())).not.toContain("synthetic-only");
});

test("an imported host still requires fingerprint pinning", async () => {
  const { app, requests } = await fixture([], op => {
    if (op === "hosts") return { ok: true, data: [host] };
    if (op === "probe") return { ok: true, data: { fingerprint } };
  });
  await app.press("id:host-example");
  await app.press("读取指纹");
  expect(app.texts()).toContain("我已核对指纹");
  expect(requests.some(r => r.op === "open" || r.op === "unlock")).toBe(false);
});

test("adds a host manually from the host library without opening a session", async () => {
  const existing = { id: "saved", name: "Saved", host: "saved.test", username: "me", port: 22, unlocked: false };
  const { app, requests } = await fixture([], op => {
    if (op === "hosts") return { ok: true, data: [existing] };
    if (op === "probe") return { ok: true, data: { fingerprint } };
    if (op === "add_host") return { ok: true, data: { ...host, id: "added", unlocked: true } };
  });
  await app.press("id:add-host");
  await app.type("主机地址", "manual.test");
  await app.press("读取指纹");
  await app.press("我已核对指纹");
  await app.type("登录用户", "ops");
  await app.type("显示名称", "手动主机");
  await app.type("标签，可用逗号分隔", "prod,web");
  await app.type("登录密码", "synthetic-only");
  await app.press("保存主机");
  expect(requests.find(r => r.op === "probe")).toMatchObject({ host: "manual.test", port: 22 });
  expect(requests.find(r => r.op === "add_host")).toMatchObject({ host: "manual.test", port: 22, username: "ops", name: "手动主机", tags: "prod,web", fingerprint });
  expect(requests.some(r => r.op === "open")).toBe(false);
});

test("previews an import and submits only selected new entries", async () => {
  const entry = { hostname: "example.test", user: "test", label: "demo", port: 22 };
  const { app, requests } = await fixture([], op => {
    if (op === "import_scan") return { ok: true, data: { entries: [{ ...entry, exists: false }, { ...entry, exists: true }] } };
  });
  await app.press("导入");
  await app.press("CSV");
  await app.type("粘贴主机资料", "example.test,22,test,demo");
  await app.press("预览导入");
  await app.press("导入选中主机 · 1");
  expect(requests.find(r => r.op === "import_commit")?.entries).toEqual([entry]);
});
