import { expect, open, test } from "nsh/test";
import { fixture } from "./fixture";
import { encodeHosts } from "./src/host-formats";

const first = { id: "one", name: '开发机, "A"', host: "dev.test", username: "ops", port: 2222,
  tags: "private tags", fingerprint: "private pin", keychain: true, unlocked: false };
const second = { id: "two", name: "staging", host: "2001:db8::1", username: "root", port: 22 };

test("picks a client export, previews once, and only commits selected profiles", async () => {
  const entry = { hostname: first.host, user: first.username, label: first.name, port: first.port, exists: false };
  const { app, requests } = await fixture([], op => {
    if (op === "import_scan") return { ok: true, data: { entries: [entry, entry] } };
  });
  const text = encodeHosts("csv", [first]);
  app.onPick(() => [{ name: "profile.CSV", data: new TextEncoder().encode(text) }]);
  await app.press("id:import-hosts");
  await app.press("选择文件");
  await app.waitFor("text:导入选中主机 · 1");
  expect(requests.find(r => r.op === "import_scan")).toMatchObject({ source: "csv", content: text });
  expect(requests.some(r => r.op === "import_commit" || r.op === "system_ssh_scan")).toBe(false);
  await app.press("取消全选");
  await app.press("全选");
  await app.press("导入选中主机 · 1");
  expect(requests.find(r => r.op === "import_commit")?.entries).toEqual([
    { hostname: first.host, user: first.username, label: first.name, port: first.port },
  ]);
});

test("previews and copies only the selected connection fields in each format", async () => {
  const { app } = await fixture([], op => {
    if (op === "hosts") return { ok: true, data: [first, second] };
  });
  await app.press("id:export-hosts");
  expect(app.value("id:export-preview")).toContain("HostName 2001:db8::1");
  await app.press("id:export-host-two");
  await app.press("CSV");
  expect(app.value("id:export-preview")?.replace(/\r\n/g, "\n")).toBe('host,port,user,label\ndev.test,2222,ops,"开发机, ""A"""\n');
  await app.press("JSON");
  await app.press("复制配置");
  expect(JSON.parse(app.clipboard()!)).toEqual([{ hostname: "dev.test", port: 2222, user: "ops", label: first.name }]);
  await app.press("全选");
  await app.press("取消全选");
  expect(app.count("id:export-preview")).toBe(0);
  expect(app.count("text:另存为文件")).toBe(0);
});

test("keeps aliases unique and prevents extra directives and spreadsheet formulas", () => {
  const host = { ...first, name: "Dev *\nPort 9999" };
  const text = encodeHosts("openssh", [host, { ...second, name: host.name }]);
  expect(text).toContain("Host Dev-Port-9999\n");
  expect(text).toContain("Host Dev-Port-9999-2\n");
  expect(text).not.toContain("\nPort 9999");
  expect(encodeHosts("csv", [{ ...first, name: "=1+2" }])).toContain(",'=1+2");
  const long = { ...first, name: "机".repeat(32), username: "DOMAIN\\ops" };
  const config = encodeHosts("openssh", [long, long]);
  expect(config).toContain("Host " + "机".repeat(31) + "-2\n");
  expect(config).toContain("User DOMAIN\\ops");
});

test("demonstrates import and export with an in-memory profile and no local access", async () => {
  const trap = async () => { throw new Error("unexpected native access"); };
  const app = await open("./Demo.tsx", { width: 1220, height: 780, modules: { "nyoru-native": { "Nyoru.start": trap, "Nyoru.rpc": trap } } });
  await app.waitFor("id:import-hosts");
  await app.press("id:import-hosts");
  expect(app.count("text:选择文件")).toBe(0);
  expect(app.count("text:一键读取本机 ~/.ssh/config")).toBe(0);
  await app.press("预览导入");
  await app.press("导入选中主机 · 1");
  await app.waitFor("text:Sandbox");
  await app.press("id:export-hosts");
  expect(app.value("id:export-preview")).toContain("HostName sandbox.example.test");
  expect(app.count("text:另存为文件")).toBe(0);
});
