import { expect, open, test } from "nsh/test";

test("runs the demo with no native IPC or real process startup", async () => {
  let calls = 0;
  const trap = async () => { calls++; throw new Error("unexpected IPC"); };
  const app = await open("./Demo.tsx", { width: 1220, height: 780, modules: { "nyoru-native": { "Nyoru.start": trap, "Nyoru.rpc": trap } } });
  await app.waitFor("text:演示 · 虚构数据");
  await app.press("id:session-demo-session-0");
  await app.press("接管终端");
  await app.press("id:host-demo-1");
  await app.waitFor("id:tty-demo-session-1");
  expect(calls).toBe(0);
});
