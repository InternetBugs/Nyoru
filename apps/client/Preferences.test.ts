import { expect, test } from "nsh/test";
import { fixture, sample } from "./fixture";

test("persists local desktop settings with appearance and layout sync off by default", async () => {
  const { app, requests } = await fixture([sample()], undefined, { width: 840 });
  await app.press("设置");
  await app.press("晨间浅色");
  await app.press("Consolas");
  await app.press("增大字号");
  await app.press("收起到系统托盘");
  await app.press("保存桌面设置");
  const saved = app.storage();
  expect(JSON.parse(saved["desktop.v1.test-home"])).toEqual({
    font: "Consolas", size: 15, tray: true, theme: "light", sidebarWidth: 240,
    collabMode: false, splitRatio: 0.5, autoReconnect: false, syncAppearance: false, syncLayout: false,
  });
  const restored = await fixture([], undefined, { storage: saved });
  await restored.app.press("设置");
  expect(restored.app.texts()).toContain("15 pt");
  await restored.app.press("退出界面");
  await restored.app.press("保存桌面设置");
  expect(JSON.parse(restored.app.storage()["desktop.v1.test-home"]).tray).toBe(false);
  expect(requests.some(r => r.op === "shutdown" || r.op === "input")).toBe(false);
});
