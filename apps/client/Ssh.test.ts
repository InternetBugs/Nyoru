import { expect, test } from "nsh/test";
import { fixture, sample } from "./fixture";
import { parseTarget } from "./src/ssh-target";

const saved = { id: "test-host", name: "Build", username: "tester", host: "build.example.test", unlocked: true };
const profiles = (op: string) => op === "hosts" ? { ok: true, data: [saved] } : undefined;

test("offers live Agent sessions before opening another SSH connection", async () => {
  const ended = { ...sample("ended", false), status: "ended" };
  const unrelated = { ...sample("other", false), host_id: "separate" };
  const { app, requests } = await fixture([sample("one", false), sample("two", false), ended, unrelated], profiles);
  await app.press("id:host-test-host");
  await app.waitFor("id:view-one");
  expect(app.count("id:view-ended") + app.count("id:view-other")).toBe(0);
  await app.press("id:view-two");
  await app.waitFor("id:tty-two");
  await app.waitFor("text:接管终端");
  expect(requests.some(r => ["open", "takeover", "input", "claim", "accept"].includes(r.op))).toBe(false);
  expect(requests.some(r => r.op === "observe" && r.session_id === "two")).toBe(true);
});

test("requires an explicit separate login even from a matching quick SSH address", async () => {
  const { app, requests } = await fixture([sample("agent", false)], profiles);
  await app.type("id:quick-ssh", saved.username + "@" + saved.host);
  await app.press("连接");
  await app.waitFor("id:separate-ssh");
  expect(requests.some(r => ["open", "probe", "observe"].includes(r.op))).toBe(false);
  await app.press("id:separate-ssh");
  await app.waitFor("id:tty-term2");
  expect(requests.filter(r => r.op === "open").map(r => r.host_id)).toEqual([saved.id]);
});

test("can cancel or observe an existing session on a locked profile without unlocking it", async () => {
  const { app, requests } = await fixture([sample("agent", false)], op => op === "hosts"
    ? { ok: true, data: [{ ...saved, unlocked: false }] } : undefined);
  await app.press("id:host-test-host");
  await app.keyboard.press("escape");
  expect(app.count("id:view-agent")).toBe(0);
  expect(requests.some(r => r.op === "observe")).toBe(false);
  await app.press("id:host-test-host");
  await app.press("id:view-agent");
  await app.waitFor("id:tty-agent");
  expect(requests.some(r => ["open", "probe", "unlock", "input"].includes(r.op))).toBe(false);
});

test("resumes the latest personal session even when an Agent is on the same host", async () => {
  const { app, requests } = await fixture([{ ...sample("old"), created: 10 }, { ...sample("new"), created: 20 },
    { ...sample("agent", false), created: 30 }], profiles);
  await app.press("id:host-test-host");
  await app.waitFor("id:tty-new");
  expect(requests.some(r => r.op === "open" || r.op === "takeover")).toBe(false);
});

test("accepts only SSH endpoints and never treats a pasted command or password as a target", () => {
  expect(parseTarget("example.test")).toEqual({ host: "example.test", username: "", port: 22 });
  expect(parseTarget("ssh://user@[::1]:2222")).toEqual({ host: "::1", username: "user", port: 2222 });
  for (const v of ["ssh example.test", "user:secret@example.test", "example.test:0", "example.test:65536", "node;ls", "user@host/path", "user@a@b"]) {
    expect(parseTarget(v)).toBe(undefined);
  }
});

test("uses the SSH home to probe before asking for authentication", async () => {
  const { app, requests } = await fixture([], op => {
    if (op === "probe") return { ok: true, data: { fingerprint: "SHA256:" + "a".repeat(43) } };
  });
  for (const name of ["PowerShell", "WSL", "默认 Shell"]) expect(app.count("text:" + name)).toBe(0);
  await app.type("id:quick-ssh", "dev@example.test:2022");
  await app.keyboard.press("enter");
  await app.waitFor("text:登录密码");
  expect(requests.find(r => r.op === "probe")).toMatchObject({ host: "example.test", port: 2022 });
  expect(requests.some(r => r.op === "open" || r.op === "add_host")).toBe(false);
  expect(app.texts().join("")).not.toContain("指纹");
  await app.type("登录密码", "fixture-only");
  await app.press("保存主机");
  expect(requests.find(r => r.op === "add_host")).toMatchObject({ username: "dev", host: "example.test", port: 2022 });
  expect(requests.some(r => r.op === "local_open")).toBe(false);
});

test("reconnects through a unique saved profile, ignoring old local tabs", async () => {
  const legacy = { ...sample("legacy"), kind: "local", host_id: "local" };
  const { app, requests } = await fixture([legacy], op => {
    if (op === "hosts") return { ok: true, data: [{ id: "dev", name: "Dev", host: "example.test", username: "me", port: 22, unlocked: true }] };
  }, { storage: { "layout.v1.test-home": JSON.stringify({ tabs: ["legacy"], panes: ["legacy"], active: "legacy" }) } });
  expect(app.count("id:session-legacy")).toBe(0);
  await app.type("id:quick-ssh", "me@example.test");
  await app.press("连接");
  await app.waitFor("id:tty-term2");
  expect(requests.find(r => r.op === "open")?.host_id).toBe("dev");
  expect(requests.some(r => r.session_id === "legacy" || r.op === "probe")).toBe(false);
  await app.keyboard.press("ctrl+shift+t");
  expect(app.count("role:button[新建 SSH 连接]")).toBe(1);
});
