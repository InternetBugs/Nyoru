import { View, computed, signal } from "nsh";
import { localCall, RpcError } from "./client";
import type { Reply } from "./model";
import { busy, dismiss, run } from "./session-state";
import { Action, Copy, Field, Note, Panel, Title } from "./ui";
import { theme } from "./theme";

type Device = { id: string; label?: string | null };
type Intake = { id: string; workspace: string; device: string; confirmed: string[]; granted: boolean };
type Request = { workspace: string; intake: string; device: string; asker: string; confirmed: boolean };
type Recovery = { device: string; workspace?: string; devices: Device[]; required: number; ready: boolean;
  requests: Request[]; intakes: Intake[]; managed: { workspace: string; granted_by: string }[] };
type Response = { workspace: string; intake: string; device?: string; pending?: boolean; confirmed?: boolean;
  confirm?: { device: string; key: string; signature: string } };
const fingerprint = /^[0-9a-f]{64}$/;
const validId = /^[a-zA-Z0-9_.-]{1,96}$/;

function Setup(p: { state: Recovery; peer?: string; done: () => Promise<void> }) {
  const state = p.state;
  const room = signal(state.workspace ?? "");
  const picked = signal<Device[]>(state.devices.length ? state.devices : [{ id: state.device }]);
  const required = signal(state.required || 2);
  const id = signal("");
  const label = signal("");
  const reviewed = signal(false);
  function add(device: string) {
    if (!fingerprint.test(device) || picked().some(d => d.id === device) || picked().length >= 8) return;
    picked.set([...picked(), { id: device, label: label().trim() || undefined }]);
    id.set(""); label.set(""); reviewed.set(false);
  }
  return <View class="gap-3">
    <Note text="在 2 到 8 台可信设备上使用相同的工作区 ID、设备名单和确认数量。首次配置可以留空工作区 ID，由后台生成。请独立核对完整设备指纹。" />
    <Field label="受保护工作区 ID" value={room()} readonly={!!state.workspace} set={v => { room.set(v); reviewed.set(false); }} max={96} />
    <Each of={picked()} key={d => d.id}>{d => <View class="gap-1">
      <Title text={d().id === state.device ? "本机" : d().label || "确认设备"} />
      <View selectable><Note text={d().id} /></View>
      <If when={d().id !== state.device}><Action small label="从名单移除" onPress={() => {
        picked.set(picked().filter(x => x.id !== d().id)); required.set(Math.max(2, Math.min(required(), picked().length))); reviewed.set(false);
      }} /></If>
    </View>}</Each>
    <If when={picked().length < 8}>
      <Field label="可信设备 ID" value={id()} max={64} set={v => id.set(v.trim().toLowerCase())} />
      <Field label="设备别名，可选" value={label()} max={32} set={label.set} />
      <View class="flex-row gap-2">
        <Action small label="加入名单" disabled={!fingerprint.test(id()) || picked().some(d => d.id === id())} onPress={() => add(id())} />
        <If when={!!p.peer && !picked().some(d => d.id === p.peer)}><Action small label="填入已配对设备 ID" onPress={() => id.set(p.peer!)} /></If>
      </View>
    </If>
    <Title text="所需确认设备数量" />
    <View class="flex-row gap-2"><Each of={picked().slice(1).map((_, i) => i + 2)}>{n =>
      <Action small label={String(n())} selected={required() === n()} onPress={() => { required.set(n()); reviewed.set(false); }} />}
    </Each></View>
    <Action accent label={reviewed() ? "已核对名单，确认保存" : "保存联合恢复配置"} disabled={busy() || picked().length < required() || (!!room() && !validId.test(room()))}
      onPress={() => {
        if (!reviewed()) { reviewed.set(true); return; }
        void run(async () => {
          await localCall("recovery_set", { workspace: room() || undefined, devices: picked(), required: required() });
          await p.done();
        });
      }} />
  </View>;
}

// These two messages have an exact schema on the paired channel. The local
// Worker supplies the device identity. It also validates every confirmation.
async function exchange(item: Intake, addr: string, ask: boolean, peer: string) {
  const { workspace, id: intake, device } = item;
  const request = ask ? { op: "recovery_ask", workspace, intake, device } : { op: "recovery_poll", workspace, intake };
  const reply = await localCall<Reply<Response>>("peer_rpc", { addr: addr.trim(), request });
  if (!reply.ok) throw new RpcError(reply.code, reply.message);
  const r = reply.data;
  if (r.workspace !== workspace || r.intake !== intake || (!ask && r.device !== device)) throw new Error("回复与当前申请不符。");
  if (ask) return "已发送，请在对端核对新设备后确认。";
  if (!r.confirmed) return "对端尚未确认。";
  if (!r.confirm || r.confirm.device !== peer) throw new Error("回复与已配对设备不符。");
  await localCall("recovery_accept", { intake, confirm: r.confirm });
  return "已收取对端确认。";
}

export function RecoveryPanel() {
  const state = signal<Recovery | null>(null);
  const peer = signal("");
  const tab = signal("状态");
  const target = signal("");
  const address = signal("");
  const review = signal("");
  const note = signal("");
  const issued = signal("");
  const input = signal("");
  const grant = computed(() => {
    try {
      const value = JSON.parse(input());
      if (value?.device === state()?.device && validId.test(value?.workspace ?? "") && fingerprint.test(value?.granted_by ?? "")) return value;
    } catch { /* Incomplete paste. */ }
  });
  const load = async () => {
    state.set(await localCall<Recovery>("recovery_list"));
    peer.set((await localCall<{ peer_device?: string }>("peer_info")).peer_device ?? "");
  };
  void run(load);
  const select = (name: string) => { tab.set(name); review.set(""); note.set(""); target.set(""); input.set(""); };
  function perform(id: string, work: () => Promise<void>) {
    if (review() !== id) { review.set(id); return; }
    review.set(""); note.set("");
    void run(async () => { await work(); await load(); });
  }
  const approve = (id: string, device: string) => perform("confirm/" + id, async () => {
    await localCall("recovery_confirm", { workspace: state()!.workspace, intake: id, device });
  });
  const relay = (item: Intake, ask: boolean) => run(async () => {
    note.set(await exchange(item, address(), ask, peer()));
    await load();
  });
  const close = () => {
    if (!issued() || review() === "close") dismiss();
    else review.set("close");
  };
  return <Panel title="联合恢复" wide close={close}>
    <If when={!!issued()}>
      <Note warning text="接入凭证只在这里显示一次。请通过可信渠道交给对应的新设备。" />
      <Copy value={issued()} label="复制接入凭证" />
      <Action label={review() === "close" ? "确认已保存并关闭" : "完成"} onPress={close} />
    </If>
    <If when={state() && !issued() ? state() : null}>{s => <View class="gap-3">
      <View selectable><Note text={"本机设备  " + s().device} /></View>
      <View class="flex-row flex-wrap gap-2">
        <Copy label="复制本机设备 ID" value={s().device} />
        <Each of={["状态", "配置设备", "确认与签发", "新设备接入"]}>{v =>
          <Action small label={v()} disabled={busy()} selected={tab() === v()} onPress={() => select(v())} />}
        </Each>
        <Action small quiet label="刷新恢复状态" disabled={busy()} onPress={() => void run(load)} />
      </View>
      <If when={!!note()}><Note text={note()} /></If>
      <If when={tab() === "状态"}>
        <Title text={s().ready ? s().devices.length + " 台指定设备 · 需 " + s().required + " 台确认" : "尚未配置联合恢复"} />
        <If when={!!s().workspace}><Note text={"工作区  " + s().workspace} /><Copy value={s().workspace!} label="复制工作区 ID" /></If>
        <Each of={s().devices}>{d => <View selectable><Note text={(d().label || "设备") + " · " + d().id} /></View>}</Each>
        <Each of={s().managed}>{w => <Note text={"已接入工作区  " + w().workspace} />}</Each>
      </If>
      <If when={tab() === "配置设备"}><Setup state={s()} peer={peer()} done={async () => { await load(); select("状态"); }} /></If>
      <If when={tab() === "确认与签发" && !s().ready}><Note warning text="请先配置本机和其他可信设备。" /></If>
      <If when={tab() === "确认与签发" && s().ready}>
        <Note text="先独立核对新设备 ID。发起设备和其他指定设备各确认一次，达到所需数量后才能签发。" />
        <Field label="待接入的新设备 ID" max={64} value={target()} set={v => { target.set(v.trim().toLowerCase()); review.set(""); }} />
        <Action label={review() === "new" ? "确认发起申请" : "发起接入申请"} disabled={busy() || !fingerprint.test(target()) || s().devices.some(d => d.id === target())}
          onPress={() => perform("new", async () => { await localCall("recovery_intake", { device: target() }); target.set(""); })} />
        <Each of={s().requests.filter(r => r.workspace === s().workspace && !r.confirmed)}>{r => <View class="gap-1">
          <Note text={"发起设备  " + r().asker} /><Note warning text={"待接入  " + r().device} />
          <Action label={review() === "confirm/" + r().intake ? "已核对，确认接入" : "核对对端申请"} disabled={busy()} onPress={() => approve(r().intake, r().device)} />
        </View>}</Each>
        <If when={s().devices.some(d => d.id === peer())}>
          <Note text={"对端确认设备  " + peer()} />
          <Field label="对端终端直连地址和端口" value={address()} set={address.set} />
        </If>
        <Each of={s().intakes.filter(i => i.workspace === s().workspace && !i.granted)} key={i => i.id}>{item =>
          <View class="gap-2 border-t pt-3" style={{ borderColor: theme().border }}>
            <View selectable><Note warning text={"待接入  " + item().device} /></View>
            <Title text={"已确认 " + item().confirmed.length + " / " + s().required} />
            <Each of={item().confirmed}>{id => <Note text={id()} />}</Each>
            <View class="flex-row flex-wrap gap-2">
              <If when={!item().confirmed.includes(s().device)}><Action small label={review() === "confirm/" + item().id ? "已核对，确认接入" : "本机确认"}
                disabled={busy()} onPress={() => approve(item().id, item().device)} /></If>
              <If when={s().devices.some(d => d.id === peer()) && !item().confirmed.includes(peer())}>
                <Action small label="请对端确认" disabled={busy() || !address().trim()} onPress={() => void relay(item(), true)} />
                <Action small label="收取确认" disabled={busy() || !address().trim()} onPress={() => void relay(item(), false)} />
              </If>
              <Action small accent label={review() === "grant/" + item().id ? "确认签发接入凭证" : "签发接入凭证"} disabled={busy() || item().confirmed.length < s().required}
                onPress={() => perform("grant/" + item().id, async () => {
                  const result = await localCall<{ grant: object }>("recovery_grant", { intake: item().id });
                  issued.set(JSON.stringify(result.grant));
                })} />
            </View>
          </View>}
        </Each>
      </If>
      <If when={tab() === "新设备接入"}>
        <Field multiline label="接入凭证 JSON" value={input()} set={v => { input.set(v); review.set(""); }} />
        <If when={input().trim() && !grant()}><Note warning text="凭证不完整或目标设备与本机不符。" /></If>
        <If when={grant()}>{g => <View class="gap-2">
          <Note text={"工作区  " + g().workspace} /><Note text={"签发设备  " + g().granted_by} />
          <Action accent label={review() === "claim" ? "已核对签发设备，确认接入" : "接入工作区"} disabled={busy()}
            onPress={() => perform("claim", async () => { await localCall("recovery_claim", { grant: g() }); select("状态"); })} />
        </View>}</If>
      </If>
    </View>}</If>
  </Panel>;
}
