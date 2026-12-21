import { expect, test } from "nsh/test";
import { fixture, sample } from "./fixture";

test("prepares a parameterized snippet without executing it", async () => {
  const { app, writes } = await fixture([sample()], op => {
    if (op === "snippet_list") return { ok: true, data: { snippets: [{ id: "1", name: "目录", body: "cd {{dir}}" }] } };
  });
  await app.press("id:session-demo");
  await app.press("片段");
  await app.press("插入");
  await app.type("dir", "/tmp");
  await app.press("填入命令栏");
  expect(writes().length).toBe(0);
  await app.press("发送");
  expect(writes()[0].data).toBe("cd /tmp\r");
});

test("shows provenance and submits group notes against the selected host", async () => {
  const { app, requests } = await fixture([sample()], op => {
    if (op === "hosts") return { ok: true, data: [{ id: "test-host", name: "Example", group: "demo-group", unlocked: true }] };
    if (op === "memory") return { ok: true, data: [{ layer: "host", author: "codex", version: 1, id: "note", text: "维护窗口" }] };
    if (op === "resources") return { ok: true, data: { cpu_percent: 36.5 } };
  });
  await app.press("id:session-demo");
  await app.press("设置");
  await app.press("完整协作模式");
  await app.press("保存桌面设置");
  await app.press("记忆");
  expect(app.texts()).toContain("作者 codex · 版本 1");
  await app.press("确认并共享");
  expect(requests.find(r => r.op === "approve_memory")?.id).toBe("note");
  await app.press("分组");
  await app.type("维护说明，请勿填写凭据", "验证健康检查");
  await app.press("添加记忆");
  expect(requests.find(r => r.op === "remember")).toMatchObject({ host_id: "test-host", layer: "group", group: "demo-group", session_id: "demo" });
  await app.press("关闭");
  await app.press("资源");
  expect(app.texts().join(" ")).toContain("36.5%");
});
