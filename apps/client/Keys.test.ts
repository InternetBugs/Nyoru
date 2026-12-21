import { expect, test } from "nsh/test";
import { fixture } from "./fixture";

const key = { id: "key-1", name: "开发", fingerprint: "SHA256:" + "k".repeat(43),
  algorithm: "ssh-ed25519", public_key: "ssh-ed25519 fixture-only", host_count: 0 };
const phrase = "fixture passphrase";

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
