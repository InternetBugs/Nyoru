import { expect, test } from "nsh/test";
import { fixture } from "./fixture";

const key = { id: "key-1", name: "开发", fingerprint: "SHA256:" + "k".repeat(43),
  algorithm: "ssh-ed25519", public_key: "ssh-ed25519 fixture-only", host_count: 0 };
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
  expect(app.texts().join("")).not.toContain("口令");
  await app.press("生成密钥");
  await app.waitFor("text:复制公钥");
  await app.press("复制公钥");
  expect(app.clipboard()).toBe(key.public_key);
  expect(requests.find(r => r.op === "ssh_key_generate")).toMatchObject({ name: key.name });
  expect(requests.find(r => r.op === "ssh_key_generate")?.key_passphrase).toBe(undefined);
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
  expect(app.texts().join("")).not.toContain("口令");
  expect(app.texts().join("")).not.toContain("synthetic-only");
  await app.press("确认导入");
  expect(requests.find(r => r.op === "ssh_key_import")).toMatchObject({ name: "dev-key", pem });
  expect(JSON.stringify(app.storage())).not.toContain("synthetic-only");
});

test("asks for the original passphrase only when the imported key requires it", async () => {
  const pem = ["-----BEGIN OPENSSH PRIVATE KEY-----", "synthetic-only", "-----END OPENSSH PRIVATE KEY-----", ""].join("\n");
  const { app, requests } = await fixture([], (op, args) => {
    if (op === "ssh_key_import" && !args.passphrase) {
      return { ok: false, code: "SSH_KEY_PASSPHRASE_REQUIRED", message: "请输入私钥文件的原口令" };
    }
    if (op === "ssh_key_list") return { ok: true, data: [] };
    if (op === "ssh_key_import") return { ok: true, data: key };
  });
  await app.press("id:nav-keys");
  await app.press("导入私钥");
  await app.paste("私钥", { text: key.public_key });
  expect(app.count("text:确认导入")).toBe(0);
  await app.clear("私钥");
  await app.paste("私钥", { text: pem });
  await app.paste("公钥", { text: key.public_key });
  await app.paste("证书", { text: "fixture-certificate\n" });
  expect(app.texts().join("")).not.toContain("口令");
  expect(requests.some(r => r.op === "ssh_key_import")).toBe(false);
  await app.press("确认导入");
  await app.type("原私钥口令", "original");
  await app.press("确认导入");
  const request = requests.filter(r => r.op === "ssh_key_import")[1];
  expect(request).toMatchObject({ pem, public_key: key.public_key, certificate: "fixture-certificate",
    passphrase: "original" });
  expect(request?.key_passphrase).toBe(undefined);
  expect(JSON.stringify(app.storage())).not.toContain("original");
  expect(request?.name).toBe(undefined);
  expect(JSON.stringify(app.storage())).not.toContain("synthetic-only");
});

test("accepts a single dropped file from the host drawer and keeps a custom name", async () => {
  const paths: string[] = [];
  const { app, requests } = await fixture([], op => {
    if (op === "hosts") return { ok: true, data: [host] };
    if (op === "ssh_key_list") return { ok: true, data: [] };
    if (op === "ssh_key_import") return { ok: true, data: key };
  }, { width: 840, platform: "windows", readPrivateKey: async path => {
    paths.push(path);
    return "fixture PRIVATE KEY----- synthetic-only";
  } });
  await app.press("id:manage-dev");
  await app.press("更换凭据");
  await app.press("密钥库");
  await app.press("导入私钥到密钥库");
  const uri = "file:///C:/fixture/dev%20key";
  await app.dropFiles("id:key-file-drop", [uri, uri]);
  expect(paths.length).toBe(0);
  await app.type("密钥名称", "custom");
  await app.dropFiles("id:key-file-drop", [uri]);
  await app.waitFor("text:移除");
  expect(paths.length).toBe(1);
  expect(paths[0].endsWith("dev key")).toBe(true);
  expect(app.texts().join("")).not.toContain("synthetic-only");
  await app.press("移除");
  expect(app.count("text:确认导入")).toBe(0);
  await app.dropFiles("id:key-file-drop", [uri]);
  expect(app.texts().join("")).not.toContain("口令");
  await app.press("确认导入");
  await app.waitFor("id:key-key-1");
  expect(requests.find(r => r.op === "ssh_key_import")).toMatchObject({ name: "custom", pem: "fixture PRIVATE KEY----- synthetic-only" });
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
  expect(app.count("text:旧版密钥口令，仅需一次")).toBe(0);
  await app.press("保存并连接");
  await app.waitFor("id:tty-term1");
  expect(requests.find(r => r.op === "edit_host")).toMatchObject({
    host_id: host.id, group: "开发环境", auth: { kind: "saved_key", key_id: key.id },
  });
  expect(requests.filter(r => r.op === "open").length).toBe(1);
});

test("unlocks a bound host directly, without fetching the private key", async () => {
  const { app, requests } = await fixture([], op => {
    if (op === "hosts") return { ok: true, data: [{ ...host, unlocked: false, ssh_key_id: key.id, ssh_key_name: key.name }] };
    if (op === "unlock") return { ok: true, data: host };
  });
  await app.press("id:host-dev");
  expect(app.count("text:旧版密钥口令，仅需一次")).toBe(0);
  await app.press("解锁");
  await app.waitFor("id:tty-term1");
  expect(requests.find(r => r.op === "unlock")?.auth).toEqual({ kind: "saved_key", key_id: key.id });
  expect(requests.some(r => r.op === "ssh_key_list")).toBe(false);
});

test("requests the old password only for an existing legacy key", async () => {
  const { app, requests } = await fixture([], op => {
    if (op === "hosts") return { ok: true, data: [{ ...host, unlocked: false, ssh_key_id: key.id,
      ssh_key_name: key.name, ssh_key_legacy: true }] };
    if (op === "unlock") return { ok: true, data: host };
  });
  await app.press("id:host-dev");
  await app.type("旧版密钥口令，仅需一次", "fixture-only");
  await app.press("解锁");
  await app.waitFor("id:tty-term1");
  expect(requests.find(r => r.op === "unlock")?.auth).toEqual({ kind: "saved_key", key_id: key.id, passphrase: "fixture-only" });
  expect(JSON.stringify(app.storage())).not.toContain("fixture-only");
});

test("completes an imported profile without a user and pins the server before linking a key", async () => {
  const { app, requests } = await fixture([], op => {
    if (op === "hosts") return { ok: true, data: [{ ...host, fingerprint: "", username: "", unlocked: false }] };
    if (op === "probe") return { ok: true, data: { fingerprint: host.fingerprint } };
    if (op === "ssh_key_list") return { ok: true, data: [key] };
    if (op === "edit_host") return { ok: true, data: host };
  });
  await app.press("id:host-dev");
  await app.waitFor("text:密钥库");
  expect(app.texts().join("")).not.toContain("指纹");
  await app.type("登录用户", "dev");
  await app.press("密钥库");
  await app.press("id:key-key-1");
  expect(app.count("text:旧版密钥口令，仅需一次")).toBe(0);
  await app.press("解锁");
  await app.waitFor("id:tty-term1");
  expect(requests.find(r => r.op === "edit_host")).toMatchObject({
    host_id: host.id, username: "dev", fingerprint: host.fingerprint,
    auth: { kind: "saved_key", key_id: key.id },
  });
});
