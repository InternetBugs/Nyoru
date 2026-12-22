import { Text, View, computed, signal } from "nsh";
import { call } from "./client";
import { currentHost } from "./hosts";
import { activeSession, activeStream, busy, dismiss, identity, run } from "./session-state";
import { terminalTools } from "./terminal";
import { Action, Copy, Field, Note, Panel, Title } from "./ui";
import { surfaceCardStyle, theme } from "./theme";

const layers = { host: "主机", group: "分组", service: "服务", global: "全局" };
type Layer = keyof typeof layers;
type Memory = { id: string; text: string; layer: Layer; scope?: string; author: string; confirmed: boolean;
  reviewer?: string; version: number; session_id?: string };
export function Memories() {
  const host = currentHost()!;
  const list = signal<Memory[]>([]);
  const layer = signal<Layer>("host");
  const body = signal("");
  const service = signal("");
  const session = activeSession();
  const context = session?.host_id === host.id && !session.private ? session.session_id : undefined;
  const load = async () => list.set(await call<Memory[]>("memory", { host_id: host.id, service: service().trim() || undefined }));
  void run(load);
  const add = () => run(async () => {
    await call("remember", { host_id: host.id, session_id: context, layer: layer(), text: body().trim(),
      group: layer() === "group" ? host.group : undefined, service: layer() === "service" ? service().trim() : undefined });
    body.set(""); await load();
  });
  return <Panel title={"维护记忆 · " + host.name}>
    <View class="flex-row gap-2">
      <Each of={Object.keys(layers) as Layer[]}>{l => <Action small label={layers[l()]} selected={layer() === l()}
        disabled={l() === "group" && !host.group} onPress={() => layer.set(l())} />}</Each>
    </View>
    <If when={layer() === "service" || !!service()}>
      <Field label="服务 ID" value={service()} set={service.set} />
      <Action small label="查询服务记忆" onPress={() => void run(load)} disabled={busy()} />
    </If>
    <If when={layer() === "global" || layer() === "group"}>
      <Note warning text={layer() === "global" ? "全局记忆对其他获准主机也可见。" : "本记录会出现在分组 " + host.group + " 的其他主机上。"} />
    </If>
    <Field label="维护说明，请勿填写凭据" value={body()} set={body.set} multiline />
    <Action accent label="添加记忆" onPress={add} disabled={busy() || !body().trim() || (layer() === "service" && !service().trim())} />
    <If when={!list().length && !busy()}><Note text="还没有可见的维护记录。" /></If>
    <Each of={list()}>{entry => <View class="gap-2 p-3.5" style={surfaceCardStyle()}>
      <Title text={(layers[entry().layer] ?? "主机") + (entry().scope ? " · " + entry().scope : "") + (entry().confirmed ? " · 已确认" : " · 待核实")} />
      <View selectable><Text class="text-sm" style={{ color: theme().textPrimary }}>{entry().text}</Text></View>
      <Note text={"作者 " + entry().author + " · 版本 " + entry().version + (entry().reviewer ? " · 审核 " + entry().reviewer : "")} />
      <If when={!!entry().session_id}><Note text={"来源会话 " + entry().session_id} /></If>
      <If when={!entry().confirmed && identity()?.owner}>
        <Action small label="确认并共享" disabled={busy()} onPress={() => void run(async () => { await call("approve_memory", { id: entry().id }); await load(); })} />
      </If>
    </View>}</Each>
  </Panel>;
}

type Snippet = { id: string; name: string; body: string };
const param = /\{\{([^{}]+)\}\}/g;
export function Snippets() {
  const list = signal<Snippet[]>([]);
  const editing = signal<string | null>(null);
  const name = signal("");
  const body = signal("");
  const removing = signal("");
  const pending = signal<Snippet | null>(null);
  const params = signal<Record<string, string>>({});
  const keys = computed(() => [...new Set([...(pending()?.body ?? "").matchAll(param)].map(m => m[1].trim()))]);
  const load = async () => list.set((await call<{ snippets: Snippet[] }>("snippet_list")).snippets);
  void run(load);
  function edit(item?: Snippet) {
    name.set(item?.name ?? ""); body.set(item?.body ?? ""); editing.set(item?.id ?? "");
  }
  const save = () => run(async () => {
    if (list().some(s => s.name === name().trim() && s.id !== editing())) throw new Error("已有同名片段，请换一个名称。");
    await call("snippet_save", { id: editing() || null, name: name().trim(), body: body() });
    editing.set(null); await load();
  });
  const insert = () => {
    const action = terminalTools();
    if (!action || !activeStream()?.writable()) return;
    const value = pending()!.body.replace(param, (_, key: string) => params()[key.trim()] ?? "");
    dismiss(); action.compose(value);
  };
  return <Panel title="命令片段">
    <If when={editing() !== null}>
      <Field label="片段名称" value={name()} set={name.set} />
      <Field label="命令模板" value={body()} set={body.set} multiline />
      <Note text="用 {{参数名}} 留出需要填写的位置。请勿保存凭据。" />
      <View class="flex-row gap-2">
        <Action label="取消" onPress={() => editing.set(null)} />
        <Action label="保存片段" accent disabled={busy() || !name().trim() || !body().trim()} onPress={save} />
      </View>
    </If>
    <If when={pending()}>{item => <View class="gap-2">
      <Title text={item().name} /><Note text={item().body} />
      <Each of={keys()}>{key => <Field label={key()} value={Object.hasOwn(params(), key()) ? params()[key()] : ""}
        set={value => params.set({ ...params(), [key()]: value })} />}</Each>
      <Note text="内容只填入命令栏，检查后再发送。" />
      <Action label="填入命令栏" accent onPress={insert} disabled={!activeStream()?.writable() || keys().some(k => !Object.hasOwn(params(), k) || !params()[k])} />
    </View>}</If>
    <If when={!pending() && editing() === null}>
      <Action label="新建片段" accent onPress={() => edit()} />
      <Each of={list()}>{item => <View class="gap-2 p-3.5" style={surfaceCardStyle()}>
        <Title text={item().name} /><Note text={item().body} />
        <View class="flex-row gap-2">
          <Action small label="插入" disabled={!activeStream()?.writable()} onPress={() => pending.set(item())} />
          <Action small label="编辑" onPress={() => edit(item())} />
          <Copy value={item().body} />
          <Action small danger label={removing() === item().id ? "确认删除" : "删除"} disabled={busy()} onPress={() => {
            if (removing() !== item().id) { removing.set(item().id); return; }
            void run(async () => { await call("snippet_delete", { id: item().id }); await load(); });
          }} />
        </View>
      </View>}</Each>
    </If>
  </Panel>;
}

type Sample = { cpu_percent: number; mem_used_mb: number; mem_total_mb: number; disk_used_gb: number;
  disk_total_gb: number; net_rx_kb: number; net_tx_kb: number; extended?: { procs: { pid: number; name: string; cpu_percent: number }[] } };
export function Resources() {
  const host = currentHost()!;
  const sample = signal<Sample | null>(null);
  const at = signal("");
  const n = (v: number) => Number.isFinite(v) ? String(v) : "—";
  const load = () => run(async () => {
    sample.set(await call<Sample>("resources", { host_id: host.id }));
    at.set(new Date().toLocaleTimeString());
  });
  void load();
  return <Panel title={"资源概览 · " + host.name}>
    <If when={sample()}>{s => <View class="gap-2.5 p-4" style={surfaceCardStyle()}>
      <Note text={"采样于 " + at()} />
      <Title text={"CPU   " + n(s().cpu_percent) + "%"} />
      <Title text={"内存   " + n(s().mem_used_mb) + " / " + n(s().mem_total_mb) + " MiB"} />
      <Title text={"磁盘   " + n(s().disk_used_gb) + " / " + n(s().disk_total_gb) + " GiB"} />
      <Title text={"网络   ↓ " + n(s().net_rx_kb) + "   ↑ " + n(s().net_tx_kb) + " KiB/s"} />
      <Each of={s().extended?.procs}>{p => <Note text={p().pid + "   " + p().name + "   " + n(p().cpu_percent) + "%"} />}</Each>
    </View>}</If>
    <Action label={busy() ? "采样中…" : "重新采样"} onPress={load} disabled={busy()} />
  </Panel>;
}
