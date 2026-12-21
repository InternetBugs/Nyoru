import { expect, test } from "nsh/test";
import { fixture } from "./fixture";

const key = { id: "key-1", name: "开发", fingerprint: "SHA256:" + "k".repeat(43),
  algorithm: "ssh-ed25519", public_key: "ssh-ed25519 fixture-only", host_count: 0 };
const phrase = "fixture passphrase";
const host = { id: "dev", name: "开发机", host: "dev.test", port: 22, username: "dev",
  unlocked: true, fingerprint: "SHA256:" + "f".repeat(43) };

test("generates a named key, copies its public half and confirms removal", async () => {
  let keys: typeof key[] = [];
  const { app, requests } = await fixture([], (op, args) => {
    if (op === "ssh_key_list") return { ok: true, data: keys };
    if (op === "ssh_key_generate") {
      keys = [key];
      return { ok: true, data: key };
    }
    if (op === "ssh_key_rename") keys = [{ ...key, name: String(args.name) }];
    if (op === "ssh_key_delete") keys = [];
  });
  await app.press("id:nav-keys");
  await app.press("新建密钥");
  await app.type("密钥名称", key.name);
  await app.type("密钥保管口令，至少 8 个字符", phrase);
  await app.type("再次输入密钥保管口令", phrase);
  await app.press("生成密钥");
  await app.waitFor("text:复制公钥");
  await app.press("复制公钥");
  expect(app.clipboard()).toBe(key.public_key);
  expect(requests.find(r => r.op === "ssh_key_generate")).toMatchObject({ name: key.name, key_passphrase: phrase });
  expect(JSON.stringify(app.storage())).not.toContain(phrase);
  await app.press("重命名");
  await app.clear("新密钥名称");
  await app.type("新密钥名称", "ops");
  await app.press("保存名称");
  await app.type("搜索密钥", "unknown");
  expect(app.count("id:key-key-1")).toBe(0);
  await app.clear("搜索密钥");
  await app.type("搜索密钥", "ops");
  await app.press("删除密钥");
  expect(requests.some(r => r.op === "ssh_key_delete")).toBe(false);
  await app.press("确认删除密钥");
  expect(requests.find(r => r.op === "ssh_key_delete")?.key_id).toBe(key.id);
});

test("imports a selected file without rendering or caching the private text", async () => {
  const pem = "fixture PRIVATE KEY----- synthetic-only";
  const { app, requests } = await fixture([], op => {
    if (op === "ssh_key_list") return { ok: true, data: [] };
    if (op === "ssh_key_import") return { ok: true, data: key };
  });
  app.onPick(() => [{ name: "dev-key", data: new TextEncoder().encode(pem) }]);
  await app.press("id:nav-keys");
  await app.press("导入私钥");
  await app.press("选择私钥文件");
  await app.type("密钥保管口令，至少 8 个字符", phrase);
  await app.type("再次输入密钥保管口令", phrase);
  expect(app.texts().join("")).not.toContain("synthetic-only");
  await app.press("确认导入");
  expect(requests.find(r => r.op === "ssh_key_import")).toMatchObject({ name: "dev-key", pem });
  expect(JSON.stringify(app.storage())).not.toContain("synthetic-only");
});

test("switches credentials in the host drawer and opens the saved profile", async () => {
  const { app, requests } = await fixture([], op => {
    if (op === "hosts") return { ok: true, data: [host] };
    if (op === "ssh_key_list") return { ok: true, data: [key] };
    if (op === "edit_host") return { ok: true, data: { ...host, ssh_key_id: key.id } };
  });
  await app.press("id:manage-dev");
  await app.type("分组", "开发环境");
  await app.press("更换凭据");
  await app.press("密钥库");
  await app.press("id:key-key-1");
  await app.type("密钥保管口令", phrase);
  await app.press("保存并连接");
  await app.waitFor("id:tty-term1");
  expect(requests.find(r => r.op === "edit_host")).toMatchObject({
    host_id: host.id, group: "开发环境", auth: { kind: "saved_key", key_id: key.id, passphrase: phrase },
  });
  expect(requests.filter(r => r.op === "open").length).toBe(1);
});

test("unlocks a bound host directly, without fetching the private key", async () => {
  const { app, requests } = await fixture([], op => {
    if (op === "hosts") return { ok: true, data: [{ ...host, unlocked: false, ssh_key_id: key.id, ssh_key_name: key.name }] };
    if (op === "unlock") return { ok: true, data: host };
  });
  await app.press("id:host-dev");
  await app.type("密钥保管口令", phrase);
  await app.press("解锁");
  await app.waitFor("id:tty-term1");
  expect(requests.find(r => r.op === "unlock")?.auth).toEqual({ kind: "saved_key", key_id: key.id, passphrase: phrase });
  expect(requests.some(r => r.op === "ssh_key_list")).toBe(false);
});

test("completes an imported profile without a user and pins the server before linking a key", async () => {
  const { app, requests } = await fixture([], op => {
    if (op === "hosts") return { ok: true, data: [{ ...host, fingerprint: "", username: "", unlocked: false }] };
    if (op === "probe") return { ok: true, data: { fingerprint: host.fingerprint } };
    if (op === "ssh_key_list") return { ok: true, data: [key] };
    if (op === "edit_host") return { ok: true, data: host };
  });
  await app.press("id:host-dev");
  await app.waitFor("text:我已核对指纹");
  expect(app.count("text:密钥库")).toBe(0);
  await app.press("我已核对指纹");
  await app.type("登录用户", "dev");
  await app.press("密钥库");
  await app.press("id:key-key-1");
  await app.type("密钥保管口令", phrase);
  await app.press("解锁");
  await app.waitFor("id:tty-term1");
  expect(requests.find(r => r.op === "edit_host")).toMatchObject({
    host_id: host.id, username: "dev", fingerprint: host.fingerprint,
    auth: { kind: "saved_key", key_id: key.id, passphrase: phrase },
  });
});
