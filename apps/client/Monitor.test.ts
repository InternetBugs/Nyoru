import { expect, test } from "nsh/test";
import { fixture } from "./fixture";

const hosts = [
  { id: "node-one", name: "Private host", unlocked: true, fingerprint: "aa" },
  { id: "node-two", name: "Locked host", unlocked: false, fingerprint: "bb" },
];

test("monitor reads background readings, refreshes on demand and toggles probing", async () => {
  let cpu = 7.5;
  let paused = false;
  const { app, requests } = await fixture([], (op, args) => {
    if (op === "hosts") return { ok: true, data: hosts };
    if (op === "monitor_list") return { ok: true, data: {
      "node-one": paused ? { status: "disabled" } : {
        status: "online", sampled_at: 100,
        sample: { cpu_percent: cpu, mem_used_mb: 512, mem_total_mb: 1024 }, history: [cpu],
      },
      "node-two": { status: "locked" },
    } };
    if (op === "monitor_refresh") return { ok: true, data: { scheduled: true } };
    if (op === "monitor_set") {
      paused = !args.enabled;
      return { ok: true, data: { enabled: !!args.enabled } };
    }
  });
  await app.press("id:nav-monitor");
  await app.waitFor("text:7.5%");
  expect(app.texts()).toContain("未解锁");
  cpu = 83;
  await app.press("立即刷新");
  await app.waitFor("text:83.0%");
  expect(requests.filter(r => r.op === "resources")).toEqual([]);
  expect(requests.filter(r => r.op === "monitor_refresh")).toHaveLength(1);
  expect(requests.filter(r => r.op === "monitor_list").length).toBeGreaterThanOrEqual(2);

  await app.press("关闭探测 >> nth=0");
  await app.waitFor("text:已关闭探测");
  expect(requests.find(r => r.op === "monitor_set")).toMatchObject({ host_id: "node-one", enabled: false });
  cpu = 7.5;
  await app.press("开启探测");
  await app.waitFor("text:7.5%");
  expect(requests.filter(r => r.op === "monitor_set").map(r => r.enabled)).toEqual([false, true]);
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
