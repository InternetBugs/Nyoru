import { expect, test } from "nsh/test";
import { fixture } from "./fixture";

const devices = [{ id: "a", name: "Desk", local: true, admin: true, system: "windows" }, { id: "b", name: "VPS", system: "linux" }];

test("recovery uses members of the current circle and asks for confirmation", async () => {
  const { app, requests } = await fixture([], op => {
    if (op === "circle_info") return { ok: true, data: { devices, mode: "online", id: "a", joined: true, removed: {},
      admin: true, recovery: [], required: 0, approvals: {} } };
  });
  await app.press("id:devices");
  await app.press("联合恢复");
  await app.press("Desk（本机）");
  await app.press("VPS");
  await app.press("保存联合恢复配置");
  expect(requests.some(r => r.op === "circle_recovery")).toBe(false);
  await app.press("确认保存名单");
  expect(requests.find(r => r.op === "circle_recovery")).toMatchObject({ required: 2, devices: ["a", "b"] });
});
