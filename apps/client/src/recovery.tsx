import { View, signal } from "nsh";
import { localCall } from "./client";
import { busy, run, showPanel } from "./session-state";
import { Action, Note, Panel, Title } from "./ui";
import type { Circle } from "./pairing";

export function RecoveryPanel() {
  const state = signal<Circle | null>(null);
  const selected = signal<string[]>([]);
  const required = signal(2);
  const confirm = signal("");
  const load = async () => {
    const s = await localCall<Circle>("circle_info");
    state.set(s);
    selected.set(s.recovery);
    required.set(s.required || 2);
    confirm.set("");
  };
  void run(load);
  function perform(op: string, id: string, args: Record<string, unknown>) {
    if (confirm() !== op + id) { confirm.set(op + id); return; }
    void run(async () => { await localCall(op, args); await load(); });
  }
  return <Panel title="联合恢复">
    <If when={state()}>{s => <View class="gap-3">
      <Title text={s().required && s().recovery.length >= s().required
        ? s().recovery.length + " 台可信设备，需 " + s().required + " 台确认" : "尚未配置联合恢复"} />
      <Note text="管理设备丢失时，由指定的可信设备共同确认，为圈内设备恢复管理权限。" />
      <If when={!s().joined}><Action label="前往设备" onPress={() => showPanel("devices")} /></If>
      <If when={s().admin}>
        <Each of={s().devices} key={d => d.id}>{d =>
          <Action label={d().name + (d().local ? "（本机）" : "")} selected={selected().includes(d().id)}
            onPress={() => {
              const id = d().id;
              const next = selected().includes(id) ? selected().filter(v => v !== id) : [...selected(), id];
              selected.set(next);
              required.set(Math.max(2, Math.min(required(), next.length)));
              confirm.set("");
            }} />}
        </Each>
        <Title text="所需确认数量" />
        <View class="flex-row flex-wrap gap-2">
          <Each of={selected().slice(1, 8).map((_, i) => i + 2)}>{n =>
            <Action small label={String(n())} selected={required() === n()} onPress={() => { required.set(n()); confirm.set(""); }} />}
          </Each>
        </View>
        <Action accent disabled={busy() || selected().length < required() || selected().length > 8}
          label={confirm() === "circle_recovery" ? "确认保存名单" : "保存联合恢复配置"}
          onPress={() => perform("circle_recovery", "", { devices: selected(), required: required() })} />
      </If>
      <If when={s().required >= 2}>
        <Each of={s().devices.filter(d => !d.admin)} key={d => d.id}>{d =>
          <View class="gap-2">
            <Title text={d().name + " · 已确认 " + (s().approvals[d().id]?.length ?? 0) + " / " + s().required} />
            <Note text={d().id} />
            <If when={s().recovery.includes(s().id)}>
              <Action small id={"approve-" + d().id} label={confirm() === "circle_approve_recovery" + d().id ? "确认授权此设备" : "核对并同意恢复"}
                disabled={busy() || s().approvals[d().id]?.includes(s().id)}
                onPress={() => perform("circle_approve_recovery", d().id, { id: d().id })} />
            </If>
            <If when={(s().approvals[d().id]?.length ?? 0) >= s().required}>
              <Action accent label={confirm() === "circle_restore_admin" + d().id ? "确认恢复管理权" : "恢复管理权限"}
                onPress={() => perform("circle_restore_admin", d().id, { id: d().id })} />
            </If>
          </View>}
        </Each>
      </If>
      <Action quiet label="刷新恢复状态" onPress={() => void run(load)} />
    </View>}</If>
  </Panel>;
}
