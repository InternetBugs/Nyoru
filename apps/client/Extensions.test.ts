import { expect, test } from "nsh/test";
import { fixture } from "./fixture";

test("grants only selected extension operations and hides a one-time token after completion", async () => {
  const { app, requests } = await fixture([], op => {
    if (op === "agents") return { ok: true, data: [] };
    if (op === "extension_list") return { ok: true, data: { items: [] } };
    if (op === "extension_add") return { ok: true, data: { id: "ext-fake", token: "fixture-value" } };
  });
  await app.press("协作与管理");
  await app.press("授权");
  await app.press("扩展管理");
  await app.press("新建扩展");
  await app.type("扩展名称", "status checker");
  await app.press("status");
  await app.press("创建扩展");
  expect(requests.some(r => r.op === "extension_add")).toBe(false);
  await app.press("确认签发长期令牌");
  expect(requests.find(r => r.op === "extension_add")?.allowed_ops).toEqual(["status"]);
  expect(app.texts()).toContain("fixture-value");
  await app.press("完成");
  expect(app.texts()).not.toContain("fixture-value");
  expect(JSON.stringify(app.storage())).not.toContain("fixture-value");
});
