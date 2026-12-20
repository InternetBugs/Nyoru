import { expect, open, test } from "nsh/test";
import { AnsiTerminal } from "./src/ansi-terminal";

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
  expect(app.texts()).toContain("PowerShell");
});

test("replays ANSI terminal state for colors, cursor and wide text", () => {
  const terminal = new AnsiTerminal(12, 4);
  terminal.apply("\x1b[31mred\x1b[0m\x1b[2;3H中\x1b[?25l", true, 12, 4);
  expect(terminal.text()).toContain("red");
  expect(terminal.text()).toContain("中");
  expect(terminal.cell(0, 0).fg).toContain("#ff91a2");
  expect(String(terminal.cursorVisible)).toContain("false");
  expect(String(terminal.cursorX)).toContain("4");
});

test("opens and observes a local terminal through the native client", async () => {
  let handedOff = false;
  let handoffTarget = "";
  let handoffNote = "";
  let inputData = "";
  const app = await open("./App.tsx", {
    width: 1200,
    height: 800,
    modules: {
      "nyoru-native": {
        "Nyoru.start": async () => "test-home",
        "Nyoru.rpc": async (raw: string) => {
          const request = JSON.parse(raw) as { op: string; to?: string; note?: string; data?: string };
          if (request.op === "whoami") {
            return JSON.stringify({ ok: true, data: { id: "owner", owner: true, local: true, role: "owner", version: "test" } });
          }
          if (request.op === "prepare") return JSON.stringify({ ok: true, data: { hosts: [], sessions: [] } });
          if (request.op === "local_open") {
            return JSON.stringify({ ok: true, data: { session_id: "session-1", host_id: "local", name: "测试终端", epoch: 1, seq: 1, status: "live", controller: "owner", can_write: true, cols: 80, rows: 24 } });
          }
          if (request.op === "observe") {
            return JSON.stringify({ ok: true, data: { session_id: "session-1", host_id: "local", name: "测试终端", epoch: 1, seq: 2, status: "live", controller: "owner", recipient: handedOff ? "codex" : null, can_write: !handedOff, cols: 80, rows: 24, screen: "PS C:\\> ", ansi: "", events: [], reset: true, gap: false, alt: false } });
          }
          if (request.op === "handoff") {
            handoffTarget = request.to ?? "";
            handoffNote = request.note ?? "";
            handedOff = true;
            return JSON.stringify({ ok: true, data: { session_id: "session-1", host_id: "local", name: "测试终端", epoch: 1, seq: 2, status: "live", controller: "owner", recipient: "codex", can_write: false, cols: 80, rows: 24 } });
          }
          if (request.op === "input") {
            inputData = request.data ?? "";
            return JSON.stringify({ ok: true, data: { session_id: "session-1", host_id: "local", name: "测试终端", epoch: 1, seq: 2, status: "live", controller: "owner", can_write: true, cols: 80, rows: 24 } });
          }
          if (request.op === "resize" || request.op === "heartbeat") {
            return JSON.stringify({ ok: true, data: { session_id: "session-1", host_id: "local", name: "测试终端", epoch: 1, seq: 2, status: "live", controller: "owner", can_write: true, cols: 80, rows: 24 } });
          }
          return JSON.stringify({ ok: true, data: {} });
        },
      },
    },
  });
  await app.press("PowerShell");
  await app.waitFor("text:测试终端");
  expect(app.texts()).toContain("实时观察");
  expect(app.texts()).toContain("画面序列");
  expect(app.texts()).toContain("2");
  expect(app.texts()).toContain("序列 2");
  await app.type("输入命令，按 Enter 发送", "echo nsh");
  await app.press("发送");
  expect(inputData).toContain("echo nsh\n");
  await app.press("id:handoff");
  await app.waitFor("text:交接当前终端");
  await app.type("接收者 Agent ID，例如 codex", "codex");
  await app.type("交接说明，可选", "交给 Codex 继续处理");
  await app.press("发起交接");
  await app.waitFor("text:等待接手");
  expect(handoffTarget).toContain("codex");
  expect(handoffNote).toContain("交给 Codex 继续处理");
});
