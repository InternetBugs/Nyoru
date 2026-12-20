import { expect, test } from "nsh/test";
import { fixture, sample } from "./fixture";
import { parseTarget } from "./src/ssh-target";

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
  await app.waitFor("text:我已核对指纹");
  expect(requests.find(r => r.op === "probe")).toMatchObject({ host: "example.test", port: 2022 });
  expect(requests.some(r => r.op === "open" || r.op === "add_host")).toBe(false);
  await app.press("我已核对指纹");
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
  expect(app.count("text:新建 SSH 连接")).toBe(1);
});
