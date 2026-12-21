import { expect, test } from "nsh/test";
import { fixture, sample } from "./fixture";
import type { RpcArgs } from "./src/model";

const invite = { workspace: "fixture", sync: "sync-a", rpc: "rpc-a", device: "a".repeat(64), device_key: "key-a", proof: "proof-a" };
const paired = { initialized: true, invite, paired: true, host_id: "test-host", peer_device: "b".repeat(64) };

test("lets a read-only peer view a host session without starting a new SSH login", async () => {
  const frame = sample("remote-read", false);
  const operations: unknown[] = [];
  const { app } = await fixture([], (op, args) => {
    if (op === "peer_info") return { ok: true, data: paired };
    if (op !== "peer_rpc") return;
    const r = args.request as RpcArgs;
    operations.push(r.op);
    const data = r.op === "whoami" ? { id: "watcher", owner: false, local: false, role: "observe" } :
      r.op === "hosts" ? [{ id: frame.host_id, name: "peer host", unlocked: true }] : r.op === "sessions" ? [frame] : frame;
    return { ok: true, data: { ok: true, data } };
  });
  await app.press("协作与管理");
  await app.press("id:devices");
  await app.press("连接终端");
  await app.type("对端地址和端口", "127.0.0.1:49201");
  await app.press("开始连接终端");
  await app.waitFor("text:远端 · watcher");
  await app.press("id:host-test-host");
  await app.waitFor("id:view-remote-read");
  expect(app.count("id:separate-ssh")).toBe(0);
  await app.press("id:view-remote-read");
  await app.waitFor("id:tty-remote-read");
  await app.waitFor("text:旁观 · muse");
  expect(operations).toContain("observe");
  expect(operations).not.toContain("open");
  expect(operations).not.toContain("takeover");
});

test("preserves the signed identity, asks for verification and excludes credentials by default", async () => {
  const other = { ...invite, device: paired.peer_device, device_key: "key-b", proof: "proof-b", sync: "sync-b", rpc: "rpc-b" };
  const { app, requests } = await fixture([], op => {
    if (op === "peer_info") return { ok: true, data: { initialized: false, paired: false } };
    if (op === "peer_init") return { ok: true, data: { initialized: true, invite, paired: false } };
    if (op === "peer_pair") return { ok: true, data: paired };
  });
  await app.press("协作与管理");
  await app.press("id:devices");
  await app.type("对端邀请 JSON", JSON.stringify({ invite: other, host_id: "test-host" }));
  await app.press("生成本机邀请");
  expect(requests.find(r => r.op === "peer_init")?.workspace).toBe("fixture");
  expect(requests.some(r => r.op === "peer_pair")).toBe(false);
  await app.press("我已核对双方设备 ID");
  await app.press("确认配对");
  expect(requests.find(r => r.op === "peer_pair")).toMatchObject({ invite: other, host_id: "test-host", credential: false });
  expect(JSON.stringify(app.storage())).not.toContain("proof-b");
});

test("rejects an incomplete invitation before initialization", async () => {
  const { app, requests } = await fixture([], op => {
    if (op === "peer_info") return { ok: true, data: { initialized: false, paired: false } };
  });
  await app.press("协作与管理");
  await app.press("id:devices");
  await app.type("对端邀请 JSON", JSON.stringify({ ...invite, proof: undefined }));
  expect(app.texts()).toContain("邀请不完整，请复制包含设备身份的完整邀请。");
  expect(requests.some(r => r.op === "peer_pair" || r.op === "peer_init")).toBe(false);
});

test("uses the peer Agent only and restores the local layout without saving relay tickets", async () => {
  const remote = { ...sample("remote"), controller: "desk" };
  const nested: RpcArgs[] = [];
  const { app, requests, writes } = await fixture([sample("local")], (op, args) => {
    if (op === "peer_info") return { ok: true, data: paired };
    if (op !== "peer_rpc") return;
    const r = args.request as RpcArgs;
    nested.push(r);
    const data = r.op === "whoami" ? { id: "desk", owner: false, local: false, role: "operate" } : r.op === "hosts" ?
      [{ id: "test-host", name: "remote host", unlocked: true }] : r.op === "sessions" ? [remote] : remote;
    return { ok: true, data: { ok: true, data } };
  });
  await app.press("id:session-local");
  await app.press("协作与管理");
  await app.press("id:devices");
  await app.press("连接终端");
  await app.press("中继");
  await app.type("中继地址和端口", "127.0.0.1:49200");
  await app.type("中继路由", "test-only");
  await app.type("中继票据", "fixture-ticket");
  await app.press("开始连接终端");
  await app.waitFor("text:远端 · desk");
  await app.press("id:session-remote");
  for (const label of ["PowerShell", "片段", "添加", "授权", "文件", "资源", "协作", "接管终端"]) expect(app.count("text:" + label)).toBe(0);
  await app.type("id:tty-remote", "remote-input");
  expect(nested.filter(r => r.op === "input" && r.session_id === "remote").map(r => r.data).join("")).toBe("remote-input");
  expect(nested.every(r => !r.viewer && !r.token && !r.auth && !r.agent_token)).toBe(true);
  expect(writes().length).toBe(0);
  expect(requests.find(r => r.op === "peer_rpc")).toMatchObject({ relay_token: "fixture-ticket" });
  await app.press("返回本机");
  await app.waitFor("id:tty-local");
  await app.type("id:tty-local", "local-input");
  expect(writes().map(r => r.data).join("")).toBe("local-input");
  expect(JSON.stringify(app.storage())).not.toContain("fixture-ticket");
  expect(JSON.stringify(app.storage())).not.toContain("remote");
});

test("requires a new explicit choice to send a credential, defaulting to a sealed transfer", async () => {
  const { app, requests } = await fixture([], (op, r) => {
    if (op === "peer_info") return { ok: true, data: { ...paired, credential: true } };
    if (op === "peer_send") return { ok: true, data: { version: r.version, credential: r.credential, sealed: !!r.vault_passphrase } };
  });
  await app.press("协作与管理");
  await app.press("id:devices");
  await app.press("发送资料");
  await app.type("对端地址和端口", "127.0.0.1:44444");
  await app.press("此次仅发送资料");
  await app.type("接收方解锁用" + "保管口令", "fixture-value");
  await app.press("开始发送资料");
  expect(requests.find(r => r.op === "peer_send")).toMatchObject({ host_id: paired.host_id, credential: true, version: 1, vault_passphrase: "fixture-value" });
  await app.press("开始发送资料");
  const second = requests.filter(r => r.op === "peer_send")[1];
  expect(second.credential).toBe(false);
  expect(second.vault_passphrase).toBe(undefined);
  expect(JSON.stringify(app.storage())).not.toContain("fixture-value");
});
