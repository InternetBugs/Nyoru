import { expect, test } from "nsh/test";
import { fixture, sample } from "./fixture";
import type { RpcArgs } from "./src/model";

const local = { id: "a", name: "Desk", system: "windows", local: true, online: true, addresses: [] };
const remote = { id: "b", name: "VPS", system: "linux", local: false, online: true, addresses: ["127.0.0.1:44221"] };
const base = { id: "a", mode: "online", devices: [local], removed: {}, manual: [], automatic: true, candidates: ["127.0.0.1:44221"] };
const link = "nyoru://pair/mockticket";

test("a system invitation opens the device card and waits before making any connection", async () => {
  const { app, requests } = await fixture([], op => {
    if (op === "circle_info") return { ok: true, data: base };
    if (op === "circle_prepare") return { ok: true, data: { device: remote } };
  }, { invitation: link });
  await app.waitFor("text:连接并核对安全码");
  expect(requests.some(r => r.op === "circle_join" || r.op === "circle_confirm")).toBe(false);
  expect(JSON.stringify(app.storage())).not.toContain(link);
});

test("previews a pasted device before connecting and binds confirmation to its attempt", async () => {
  let pending: object | null = null;
  const { app, requests } = await fixture([], op => {
    if (op === "circle_info") return { ok: true, data: { ...base, pending } };
    if (op === "circle_prepare") return { ok: true, data: { device: remote } };
    if (op === "circle_join") {
      pending = { device: remote, attempt: "test", first: true, approving: true, code: "012345" };
      return { ok: true, data: { ...base, pending } };
    }
  }, { clipboard: link });
  await app.press("id:devices");
  await app.press("添加设备");
  await app.press("从剪贴板读取");
  await app.waitFor("text:VPS");
  expect(requests.some(r => r.op === "circle_join")).toBe(false);
  await app.press("连接并核对安全码");
  await app.waitFor("text:012   345");
  expect(requests.some(r => r.op === "circle_confirm")).toBe(false);
  await app.press("安全码一致，确认加入");
  expect(requests.find(r => r.op === "circle_confirm")).toMatchObject({ code: "012345", attempt: "test", admin: false });
  expect(JSON.stringify(app.storage())).not.toContain(link);
});

test("creates an invitation from the selected addresses and allows cancellation", async () => {
  let invite: object | null = null;
  const { app, requests } = await fixture([], op => {
    if (op === "circle_info" || op === "circle_addresses") return { ok: true, data: { ...base, invite } };
    if (op === "circle_invite") invite = { link, device: remote, expires: Math.floor(Date.now()/1000) + 600 };
    if (op === "circle_cancel") invite = null;
  });
  await app.press("id:devices");
  await app.press("生成邀请");
  await app.press("创建一次性邀请");
  await app.waitFor("text:复制邀请链接");
  expect(requests.find(r => r.op === "circle_invite")?.addresses).toEqual(remote.addresses);
  await app.press("取消邀请");
  await app.waitFor("text:生成邀请");
  expect(requests.some(r => r.op === "circle_public_ip")).toBe(false);
});

test("uses a bound remote shell and restores the local tabs on return", async () => {
  const frame = sample("remote");
  const { app, requests } = await fixture([sample("local")], (op, args) => {
    if (op === "circle_info") return { ok: true, data: { ...base, joined: true, devices: [local, remote] } };
    if (op !== "circle_rpc") return;
    const r = args.request as RpcArgs;
    const data = r.op === "whoami" ? { id: "circle@a.viewer", device: "b", owner: true, local: false, role: "owner" }
      : r.op === "hosts" ? [{ id: frame.host_id, name: "peer host", unlocked: true }] : r.op === "sessions" ? [frame] : frame;
    return { ok: true, data: { ok: true, data } };
  });
  await app.press("id:session-local");
  await app.press("id:devices");
  await app.press("查看终端");
  await app.waitFor("text:远端 · VPS");
  await app.press("id:session-remote");
  await app.waitFor("id:tty-remote");
  await app.press("返回本机");
  await app.waitFor("id:tty-local");
  expect(requests.filter(r => r.op === "circle_rpc").every(r => r.id === "b")).toBe(true);
  expect(JSON.stringify(app.storage())).not.toContain("remote");
});
