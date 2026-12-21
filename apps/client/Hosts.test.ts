import { expect, test } from "nsh/test";
import { fixture } from "./fixture";

const host = { id: "example", name: "开发机", host: "example.test", username: "tester", port: 22, unlocked: false };
const fingerprint = "SHA256:" + "a".repeat(43);

test("requires fingerprint confirmation before entering credentials in a new SSH connection", async () => {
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
  await app.waitFor("text:我已核对指纹");
  expect(requests.some(r => r.op === "open" || r.op === "unlock")).toBe(false);
});

test("saves the full host form offline and reuses the login only after confirmation", async () => {
  const jump = { ...host, id: "gateway", name: "Gateway", fingerprint, unlocked: true };
  const saved = { ...host, fingerprint: "", unlocked: true, jump: [jump.id] };
  let added = false;
  const { app, requests } = await fixture([], (op, args) => {
    if (op === "hosts") return { ok: true, data: added ? [saved, jump] : [jump] };
    if (op === "add_host") {
      added = true;
      return { ok: true, data: saved };
    }
    if (op === "probe") return { ok: true, data: { fingerprint } };
    if (op === "system_known_hosts") return { ok: true, data: { fingerprints: [fingerprint] } };
    if (op === "edit_host") {
      saved.fingerprint = String(args.fingerprint);
      return { ok: true, data: saved };
    }
  });
  await app.press("id:add-host");
  expect(app.texts()).toContain("常规信息");
  expect(app.texts()).toContain("SSH 登录");
  expect(app.texts().join("")).not.toContain("指纹");
  await app.type("主机地址", host.host);
  await app.type("登录用户", host.username);
  await app.type("显示名称", host.name);
  await app.type("分组", "开发");
  await app.type("标签，可用逗号分隔", "prod,web");
  await app.type("登录密码", "synthetic-only");
  await app.press("Gateway");
  await app.press("保存主机");
  await app.waitFor("id:host-example");
  const target = { host: host.host, port: 22, jump: [jump.id] };
  const add = requests.find(r => r.op === "add_host");
  expect(add).toMatchObject({ ...target, username: host.username, name: host.name, group: "开发", tags: "prod,web", auth: { secret: "synthetic-only" } });
  expect(add?.fingerprint).toBe(undefined);
  expect(requests.some(r => ["probe", "system_known_hosts", "open"].includes(r.op))).toBe(false);
  expect(JSON.stringify(app.storage())).not.toContain("synthetic-only");

  await app.press("id:host-example");
  await app.waitFor("text:我已核对指纹");
  expect(requests.find(r => r.op === "probe")).toMatchObject(target);
  expect(app.texts().join("")).toContain("记录一致");
  expect(app.count("text:登录密码")).toBe(0);
  expect(requests.some(r => ["edit_host", "unlock", "open"].includes(r.op))).toBe(false);
  await app.press("我已核对指纹");
  await app.waitFor("id:tty-term1");
  const pin = requests.find(r => r.op === "edit_host");
  expect(pin).toMatchObject({ host_id: host.id, fingerprint, probed_target: target });
  expect(pin?.auth).toBe(undefined);
  expect(requests.filter(r => r.op === "open").map(r => r.host_id)).toEqual([host.id]);
});

test("connecting on save allows retry and cancellation without saving twice or trusting a key", async () => {
  const saved = { ...host, fingerprint: "", unlocked: true };
  let added = false;
  let attempts = 0;
  const { app, requests } = await fixture([], op => {
    if (op === "hosts") return { ok: true, data: added ? [saved] : [] };
    if (op === "add_host") {
      added = true;
      return { ok: true, data: saved };
    }
    if (op === "probe" && ++attempts === 1) return { ok: false, code: "SSH_TIMEOUT", message: "读取超时" };
    if (op === "probe") return { ok: true, data: { fingerprint } };
  });
  await app.press("id:add-host");
  await app.type("主机地址", host.host);
  await app.type("登录用户", host.username);
  await app.type("登录密码", "fixture-only");
  await app.press("立即连接");
  await app.press("保存主机");
  await app.waitFor("text:读取超时");
  await app.press("读取指纹");
  await app.waitFor("text:我已核对指纹");
  await app.keyboard.press("escape");
  await app.waitFor("id:host-example");
  expect(requests.filter(r => ["add_host", "probe", "edit_host", "unlock", "open"].includes(r.op))
    .map(r => r.op)).toEqual(["add_host", "probe", "probe"]);
});

test("unlocks a protected host after confirming its first fingerprint", async () => {
  const saved = { ...host, protected: true, fingerprint: "" };
  const { app, requests } = await fixture([], op => {
    if (op === "hosts") return { ok: true, data: [saved] };
    if (op === "probe") return { ok: true, data: { fingerprint } };
    if (op === "unlock") return { ok: true, data: { ...saved, fingerprint, unlocked: true } };
  });
  await app.press("id:manage-example");
  await app.press("id:host-connect");
  await app.waitFor("text:我已核对指纹");
  await app.press("我已核对指纹");
  await app.type("凭据保管口令", "fixture-only");
  await app.press("解锁");
  await app.waitFor("id:tty-term1");
  expect(requests.find(r => r.op === "unlock")).toMatchObject({
    host_id: host.id, fingerprint, vault_passphrase: "fixture-only", probed_target: { host: host.host, port: 22, jump: [] },
  });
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
