import { expect, test } from "nsh/test";
import { fixture, sample } from "./fixture";

const expires = 4_102_444_800;

test("keeps the collaboration menu anchored and dismissible on an active tool", async () => {
  const { app } = await fixture([], op => {
    if (op === "agents") return { ok: true, data: [] };
  }, {
    platform: "windows", width: 840,
    storage: { "desktop.v1.test-home": JSON.stringify({ sidebarWidth: 184 }) },
  });
  const trigger = "协作与管理";
  const devices = app.layout("id:devices");
  await app.press(trigger);
  expect(app.accessibility(trigger)?.expanded).toBe(true);
  expect(app.layout("id:devices")).toEqual(devices);
  await app.press(trigger);
  expect(app.count("id:inbox")).toBe(0);
  await app.press(trigger);
  await app.press("id:nav-all");
  expect(app.count("id:inbox")).toBe(0);

  await app.press(trigger);
  await app.press("授权");
  expect(app.accessibility(trigger)?.expanded).toBe(false);
  expect(app.count("id:inbox")).toBe(0);
  await app.press(trigger);
  await app.keyboard.press("escape");
  expect(app.count("id:inbox")).toBe(0);
  expect(app.texts()).toContain("授权 Agent");
});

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
