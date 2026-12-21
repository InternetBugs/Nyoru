import { expect, test } from "nsh/test";
import { fixture } from "./fixture";
import type { RpcArgs } from "./src/model";

const device = "a".repeat(64), peer = "b".repeat(64), other = "c".repeat(64);
const empty = { workspace: null, device, required: 0, devices: [], ready: false, requests: [], intakes: [], managed: [] };
const base = { ...empty, workspace: "team", required: 2, devices: [{ id: device }, { id: peer }], ready: true };
async function setup(state: object = empty, handle?: (op: string, r: RpcArgs) => unknown) {
  const ready = await fixture([], (op, r) => {
    if (op === "agents") return { ok: true, data: [] };
    if (op === "peer_info") return { ok: true, data: { peer_device: peer } };
    if (op === "recovery_list") return { ok: true, data: state };
    return handle?.(op, r);
  });
  await ready.app.press("协作与管理");
  await ready.app.press("授权");
  await ready.app.press("联合恢复");
  return ready;
}
test("retains the current device, collects a second fingerprint and requires a review", async () => {
  const { app, requests } = await setup();
  await app.press("配置设备");
  await app.press("填入已配对设备 ID");
  await app.press("加入名单");
  await app.press("保存联合恢复配置");
  expect(requests.some(r => r.op === "recovery_set")).toBe(false);
  await app.press("已核对名单，确认保存");
  expect(requests.find(r => r.op === "recovery_set")).toMatchObject({ required: 2, devices: [{ id: device }, { id: peer }] });
});

test("binds ask and poll to the same candidate and checks the paired confirmer", async () => {
  const item = { id: "intake", workspace: "team", device: other, confirmed: [device], granted: false };
  const confirm = { device: peer, key: "fixture-key", signature: "fixture-signature" };
  const { app, requests } = await setup({ ...base, intakes: [item] }, (op, r) => {
    if (op === "peer_rpc") {
      const poll = (r.request as RpcArgs).op === "recovery_poll";
      const data = { workspace: "team", intake: item.id, ...(poll ? { confirmed: true, device: other, confirm } : { pending: true }) };
      return { ok: true, data: { ok: true, data } };
    }
    if (op === "recovery_accept") { item.confirmed.push(peer); return { ok: true, data: {} }; }
    if (op === "recovery_grant") return { ok: true, data: { grant: { device: other, granted_by: device, workspace: "team" } } };
  });
  await app.press("确认与签发");
  await app.type("对端终端直连地址和端口", "127.0.0.1:5000");
  await app.press("请对端确认");
  expect(requests.some(r => r.op === "recovery_grant")).toBe(false);
  await app.press("收取确认");
  const nested = requests.filter(r => r.op === "peer_rpc").map(r => r.request);
  expect(nested).toEqual([{ op: "recovery_ask", workspace: "team", intake: item.id, device: other },
    { op: "recovery_poll", workspace: "team", intake: item.id }]);
  expect(requests.find(r => r.op === "recovery_accept")).toMatchObject({ intake: item.id, confirm });
  await app.press("签发接入凭证");
  await app.press("确认签发接入凭证");
  await app.press("复制接入凭证");
  expect(JSON.parse(app.clipboard()!)).toMatchObject({ device: other, workspace: "team" });
  expect(JSON.stringify(app.storage())).not.toContain(other);
});

test("will not offer a grant for another device", async () => {
  const { app, requests } = await setup();
  await app.press("新设备接入");
  await app.type("接入凭证 JSON", JSON.stringify({ workspace: "team", granted_by: peer, device: other }));
  expect(app.count("text:接入工作区")).toBe(0);
  expect(requests.some(r => r.op === "recovery_claim")).toBe(false);
});
