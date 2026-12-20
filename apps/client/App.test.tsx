import { expect, open, test } from "nsh/test";

test("renders the native workspace shell", async () => {
  const app = await open("./App.tsx", {
    modules: {
      "nyoru-native": {
        "Nyoru.start": async () => "test-home",
        "Nyoru.rpc": async (raw: string) => {
          const request = JSON.parse(raw) as { op: string };
          if (request.op === "whoami") {
            return JSON.stringify({ ok: true, data: { id: "owner", owner: true, local: true, role: "owner", version: "test" } });
          }
          if (request.op === "prepare") return JSON.stringify({ ok: true, data: { hosts: [], sessions: [] } });
          return JSON.stringify({ ok: true, data: {} });
        },
      },
    },
  });
  expect(app.texts()).toContain("Nyoru");
  expect(app.texts()).toContain("Native Shell 工作区");
  expect(app.texts()).toContain("选择一个终端");
  expect(app.texts()).toContain("打开 PowerShell");
});

test("opens and observes a local terminal through the native client", async () => {
  const app = await open("./App.tsx", {
    width: 1200,
    height: 800,
    modules: {
      "nyoru-native": {
        "Nyoru.start": async () => "test-home",
        "Nyoru.rpc": async (raw: string) => {
          const request = JSON.parse(raw) as { op: string };
          if (request.op === "whoami") {
            return JSON.stringify({ ok: true, data: { id: "owner", owner: true, local: true, role: "owner", version: "test" } });
          }
          if (request.op === "prepare") return JSON.stringify({ ok: true, data: { hosts: [], sessions: [] } });
          if (request.op === "local_open") {
            return JSON.stringify({ ok: true, data: { session_id: "session-1", host_id: "local", name: "测试终端", epoch: 1, seq: 1, status: "live", controller: "owner", can_write: true, cols: 80, rows: 24 } });
          }
          if (request.op === "observe") {
            return JSON.stringify({ ok: true, data: { session_id: "session-1", host_id: "local", name: "测试终端", epoch: 1, seq: 2, status: "live", controller: "owner", can_write: true, cols: 80, rows: 24, screen: "PS C:\\> ", ansi: "", events: [], reset: true, gap: false, alt: false } });
          }
          if (request.op === "resize" || request.op === "heartbeat") {
            return JSON.stringify({ ok: true, data: { session_id: "session-1", host_id: "local", name: "测试终端", epoch: 1, seq: 2, status: "live", controller: "owner", can_write: true, cols: 80, rows: 24 } });
          }
          return JSON.stringify({ ok: true, data: {} });
        },
      },
    },
  });
  await app.press("打开 PowerShell");
  await app.waitFor("text:测试终端");
  expect(app.texts()).toContain("实时观察");
  expect(app.texts()).toContain("画面序列");
  expect(app.texts()).toContain("2");
  expect(app.texts()).toContain("序列 2");
});
