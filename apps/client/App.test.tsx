import { expect, test } from "nsh/test";
import { fixture, sample } from "./fixture";

test("opens a saved SSH host and writes through the native terminal", async () => {
  const { app, requests, writes } = await fixture([], op => {
    if (op === "hosts") return { ok: true, data: [{ id: "test-host", name: "Dev", unlocked: true }] };
  });
  expect(app.count("id:quick-ssh")).toBe(1);
  expect(app.count("text:SSH 工作区")).toBe(0);
  await app.press("id:host-test-host");
  await app.waitFor("text:输入已启用");
  expect(app.texts().some(t => /^序列 [2-9]\d*$/.test(t))).toBe(true);
  expect(app.count("id:handoff")).toBe(0);
  expect(requests.find(r => r.op === "open")?.host_id).toBe("test-host");
  await app.type("id:tty-term1", "你好");
  await app.keyboard.press("enter");
  expect(writes().map(r => r.data).join("")).toBe("你好\r");
  await app.press("命令栏");
  await app.type("输入命令，按 Enter 发送", "echo nsh");
  await app.press("发送");
  expect(writes().map(r => r.data).join("")).toContain("echo nsh\r");
  expect(new Set(requests.map(r => r.viewer)).size).toBe(1);
  expect(typeof requests[0].viewer).toBe("string");
  expect(new Set(writes().map(r => r.request_id)).size).toBe(writes().length);
});

test("reads native scrollback, copies the screen and previews pastes", async () => {
  const f = sample();
  f.ansi = "before\r\n".repeat(55) + f.ansi;
  const { app, writes } = await fixture([f]);
  await app.press("id:session-demo");
  await app.waitFor("text:输入已启用");
  await app.press("复制画面");
  expect(app.clipboard()).toBe(f.screen);
  await app.press("查找");
  await app.type("查找终端历史", "before");
  expect(app.texts()).toContain("1 / 55");
  await app.press("关闭查找");
  await app.paste("id:tty-demo", { text: "\n" });
  await app.press("取消");
  await app.paste("id:tty-demo", { text: "first\r\nsecond\n" });
  expect(writes().length).toBe(0);
  await app.press("确认发送");
  expect(writes().map(r => r.data)).toEqual(["first\rsecond\r"]);
});

test("claims, observes, accepts and hands off the same session", async () => {
  const f = { ...sample("demo", false), controller: null, recipient: "owner" };
  const { app, requests } = await fixture([f]);
  await app.press("id:session-demo");
  await app.press("领取任务");
  await app.press("确认接手");
  expect(requests.find(r => r.op === "accept")?.seq).toBe(2);
  await app.press("设置");
  await app.press("完整协作模式");
  await app.press("保存桌面设置");
  await app.press("id:handoff");
  await app.type("接收者 Agent ID，例如 codex", "codex");
  await app.type("交接说明，可选", "接下来请核对版本");
  await app.press("发起交接");
  await app.waitFor("text:等待接手");
  expect(requests.find(r => r.op === "handoff")).toMatchObject({ session_id: "demo", to: "codex", note: "接下来请核对版本" });
  expect(app.count("text:领取任务")).toBe(0);
});

test("detaches tabs without closing, restores only live references and routes split input", async () => {
  const sessions = [sample("one"), sample("two"), { ...sample("ended"), status: "ended" }];
  const { app, requests, writes } = await fixture(sessions);
  expect(app.count("id:session-ended")).toBe(0);
  await app.press("id:session-one");
  expect(app.count("id:session-one")).toBe(0);
  expect(app.count("id:session-two")).toBe(1);
  await app.press("id:session-two");
  expect(app.count("text:后台会话")).toBe(0);
  await app.press("更多操作");
  await app.press("分屏");
  await app.press("id:tab-one");
  await app.type("id:tty-one", "a");
  await app.paste("id:tty-one", { text: "never\nsend" });
  await app.press("id:tab-two");
  expect(app.count("text:确认发送")).toBe(0);
  await app.type("id:tty-two", "b");
  expect(writes().map(r => [r.session_id, r.data])).toEqual([["one", "a"], ["two", "b"]]);
  const saved = app.storage();
  expect(JSON.stringify(saved)).not.toContain("never");
  await app.press("id:detach-two");
  expect(app.count("id:session-one")).toBe(0);
  expect(app.count("id:session-two")).toBe(1);
  await app.press("id:session-two");
  await app.waitFor("id:tty-two");
  expect(app.count("text:后台会话")).toBe(0);
  expect(requests.some(r => r.op === "open")).toBe(false);
  expect(requests.some(r => r.op === "close")).toBe(false);
  const restored = await fixture([sample("one", false)], undefined, { storage: saved });
  expect(restored.app.count("id:tab-one")).toBe(1);
  expect(restored.app.count("id:session-one")).toBe(0);
  expect(restored.app.count("id:tab-two")).toBe(0);
  expect(restored.app.count("text:后台会话")).toBe(0);
  expect(restored.writes().length).toBe(0);
  await restored.app.press("接管终端");
  await restored.app.press("更多操作");
  await restored.app.press("断开 SSH");
  expect(restored.requests.some(r => r.op === "close")).toBe(false);
  await restored.app.press("确认结束");
  expect(restored.requests.filter(r => r.op === "close").length).toBe(1);
});

test("keeps the input frozen through polling after a lost IPC response", async () => {
  const { app, writes, requests } = await fixture([sample()], op => {
    if (op === "input") throw new Error("no reply");
    if (op === "operation") return { ok: true, data: { status: "RECORDED" } };
  });
  await app.press("id:session-demo");
  await app.type("id:tty-demo", "once");
  await app.wait(500);
  await app.press("查询结果");
  expect(app.texts()).toContain("后台已记录");
  expect(requests.find(r => r.op === "operation")?.id).toBe(writes()[0].request_id);
  expect(app.count("text:命令栏")).toBe(0);
  expect(writes().length).toBe(1);
});

test("keeps focus in local dialogs and returns bare Escape to the shell", async () => {
  const { app, writes } = await fixture([sample()]);
  await app.press("id:session-demo");
  await app.press("设置");
  await app.press("完整协作模式");
  await app.press("保存桌面设置");
  await app.press("id:handoff");
  await app.type("接收者 Agent ID，例如 codex", "peer");
  await app.keyboard.press("tab");
  await app.keyboard.press("escape");
  expect(app.count("text:发起交接")).toBe(0);
  await app.press("查找");
  await app.keyboard.press("escape");
  expect(app.count("text:关闭查找")).toBe(0);
  expect(writes().length).toBe(0);
  await app.press("id:tty-demo");
  await app.keyboard.press("escape");
  expect(writes().map(r => r.data)).toEqual(["\x1b"]);
});

test("alternates navigation and inspector on a narrow display and restores both at full width", async () => {
  const { app, requests } = await fixture([sample("left"), sample("right")], undefined, { width: 840 });
  await app.setViewport(840, 540);
  await app.press("id:session-left");
  await app.press("更多操作");
  await app.press("分屏");
  await app.press("详情");
  expect(app.count("text:会话信息")).toBe(1);
  expect(app.count("id:navigation")).toBe(0);
  await app.setViewport(1220, 780);
  expect(app.count("id:navigation")).toBe(1);
  expect(app.count("text:会话信息")).toBe(1);
  await app.setViewport(840, 540);
  await app.press("打开导航");
  expect(app.count("text:会话信息")).toBe(0);
  expect(app.count("id:navigation")).toBe(1);
  expect(requests.some(r => r.op === "close" || r.op === "input")).toBe(false);
});
