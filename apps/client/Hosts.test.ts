import { expect, test } from "nsh/test";
import { fixture } from "./fixture";

const host = { id: "example", name: "开发机", host: "example.test", username: "tester", port: 22, unlocked: false };
const fingerprint = "SHA256:" + "a".repeat(43);

test("pins a first-use key without a confirmation step in a new SSH connection", async () => {
  const { app, requests } = await fixture([], op => {
    if (op === "probe") return { ok: true, data: { fingerprint } };
    if (op === "add_host") return { ok: true, data: { ...host, unlocked: true } };
  });
  await app.press("id:new-ssh");
  await app.type("主机地址", "example.test");
  await app.press("下一步");
  await app.waitFor("text:登录密码");
  expect(app.texts().join("")).not.toContain("指纹");
  expect(requests.find(r => r.op === "probe")).toMatchObject({ host: host.host, port: 22 });
  await app.type("登录用户", "tester");
  await app.type("登录密码", "synthetic-only");
  expect(app.accessibility("role:checkbox[保存密码]")?.checked).toBe("true");
  expect(app.texts().join("")).not.toContain("保管口令");
  expect(app.texts().join("")).not.toContain("系统密钥库");
  await app.press("保存主机");
  const added = requests.find(r => r.op === "add_host");
  expect(added).toMatchObject({ username: "tester", fingerprint, save_credential: true });
  expect(added?.vault_passphrase).toBe(undefined);
  expect(added?.system_keychain).toBe(undefined);
  expect(requests.find(r => r.op === "open")?.host_id).toBe(host.id);
  expect(JSON.stringify(app.storage())).not.toContain("synthetic-only");
});

test("an unchecked password is only used for the current login", async () => {
  const { app, requests } = await fixture([], op => {
    if (op === "hosts") return { ok: true, data: [{ ...host, fingerprint }] };
    if (op === "unlock") return { ok: true, data: { ...host, fingerprint, unlocked: true } };
  });
  await app.press("id:host-example");
  await app.type("登录密码", "synthetic-only");
  await app.press("role:checkbox[保存密码]");
  expect(app.accessibility("role:checkbox[保存密码]")?.checked).toBe("false");
  await app.press("解锁");
  expect(requests.find(r => r.op === "unlock")).toMatchObject({ host_id: host.id, save_credential: false });
});

test("unlocks a remembered login without asking for a new secret", async () => {
  const saved = { ...host, fingerprint, saved_login: true };
  const { app, requests } = await fixture([], op => {
    if (op === "hosts") return { ok: true, data: [saved] };
    if (op === "unlock") return { ok: true, data: Object.assign(saved, { unlocked: true }) };
  });
  await app.press("id:host-example");
  expect(app.count("text:登录密码")).toBe(0);
  expect(app.count("text:凭据保管口令")).toBe(0);
  await app.press("解锁");
  await app.waitFor("id:tty-term1");
  const request = requests.find(r => r.op === "unlock");
  expect(request?.host_id).toBe(host.id);
  expect(request?.auth).toBe(undefined);
  expect(request?.vault_passphrase).toBe(undefined);
});

test("stops before asking for credentials when an imported host conflicts with known_hosts", async () => {
  const { app, requests } = await fixture([], op => {
    if (op === "hosts") return { ok: true, data: [host] };
    if (op === "probe") return { ok: true, data: { fingerprint } };
    if (op === "system_known_hosts") return { ok: true, data: { fingerprints: ["SHA256:" + "b".repeat(43)] } };
  });
  await app.press("id:host-example");
  await app.waitFor("text:警告 · 主机指纹已变化");
  expect(app.texts().join("")).toContain("known_hosts");
  expect(app.count("text:登录密码")).toBe(0);
  await app.press("知道了");
  expect(requests.some(r => ["edit_host", "unlock", "open"].includes(r.op))).toBe(false);
});

test("checks the saved server key even when quick connecting as another user", async () => {
  const { app, requests } = await fixture([], op => {
    if (op === "hosts") return { ok: true, data: [{ ...host, fingerprint }] };
    if (op === "probe") return { ok: true, data: { fingerprint: "SHA256:" + "b".repeat(43) } };
  });
  await app.type("id:quick-ssh", "other@EXAMPLE.test");
  await app.press("连接");
  await app.waitFor("text:警告 · 主机指纹已变化");
  expect(app.texts().join("")).toContain("Nyoru 保存的记录");
  expect(requests.some(r => ["add_host", "quick_open", "unlock", "open"].includes(r.op))).toBe(false);
});

test("warns on a changed pinned key without overwriting it or retrying login", async () => {
  const { app, requests } = await fixture([], op => {
    if (op === "hosts") return { ok: true, data: [{ ...host, fingerprint, unlocked: true }] };
    if (op === "open") return { ok: false, code: "FINGERPRINT_CHANGED", message: "主机指纹不一致，已停止登录。" };
  });
  await app.press("id:host-example");
  await app.waitFor("text:警告 · 主机指纹已变化");
  expect(app.count("text:重新连接")).toBe(0);
  await app.press("知道了");
  expect(requests.filter(r => r.op === "open").length).toBe(1);
  expect(requests.some(r => ["probe", "edit_host", "unlock"].includes(r.op))).toBe(false);
});

test("saves offline, then silently pins a matching known_hosts key and opens through the selected jump", async () => {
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
    if (op === "system_known_hosts") return { ok: true, data: { fingerprints: ["SHA256:" + "b".repeat(43), fingerprint] } };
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
  await app.waitFor("id:tty-term1");
  expect(requests.find(r => r.op === "probe")).toMatchObject(target);
  expect(requests.find(r => r.op === "system_known_hosts")).toMatchObject({ host: host.host, port: 22 });
  const pin = requests.find(r => r.op === "edit_host");
  expect(pin).toMatchObject({ host_id: host.id, fingerprint, probed_target: target });
  expect(pin?.auth).toBe(undefined);
  expect(requests.filter(r => r.op === "open").map(r => r.host_id)).toEqual([host.id]);
});

test("only retries a failed probe on request and never saves a conflicting key", async () => {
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
    if (op === "system_known_hosts") return { ok: true, data: { fingerprints: ["SHA256:" + "b".repeat(43)] } };
  });
  await app.press("id:add-host");
  await app.type("主机地址", host.host);
  await app.type("登录用户", host.username);
  await app.type("登录密码", "fixture-only");
  await app.press("立即连接");
  await app.press("保存主机");
  await app.waitFor("text:读取超时");
  expect(attempts).toBe(1);
  await app.press("重新连接");
  await app.waitFor("text:警告 · 主机指纹已变化");
  await app.keyboard.press("escape");
  await app.waitFor("id:host-example");
  expect(requests.filter(r => ["add_host", "probe", "edit_host", "unlock", "open"].includes(r.op))
    .map(r => r.op)).toEqual(["add_host", "probe", "probe"]);
});

test("unlocks and pins a protected host using only the vault passphrase", async () => {
  const saved = { ...host, protected: true, fingerprint: "" };
  const { app, requests } = await fixture([], op => {
    if (op === "hosts") return { ok: true, data: [saved] };
    if (op === "probe") return { ok: true, data: { fingerprint } };
    if (op === "unlock") return { ok: true, data: Object.assign(saved, { fingerprint, unlocked: true }) };
  });
  await app.press("id:manage-example");
  await app.press("id:host-connect");
  await app.waitFor("text:凭据保管口令");
  expect(app.texts().join("")).not.toContain("指纹");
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
