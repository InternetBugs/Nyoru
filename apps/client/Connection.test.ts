import { expect, test } from "nsh/test";
import { fixture, sample } from "./fixture";

const host = { id: "build", name: "构建机", host: "build.test", port: 2222, unlocked: true, username: "dev" };

test("shows SSH stages for the failed attempt and only retries on demand", async () => {
  let attempts = 0;
  const { app, requests } = await fixture([], op => {
    if (op === "hosts") return { ok: true, data: [host] };
    if (op === "open" && !attempts++) return { ok: false, code: "SSH_AUTH", message: "登录失败" };
    if (op === "connection_log") return { ok: true, data: [
      { step: "handshake", ms: 0 }, { step: "authenticate", ms: 15 },
    ] };
  });
  await app.press("id:host-build");
  await app.waitFor("text:登录失败");
  expect(app.texts()).toContain("SSH build.test:2222");
  await app.press("显示日志");
  await app.waitUntil(() => app.texts().join("").includes("正在验证登录身份"));
  const first = requests.find(r => r.op === "open")!;
  const log = requests.find(r => r.op === "connection_log")!;
  expect(log.connection_id).toBe(first.connection_id);
  expect(log.request_id).toBe(undefined);
  expect(attempts).toBe(1);
  await app.press("重新连接");
  await app.waitFor("id:tty-term1");
  expect(attempts).toBe(2);
  expect(requests.filter(r => r.op === "open")[1].connection_id).not.toBe(first.connection_id);
});

test("keeps the receipt for an unconfirmed connection and suppresses retry", async () => {
  const { app, requests } = await fixture([], op => {
    if (op === "hosts") return { ok: true, data: [host] };
    if (op === "open") return { ok: false, code: "RESULT_UNKNOWN", message: "lost reply" };
    if (op === "operation") return { ok: true, data: { op: "open", status: "RECORDED" } };
  });
  await app.press("id:host-build");
  await app.waitFor("text:查询回执");
  expect(app.count("text:重新连接")).toBe(0);
  await app.press("查询回执");
  expect(requests.find(r => r.op === "operation")?.id).toBe(requests.find(r => r.op === "open")?.request_id);
  expect(requests.filter(r => r.op === "open").length).toBe(1);
});

test("continues a keyboard-interactive challenge without starting a second login", async () => {
  const sessions: ReturnType<typeof sample>[] = [];
  const { app, requests } = await fixture(sessions, op => {
    if (op === "hosts") return { ok: true, data: [host] };
    if (op === "open") return { ok: true, data: { auth_pending: true, challenge_id: "code",
      name: "验证", instructions: "", prompts: [{ prompt: "验证码", echo: false }] } };
    if (op === "auth_respond") {
      sessions.push(sample("verified"));
      return { ok: true, data: sessions[0] };
    }
  });
  await app.press("id:host-build");
  await app.type("验证码", "123456");
  await app.press("提交验证");
  await app.waitFor("id:tty-verified");
  expect(requests.filter(r => r.op === "open").length).toBe(1);
  expect(requests.find(r => r.op === "auth_respond")).toMatchObject({ challenge_id: "code", responses: ["123456"] });
  expect(JSON.stringify(app.storage())).not.toContain("123456");
});
