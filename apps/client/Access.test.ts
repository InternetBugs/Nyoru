import { expect, test } from "nsh/test";
import { fixture, sample } from "./fixture";

const expires = 4_102_444_800;
test("keeps the original approval reference through a second confirmation", async () => {
  const item = { request_id: "muse/request-1", agent: "muse", op: "exec", expires, request: { command: "echo check" } };
  const { app, requests } = await fixture([], op => {
    if (op === "approval_list") return { ok: true, data: { items: [item] } };
  });
  await app.press("id:inbox");
  await app.press("批准");
  expect(requests.some(r => r.op === "approval_decide")).toBe(false);
  await app.press("确认执行这项操作");
  expect(requests.find(r => r.op === "approval_decide")).toMatchObject({ request_id: item.request_id, decision: "approve" });
  expect(JSON.stringify(app.storage())).not.toContain("echo check");
});

test("defaults to time-limited observation on explicitly selected hosts", async () => {
  const { app, requests } = await fixture([], op => {
    if (op === "agents") return { ok: true, data: [] };
    if (op === "hosts") return { ok: true, data: [{ id: "h1", name: "example" }, { id: "h2", name: "other" }] };
    if (op === "grant") return { ok: true, data: { id: "muse", token: "dummy-value-only", expires } };
  });
  await app.press("协作与管理");
  await app.press("授权");
  await app.press("授权 Agent");
  await app.type("实例 ID", "muse");
  await app.press("example · h1");
  await app.press("签发令牌");
  expect(requests.find(r => r.op === "grant")).toMatchObject({ id: "muse", mode: "observe", ttl_seconds: 3600, host_ids: ["h1"] });
  await app.press("完成");
  expect(app.texts()).not.toContain("dummy-value-only");
  expect(JSON.stringify(app.storage())).not.toContain("dummy-value-only");
});

test("shares the remote terminal without granting input or accepting a handoff", async () => {
  const { app, requests } = await fixture([sample()], op => {
    if (op === "agents") return { ok: true, data: [{ id: "muse", label: "Muse", mode: "observe", expires, host_ids: ["test-host"] }] };
  });
  await app.press("id:session-demo");
  await app.press("更多操作");
  await app.press("协作");
  await app.press("邀请旁观");
  expect(requests.find(r => r.op === "share")).toMatchObject({ to: "muse", epoch: 1, session_id: "demo" });
  expect(requests.some(r => ["accept", "handoff", "input"].includes(r.op))).toBe(false);
});
