import { expect, test } from "nsh/test";
import { fixture } from "./fixture";

const expires = 4_102_444_800;
const token = "a".repeat(64);
const hosts = [{ id: "h1", name: "example" }, { id: "h2", name: "other" }];

async function localSetup(fail = false) {
  const actions: string[] = [];
  let id = "";
  let granted: string[] = [];
  let revoked = false;
  const { app, requests } = await fixture([], (op, r) => {
    if (op === "hosts") return { ok: true, data: hosts };
    if (op === "agents") return { ok: true, data: id ? [{ id, label: "test", mode: "observe", expires, revoked, host_ids: granted }] : [] };
    if (op === "grant") {
      id = String(r.id);
      granted = r.host_ids as string[];
      return { ok: true, data: { id, token, expires } };
    }
    if (op === "revoke") revoked = true;
  }, {
    agentSetup: async (action, instance, secret) => {
      actions.push(action);
      expect(secret).toBe(action === "install" ? token : "");
      if (action === "preview") return JSON.stringify({ path: instance.startsWith("nyoru-mcp-") ? null : "test-config", snippet: "nyoru mcp --instance " + instance });
      expect(instance).toBe(id);
      if (fail && action === "install") throw new Error("配置冲突");
      return JSON.stringify({ id, role: "observe", tools: ["whoami", "tasks"], hosts: granted.length, tasks: 0 });
    },
  });
  await app.press("协作与管理");
  await app.press("授权");
  await app.press("Agent 接入向导");
  return { app, actions, requests };
}

test("previews Codex before granting and tests and removes only the managed instance", async () => {
  const { app, actions, requests } = await localSetup();
  expect(app.texts()).toContain("所有主机（2 台）");
  expect(app.texts()).not.toContain("example · h1");
  await app.press("预览配置");
  expect(actions).toEqual(["preview"]);
  expect(requests.some(r => r.op === "grant")).toBe(false);
  await app.press("确认并接入");
  await app.waitFor("本地 MCP 只读自检通过");
  const grant = requests.find(r => r.op === "grant")!;
  expect(grant).toMatchObject({ label: "Codex", mode: "observe", ttl_seconds: 3600, host_ids: ["h1", "h2"] });
  expect(String(grant.id).startsWith("nyoru-codex-")).toBe(true);
  expect(app.texts().join("")).not.toContain(token);
  await app.press("完成");
  await app.press("测试连接");
  await app.press("撤销");
  expect(actions).toEqual(["preview", "install", "test"]);
  await app.press("确认撤销授权");
  expect(requests.find(r => r.op === "revoke")!.id).toBe(grant.id);
  expect(actions).toEqual(["preview", "install", "test", "remove"]);
  expect(JSON.stringify(app.storage())).not.toContain(token);
});

test("rolls back the new Claude Code grant on failed installation", async () => {
  const { app, actions, requests } = await localSetup(true);
  await app.press("Claude Code");
  await app.press("逐项审批");
  await app.press("7 天");
  await app.press("预览配置");
  await app.press("确认并接入");
  const grant = requests.find(r => r.op === "grant")!;
  expect(grant).toMatchObject({ label: "Claude Code", mode: "approve", ttl_seconds: 604800 });
  expect(requests.filter(r => r.op === "revoke").map(r => r.id)).toEqual([grant.id]);
  expect(actions).toEqual(["preview", "install"]);
  expect(app.texts().join("")).toContain("本次授权已撤销");
});

test("keeps local and cloud scopes separate and provides generic stdio configuration", async () => {
  const { app, requests } = await localSetup();
  await app.press("通用 MCP");
  await app.press("自定义");
  await app.press("example · h1");
  await app.press("云端 Agent · HTTP API");
  expect(app.texts()).not.toContain("Codex");
  await app.press("自定义");
  await app.press("other · h2");
  await app.press("自主操作");
  await app.press("本地 Agent · MCP");
  await app.press("预览配置");
  await app.press("确认并接入");
  await app.press("复制 MCP 配置");
  expect(app.clipboard()).toContain("--instance nyoru-mcp-");
  expect(app.clipboard()).not.toContain(token);
  expect(requests.find(r => r.op === "grant")).toMatchObject({ host_ids: ["h1"], mode: "observe" });
});

test("cloud defaults to all current hosts and ignores hidden custom IDs", async () => {
  const { app, requests } = await localSetup();
  await app.press("云端 Agent · HTTP API");
  await app.type("服务器 HTTPS 地址", "https://ssh.example.org");
  await app.press("生成 HTTP API 接入说明");
  await app.press("复制签发命令");
  expect(app.clipboard()).toContain("--host=h1 --host=h2 --mode observe --hours 1");
  await app.press("上一步");
  await app.press("自定义");
  await app.type("服务器主机 ID（可选）", "remote-1");
  await app.press("所有主机（2 台）");
  await app.press("生成 HTTP API 接入说明");
  await app.press("复制签发命令");
  expect(app.clipboard()).not.toContain("remote-1");
  expect(requests.some(r => r.op === "grant")).toBe(false);
});

test("generates cloud HTTP API instructions for Muse and checks only the chosen server", async () => {
  const origin = "https://ssh.example.org";
  let instance = "wrong";
  const { app, requests } = await fixture([], op => {
    if (op === "agents") return { ok: true, data: [] };
  }, { network: {
    [origin + "/openapi.json"]: { body: { paths: { "/v1/whoami": {}, "/v1/hosts": {}, "/v1/tasks": {} } } },
    [origin + "/v1/whoami"]: () => ({ body: { ok: true, data: { instance_id: instance, owner: false, role: "observe" } } }),
    [origin + "/v1/hosts"]: { body: { ok: true, data: [{ id: "remote-1" }] } },
    [origin + "/v1/tasks"]: { body: { ok: true, data: [] } },
  } });
  await app.press("协作与管理");
  await app.press("授权");
  await app.press("Agent 接入向导");
  await app.press("云端 Agent · HTTP API");
  await app.type("服务器 HTTPS 地址", "http://127.0.0.1:39462");
  expect(app.texts().join("")).toContain("请填写外部 HTTPS 域名");
  await app.clear("服务器 HTTPS 地址");
  await app.type("服务器 HTTPS 地址", origin);
  await app.type("服务器主机 ID（可选）", "remote-1");
  await app.press("生成 HTTP API 接入说明");
  expect(app.texts()).not.toContain("复制远程 MCP 地址");
  await app.press("复制签发命令");
  const command = app.clipboard()!;
  expect(command).toContain("--host=remote-1 --mode observe --hours 1");
  await app.press("复制连接器说明");
  expect(app.clipboard()).toContain(origin + "/openapi.json");
  expect(app.requests().length).toBe(0);
  await app.type("服务器签发的令牌", token);
  await app.press("测试 HTTPS 连接");
  await app.waitFor("实例或权限不匹配，请核对本次签发的令牌和有效期。");
  instance = command.split(" ")[3];
  await app.type("服务器签发的令牌", token);
  await app.press("测试 HTTPS 连接");
  await app.waitFor("HTTPS 只读自检通过");
  expect(app.requests().map(r => r.url.slice(origin.length))).toEqual([
    "/openapi.json", "/v1/whoami", "/openapi.json", "/v1/whoami", "/v1/hosts", "/v1/tasks",
  ]);
  expect(requests.some(r => r.op === "grant" || r.op === "web_start")).toBe(false);
  expect(JSON.stringify(app.storage())).not.toContain(token);
  expect(app.clipboard()).not.toContain(token);
});
