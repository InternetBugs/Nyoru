import { expect, test } from "nsh/test";
import { fixture } from "./fixture";

const cfg = { enabled: false, interval_hours: 24, keep: 30, dir: "C:/fixture" };
async function setup() {
  const result = await fixture([], op => {
    if (op === "agents") return { ok: true, data: [] };
    if (op === "hosts") return { ok: true, data: [{ id: "a", name: "included", unlocked: true }, { id: "b", name: "other", unlocked: true }] };
    if (op === "backup_config_get") return { ok: true, data: cfg };
    if (op === "backup_config_set") return { ok: true, data: { ...cfg, enabled: true } };
    if (op === "backup_export") return { ok: true, data: { count: 1, path: "C:/fixture/out" } };
    if (op === "backup_restore") return { ok: true, data: { restored: ["ok"], rejected: [{ id: "b", error: "PEER_CONFLICT" }] } };
  });
  await result.app.press("协作与管理");
  await result.app.press("授权");
  await result.app.press("加密备份与恢复");
  return result;
}

test("schedules only on confirmation and exports explicitly selected credentials", async () => {
  const { app, requests } = await setup();
  await app.press("定时备份已关闭");
  await app.press("保存设置");
  expect(requests.some(r => r.op === "backup_config_set")).toBe(false);
  await app.press("确认保存设置");
  expect(requests.find(r => r.op === "backup_config_set")).toMatchObject({ ...cfg, enabled: true });
  await app.press("手动导出");
  await app.press("included");
  for (const label of ["备份口令，至少 8 个字符", "再次输入备份口令"]) await app.type(label, "dummy-phrase");
  await app.press("加密导出");
  expect(requests.some(r => r.op === "backup_export")).toBe(false);
  await app.press("确认加密导出");
  expect(requests.find(r => r.op === "backup_export")).toMatchObject({ ids: ["a"], keep: 30, dir: cfg.dir });
  expect(JSON.stringify(app.storage())).not.toContain("dummy-phrase");
});

test("restores on request, reports skipped hosts and keeps sensitive fields out of storage", async () => {
  const { app, requests } = await setup();
  await app.press("从文件恢复");
  await app.type("备份文件绝对路径", "C:/fixture/exported");
  await app.type("备份口令，至少 8 个字符", "dummy-phrase");
  await app.press("恢复主机");
  await app.press("确认恢复主机");
  expect(requests.find(r => r.op === "backup_restore")?.path).toBe("C:/fixture/exported");
  expect(app.texts().join(" ")).toContain("跳过 1 台");
  expect(JSON.stringify(app.storage())).not.toContain("dummy-phrase");
});
