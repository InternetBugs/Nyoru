import { expect, test } from "nsh/test";
import { fixture } from "./fixture";

const hosts = [
  { id: "node-one", name: "Private host", unlocked: true },
  { id: "node-two", name: "Locked host", unlocked: false },
];

test("monitor updates a second sample and skips locked hosts", async () => {
  let cpu = 7.5;
  const { app, requests } = await fixture([], op => {
    if (op === "hosts") return { ok: true, data: hosts };
    if (op === "resources") return { ok: true, data: { cpu_percent: cpu, mem_used_mb: 512, mem_total_mb: 1024 } };
  });
  await app.press("id:nav-monitor");
  expect(app.texts()).toContain("7.5%");
  expect(app.texts()).toContain("未解锁");
  cpu = 83;
  await app.press("立即刷新");
  expect(app.texts()).toContain("83.0%");
  expect(requests.filter(r => r.op === "resources").map(r => r.host_id)).toEqual(["node-one", "node-one"]);
  await app.keyboard.press("escape");
  expect(app.count("立即刷新")).toBe(0);
});

test("public status saves only a chosen alias and can be switched off", async () => {
  let config = { enabled: false, interval_seconds: 30, hosts: [] as { host_id: string; label: string }[] };
  const { app, requests } = await fixture([], (op, args) => {
    if (op === "hosts") return { ok: true, data: hosts };
    if (op === "agents") return { ok: true, data: [] };
    if (op === "public_status_get") return { ok: true, data: config };
    if (op === "public_status_set") {
      config = { enabled: !!args.enabled, interval_seconds: Number(args.interval_seconds), hosts: args.hosts as typeof config.hosts };
      return { ok: true, data: config };
    }
  });
  await app.press("协作与管理");
  await app.press("授权");
  await app.press("公网状态");
  await app.press("Private host");
  await app.type("公开别名 · Private host", "Edge");
  await app.press("保存并开启公开查询");
  expect(requests.find(r => r.op === "public_status_set")).toMatchObject({
    enabled: true, hosts: [{ host_id: "node-one", label: "Edge" }],
  });
  await app.press("关闭公开查询");
  expect(config.enabled).toBe(false);
  expect(config.hosts[0].label).toBe("Edge");
});
