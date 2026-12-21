import { View, signal } from "nsh";
import { localCall } from "./client";
import { currentHost } from "./hosts";
import { hostReady } from "./model";
import { busy, run, workspace } from "./session-state";
import { loadReminders, reminders } from "./alerts";
import { Action, Field, Note, Panel, Title } from "./ui";
import { theme } from "./theme";

type Forward = { id: string; live: boolean; target_host: string; target_port: number; listen_port: number };
type Reverse = { id: string; live: boolean; remote_port: number; local_port: number };
type Dynamic = { id: string; live: boolean; listen_port: number };
function port(value: string) {
  return /^\d{1,5}$/.test(value) && Number(value) > 0 && Number(value) <= 65535;
}
export function Tunnels() {
  const host = currentHost()!;
  const host_id = host.id;
  type Rule = { host: string; name: string; kind: "local" | "reverse" | "dynamic"; listen: number; port: number; to: string };
  const rules = signal<Rule[]>([]);
  const forward = signal<Forward[]>([]);
  const reverse = signal<Reverse[]>([]);
  const dynamic = signal<Dynamic[]>([]);
  const mode = signal<"local" | "reverse" | "socks5">("local");
  const address = signal("127.0.0.1");
  const target = signal("");
  const listen = signal("");
  const local = signal("");
  const remote = signal("");
  const removing = signal("");
  const load = async () => {
    forward.set((await localCall<{ forwards: Forward[] }>("forward_list", { host_id })).forwards);
    reverse.set((await localCall<{ items: Reverse[] }>("reverse_list", { host_id })).items);
    try {
      dynamic.set((await localCall<{ items: Dynamic[] }>("dynamic_forward_list", { host_id })).items);
    } catch { dynamic.set([]); }
    const synced = await localCall<{forwards?: Rule[]}>("circle_rules");
    rules.set(synced.forwards?.filter(rule => rule.host === host_id) ?? []);
  };
  void run(load);
  const valid = () => {
    if (mode() === "reverse") return port(local()) && (!remote() || port(remote()));
    if (mode() === "socks5") return !listen() || port(listen());
    return !!address().trim() && port(target()) && (!listen() || port(listen()));
  };
  const add = () => run(async () => {
    if (!valid()) return;
    if (mode() === "reverse") {
      await localCall("reverse_add", { host_id, remote_port: remote() ? Number(remote()) : undefined, local_port: Number(local()) });
      local.set(""); remote.set("");
    } else if (mode() === "socks5") {
      await localCall("dynamic_forward_add", { host_id, listen_port: listen() ? Number(listen()) : undefined });
      listen.set("");
    } else {
      await localCall("forward_add", { host_id, target_host: address().trim(), target_port: Number(target()), listen_port: listen() ? Number(listen()) : undefined });
      target.set(""); listen.set("");
    }
    await load();
  });
  const rows = () => [
    ...forward().map(f => ({ ...f, op: "forward_remove", text: "本地  127.0.0.1:" + f.listen_port + " → " + f.target_host + ":" + f.target_port })),
    ...reverse().map(f => ({ ...f, op: "reverse_remove", text: "反向  " + host.name + ":" + f.remote_port + " → 127.0.0.1:" + f.local_port })),
    ...dynamic().map(f => ({ ...f, op: "dynamic_forward_remove", text: "SOCKS5  127.0.0.1:" + f.listen_port + " (-D)" })),
  ];
  const hasDead = () => rows().some(r => !r.live);
  return <Panel title={"端口转发 · " + host.name}>
    <Note text="本地转发与 SOCKS5（-D）只在回环地址监听，支持多条规则与指定端口。反向转发由 SSH 服务端监听。" />
    <Each of={rules()}>{rule => <View class="flex-row items-center gap-2">
      <Note text={rule().name + " · " + (rule().kind === "dynamic" ? "SOCKS5" : rule().kind === "local" ? "本地" : "反向") + " · " + rule().listen} />
      <Action small label="复制到本机设置" onPress={() => {
        mode.set(rule().kind === "dynamic" ? "socks5" : rule().kind === "local" ? "local" : "reverse");
        listen.set(String(rule().listen)); local.set(String(rule().listen));
        address.set(rule().to ?? ""); target.set(String(rule().port ?? "")); remote.set(String(rule().port ?? ""));
      }} />
    </View>}</Each>
    <If when={hasDead() && hostReady(currentHost())}>
      <Action small label="恢复已保存的失效转发" disabled={busy()} onPress={() => void run(async () => {
        await localCall("forward_restore", { host_id });
        await load();
      })} />
    </If>
    <Each of={rows()} key={f => f.id}>{f => <View class="gap-2 border-b pb-3" style={{ borderColor: theme().border }}>
      <View selectable><Title text={f().text} /></View>
      <View class="flex-row items-center justify-between">
        <Note warning={!f().live} text={f().live ? "转发中" : "已失效"} />
        <Action small danger label={removing() === f().id ? "确认移除转发" : "移除转发"} disabled={busy()} onPress={() => {
          if (removing() !== f().id) { removing.set(f().id); return; }
          void run(async () => { await localCall(f().op, { id: f().id }); removing.set(""); await load(); });
        }} />
      </View>
    </View>}</Each>
    <View class="flex-row flex-wrap gap-2">
      <Action small label="本地 (-L)" selected={mode() === "local"} disabled={busy()} onPress={() => mode.set("local")} />
      <Action small label="反向 (-R)" selected={mode() === "reverse"} disabled={busy()} onPress={() => mode.set("reverse")} />
      <Action small label="SOCKS5 (-D)" selected={mode() === "socks5"} disabled={busy()} onPress={() => mode.set("socks5")} />
      <Action small quiet label="刷新转发" disabled={busy()} onPress={() => void run(load)} />
    </View>
    <If when={mode() === "local"}>
      <Field label="目标地址" value={address()} set={address.set} max={253} />
      <View class="flex-row gap-2">
        <View class="flex-1"><Field label="目标端口" value={target()} set={target.set} max={5} /></View>
        <View class="flex-1"><Field label="本地端口，留空随机" value={listen()} set={listen.set} max={5} /></View>
      </View>
    </If>
    <If when={mode() === "reverse"}>
      <Field label="远端端口，留空自动分配" value={remote()} set={remote.set} max={5} />
      <Field label="本机端口" value={local()} set={local.set} max={5} />
    </If>
    <If when={mode() === "socks5"}>
      <Field label="本地 SOCKS5 端口，留空随机" value={listen()} set={listen.set} max={5} />
    </If>
    <If when={!hostReady(currentHost())}>
      <Note warning text={currentHost()?.fingerprint === "" ? "请先连接主机并核对指纹。" : "请先解锁主机凭据。"} />
    </If>
    <Action accent label={mode() === "reverse" ? "添加反向转发" : mode() === "socks5" ? "添加 SOCKS5 转发" : "添加本地转发"} disabled={busy() || !hostReady(currentHost()) || !valid()} onPress={add} />
  </Panel>;
}

function dueDate(text: string) {
  if (!/^\d{4}-\d{2}-\d{2}$/.test(text)) return;
  const date = new Date(text + "T00:00:00Z");
  if (Number.isFinite(date.getTime()) && date.getTime() >= 0 && date.toISOString().slice(0, 10) === text) return date.getTime() / 1000;
}
export function Reminders() {
  const host = signal(currentHost()?.id || "");
  const title = signal("");
  const date = signal("");
  const confirm = signal("");
  const load = () => loadReminders(false);
  void run(load);
  const save = () => run(async () => {
    const due = dueDate(date());
    if (due === undefined || !host() || !title().trim()) return;
    await localCall("reminder_save", { host_id: host(), due, title: title().trim() });
    title.set(""); date.set(""); await load();
  });
  return <Panel title="到期提醒">
    <Note text="收件箱显示七天内到期和已过期的事项。开启系统通知后，只提示有事项需要查看。" />
    <Each of={reminders()} key={r => r.id}>{r => <View class="gap-1 border-b pb-3" style={{ borderColor: theme().border }}>
      <Title text={r().title} />
      <If when={!!r().note}><Note text={r().note!} /></If>
      <View class="flex-row items-center justify-between gap-2">
        <Note warning={r().due * 1000 <= Date.now() + 7 * 86400000}
          text={new Date(r().due * 1000).toISOString().slice(0, 10) + " · " + (workspace().hosts.find(h => h.id === r().host_id)?.name ?? r().host_id)} />
        <Action small danger disabled={busy()} label={confirm() === r().id ? "确认删除提醒" : "删除提醒"} onPress={() => {
          if (confirm() !== r().id) { confirm.set(r().id); return; }
          void run(async () => { await localCall("reminder_delete", { id: r().id }); confirm.set(""); await load(); });
        }} />
      </View>
    </View>}</Each>
    <Title text="选择主机" />
    <View class="flex-row flex-wrap gap-2"><Each of={workspace().hosts} key={h => h.id}>{h =>
      <Action small label={h().name} selected={host() === h().id} onPress={() => host.set(h().id)} />}
    </Each></View>
    <Field label="提醒标题" value={title()} set={title.set} max={200} />
    <Field label="到期日期 YYYY-MM-DD" value={date()} set={date.set} max={10} />
    <If when={date().length === 10 && dueDate(date()) === undefined}><Note warning text="日期无效，请检查年月日。" /></If>
    <Action accent label="添加提醒" disabled={busy() || !host() || !title().trim() || dueDate(date()) === undefined} onPress={save} />
  </Panel>;
}
