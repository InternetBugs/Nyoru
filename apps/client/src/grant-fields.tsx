import { View, signal } from "nsh";
import { busy, workspace } from "./session-state";
import { Action, Note, Title } from "./ui";

export const modes = { observe: "旁观", approve: "逐项审批", operate: "自主操作", browser: "浏览器本人" };
export type Agent = { id: string; label: string; mode: keyof typeof modes; host_ids: string[]; expires: number; revoked: boolean };
export type Issued = { id: string; token: string; expires: number };
export const hostName = (id: string) => workspace().hosts.find(h => h.id === id)?.name ?? id;
export const duration = (ttl: number) => ttl === 3600 ? "1 小时" : ttl / 86400 + " 天";

export function grantFields() {
  return { mode: signal<keyof typeof modes>("observe"), ttl: signal(3600), hosts: signal<string[]>([]) };
}

export function GrantFields(p: { fields: ReturnType<typeof grantFields>; remote?: boolean }) {
  const { mode, ttl, hosts } = p.fields;
  return <View class="gap-3">
    <Title text="访问权限" />
    <View class="flex-row flex-wrap gap-2"><Each of={["observe", "approve", "operate"] as const}>{m =>
      <Action small label={modes[m()]} selected={mode() === m()} disabled={busy()} onPress={() => mode.set(m())} />}
    </Each></View>
    <Note warning={mode() === "operate"} text={mode() === "operate" ? "允许直接操作所选主机，执行命令无需逐项确认。" : mode() === "approve" ? "需要审批的操作会出现在收件箱。" : "仅允许读取已授权的内容。"} />
    <Title text="选择主机" />
    <If when={!workspace().hosts.length && !p.remote}><Note text="请先添加主机。" /></If>
    <View class="flex-row flex-wrap gap-2">
      <Each of={workspace().hosts} key={h => h.id}>{h => <Action small label={h().name + " · " + h().id}
        icon={hosts().includes(h().id) ? "check" : "host"} selected={hosts().includes(h().id)} disabled={busy()}
        onPress={() => hosts.set(hosts().includes(h().id) ? hosts().filter(v => v !== h().id) : [...hosts(), h().id])} />}</Each>
    </View>
    <If when={p.remote}><Note text="勾选已同步到服务器的主机，或填写服务器上的主机 ID。" /></If>
    <Title text="有效期" />
    <View class="flex-row flex-wrap gap-2"><Each of={[3600, 86400, 604800, 2592000]}>{t =>
      <Action small label={duration(t())} selected={ttl() === t()} disabled={busy()} onPress={() => ttl.set(t())} />}
    </Each></View>
  </View>;
}
