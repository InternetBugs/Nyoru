import { expect, test } from "nsh/test";
import { fixture } from "./fixture";

const host = { id: "host-a", name: "local test", unlocked: true };
test("scopes forwards to the selected host, uses auto remote ports and confirms removal", async () => {
  const { app, requests } = await fixture([], op => {
    if (op === "hosts") return { ok: true, data: [host] };
    if (op === "forward_list") return { ok: true, data: { forwards: [{ id: "f", target_host: "localhost", target_port: 8080, listen_port: 32001, live: true }] } };
    if (op === "reverse_list") return { ok: true, data: { items: [] } };
  });
  await app.press("id:manage-host-a");
  await app.press("端口转发");
  await app.type("目标端口", "3100");
  await app.press("添加本地转发");
  expect(requests.find(r => r.op === "forward_add")).toMatchObject({ host_id: host.id, target_port: 3100, target_host: "127.0.0.1" });
  await app.press("反向 (-R)");
  await app.type("本机端口", "2222");
  await app.press("添加反向转发");
  const rev = requests.find(r => r.op === "reverse_add");
  expect(rev).toMatchObject({ host_id: host.id, local_port: 2222 });
  expect(rev?.remote_port).toBe(undefined);
  await app.press("移除转发");
  expect(requests.some(r => r.op === "forward_remove")).toBe(false);
  await app.press("确认移除转发");
  expect(requests.find(r => r.op === "forward_remove")?.id).toBe("f");
});

test("uses the same UTC date as the Worker and shows only due items in the inbox", async () => {
  const { app, requests } = await fixture([], op => {
    if (op === "hosts") return { ok: true, data: [host] };
    if (op === "approval_list") return { ok: true, data: { items: [] } };
    if (op === "reminder_list") return { ok: true, data: { reminders: [
      { id: "first", host_id: host.id, due: 100, title: "near" }, { id: "later", host_id: host.id, due: 4102444800, title: "later" }] } };
  });
  await app.press("id:inbox");
  expect(app.texts().join(" ")).toContain("near");
  expect(app.texts().join(" ")).not.toContain("later");
  await app.press("到期提醒");
  await app.press("local test");
  await app.type("提醒标题", "renew");
  await app.type("到期日期 YYYY-MM-DD", "2032-02-29");
  await app.press("添加提醒");
  expect(requests.find(r => r.op === "reminder_save")).toMatchObject({ host_id: host.id, due: Date.UTC(2032, 1, 29) / 1000, title: "renew" });
  expect(JSON.stringify(app.storage())).not.toContain("renew");
});
