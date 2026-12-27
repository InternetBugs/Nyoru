import { Text, View, cleanup, signal } from "nsh";
import { call, describeError } from "./client";
import { hostReady, hostTarget, type HostSummary } from "./model";
import { online, showPanel, workspace } from "./session-state";
import { surfaceCardStyle, theme } from "./theme";
import { Action, Icon, Note, Panel, StatusDot } from "./ui";

type ResourceSample = {
  cpu_percent: number | null;
  mem_used_mb: number | null;
  mem_total_mb: number | null;
  disk_used_gb: number | null;
  disk_total_gb: number | null;
  net_rx_kb: number | null;
  net_tx_kb: number | null;
};

type ProbeStatus = "online" | "unavailable" | "pending" | "locked" | "unverified" | "disabled";

type MonitorReading = {
  status: ProbeStatus;
  sampled_at?: number;
  code?: string;
  sample?: ResourceSample;
  history?: number[];
};

type Readings = Record<string, MonitorReading>;

function ratio(used: number | null | undefined, total: number | null | undefined) {
  if (used == null || total == null || total <= 0) return null;
  return Math.min(100, Math.max(0, used / total * 100));
}

function metricTone(value: number | null) {
  if (value == null) return theme().textMuted;
  if (value >= 85) return theme().danger;
  if (value >= 70) return theme().amber;
  return theme().mint;
}

function statusMeta(reading?: MonitorReading) {
  const t = theme();
  switch (reading?.status) {
    case "online": return { text: "在线", color: t.mint, bg: t.mintSoft, border: t.mintBorder, pulse: "slow" as const };
    case "unavailable": return { text: "采样失败", color: t.danger, bg: t.dangerSoft, border: t.dangerBorder, pulse: "alert" as const };
    case "locked": return { text: "未解锁", color: t.amber, bg: t.amberSoft, border: t.amberBorder, pulse: "alert" as const };
    case "unverified": return { text: "待核对指纹", color: t.amber, bg: t.amberSoft, border: t.amberBorder, pulse: "alert" as const };
    case "disabled": return { text: "已关闭探测", color: t.textMuted, bg: t.bgShell, border: t.borderSubtle, pulse: undefined };
    case "pending": return { text: "等待采样", color: t.textMuted, bg: t.bgShell, border: t.borderSubtle, pulse: undefined };
    default: return { text: "等待采样", color: t.textMuted, bg: t.bgShell, border: t.borderSubtle, pulse: undefined };
  }
}

function errorText(code?: string) {
  if (!code) return "采样失败。";
  if (code === "RESOURCES_FAILED") return "采样失败，无法读取主机资源。";
  if (code === "SSH_TIMEOUT") return "连接超时，请检查网络或跳板链。";
  if (code === "CREDENTIAL_REQUIRED" || code === "FORBIDDEN") return "凭据不可用，请重新解锁该主机。";
  return "采样失败（" + code + "）。";
}

function Metric(p: { label: string; percent: number | null; value: string; history: number[] }) {
  const color = () => metricTone(p.percent);
  return <View class="gap-1">
    <View class="flex-row items-center gap-2">
      <Text class="w-10 text-[11px] font-medium" style={{ color: theme().textMuted }}>{p.label}</Text>
      <View class="h-5 min-w-0 flex-1 flex-row items-end gap-0.5">
        <Each of={p.history}>{value =>
          <View class="flex-1 max-w-[10px] rounded-t" style={{ height: Math.max(2, Math.min(20, value() / 5)), backgroundColor: color(), opacity: 0.6 }} />}
        </Each>
      </View>
      <Text class="text-right text-[11px]" style={{ color: theme().textSecondary }}>{p.value}</Text>
    </View>
    <View class="h-1.5 overflow-hidden rounded-full" style={{ backgroundColor: theme().bgShell }}>
      <View class="h-full rounded-full" style={{ width: `${Math.max(0, Math.min(100, p.percent ?? 0))}%`, backgroundColor: color() }} />
    </View>
  </View>;
}

function capacity(used: number | null | undefined, total: number | null | undefined, unit: string, digits: number) {
  return used == null || total == null ? "—" : used.toFixed(digits) + " / " + total.toFixed(digits) + " " + unit;
}

function rate(value: number | null | undefined) {
  return value == null ? "—" : value.toFixed(1) + " KiB/s";
}

function MonitorCard(p: { host: HostSummary; reading?: MonitorReading; toggling: boolean; onToggle: () => void }) {
  const meta = () => statusMeta(p.reading);
  const disabled = () => p.reading?.status === "disabled";
  const sample = () => p.reading?.status === "online" ? p.reading.sample : undefined;
  const detail = () => showPanel(hostReady(p.host) ? "resources" : "host", p.host.id);
  return <View class="min-w-0 gap-3 p-4" style={surfaceCardStyle()}>
    <View class="flex-row items-start gap-3">
      <View class="h-9 w-9 shrink-0 items-center justify-center rounded-xl" style={{ backgroundColor: p.host.unlocked ? theme().accentSoft : theme().bgShell, borderColor: theme().borderSubtle, borderWidth: 1 }}>
        <Icon name={p.host.unlocked ? "host" : "lock"} size={16} color={p.host.unlocked ? theme().accentLabel : theme().textMuted} />
      </View>
      <View class="min-w-0 flex-1 gap-0.5">
        <Text class="text-sm font-semibold" style={{ color: theme().textPrimary, numberOfLines: 1 }}>{p.host.name}</Text>
        <Text class="text-[11px]" style={{ color: theme().textMuted, numberOfLines: 1 }}>{hostTarget(p.host)}</Text>
      </View>
      <View class="flex-row items-center gap-1.5 rounded-full border px-2.5 py-1" style={{ backgroundColor: meta().bg, borderColor: meta().border }}>
        <StatusDot color={meta().color} pulse={meta().pulse} size={6} />
        <Text class="text-[11px] font-medium" style={{ color: meta().color }}>{meta().text}</Text>
      </View>
    </View>

    <If when={sample()}>{value =>
      <View class="gap-2.5">
        <Metric label="CPU" percent={value().cpu_percent} value={value().cpu_percent == null ? "—" : value().cpu_percent!.toFixed(1) + "%"} history={p.reading?.history ?? []} />
        <Metric label="内存" percent={ratio(value().mem_used_mb, value().mem_total_mb)} value={capacity(value().mem_used_mb, value().mem_total_mb, "MiB", 0)} history={[]} />
        <Metric label="磁盘" percent={ratio(value().disk_used_gb, value().disk_total_gb)} value={capacity(value().disk_used_gb, value().disk_total_gb, "GiB", 1)} history={[]} />
        <View class="flex-row flex-wrap items-center gap-3 border-t pt-2" style={{ borderColor: theme().borderSubtle }}>
          <Text class="text-[11px]" style={{ color: theme().textSecondary }}>↓ {rate(value().net_rx_kb)}</Text>
          <Text class="text-[11px]" style={{ color: theme().textSecondary }}>↑ {rate(value().net_tx_kb)}</Text>
          <Text class="text-[10px]" style={{ color: theme().textMuted }}>{p.reading?.sampled_at ? new Date(p.reading.sampled_at * 1000).toLocaleTimeString() : "—"}</Text>
        </View>
      </View>}
    </If>
    <If when={disabled()}><Note text="探测已关闭，不会自动采样，也不会出现在公网状态中。" /></If>
    <If when={p.reading?.status === "locked"}><Note text="解锁凭据后会自动开始采样。" /></If>
    <If when={p.reading?.status === "unverified"}><Note text="请先核对主机指纹。" /></If>
    <If when={p.reading?.status === "unavailable"}><Note warning text={errorText(p.reading?.code)} /></If>
    <If when={!p.reading}><Note text="正在等待后台首次采样。" /></If>
    <View class="flex-row items-center justify-end gap-2">
      <Action small quiet label={disabled() ? "开启探测" : "关闭探测"} disabled={p.toggling} onPress={p.onToggle} />
      <Action small quiet label={hostReady(p.host) ? "查看详情" : "管理主机"} onPress={detail} />
    </View>
  </View>;
}

export function MonitorDashboard() {
  const readings = signal<Readings>({});
  const lastPoll = signal<number | undefined>(undefined);
  const toggling = signal<Record<string, boolean>>({});
  const error = signal("");
  const busy = signal(false);
  const hosts = () => workspace().hosts;
  let stopped = false;
  const onlineCount = () => hosts().filter(host => readings()[host.id]?.status === "online").length;
  const alertCount = () => hosts().filter(host => {
    const status = readings()[host.id]?.status;
    return status === "unavailable" || status === "locked" || status === "unverified";
  }).length;

  async function load() {
    if (stopped || !online()) return;
    try {
      const next = await call<Readings>("monitor_list");
      if (!stopped) {
        readings.set(next);
        error.set("");
      }
    } catch (cause) {
      if (!stopped) error.set(describeError(cause));
    }
  }

  async function refresh() {
    if (stopped || busy() || !online()) return;
    busy.set(true);
    try {
      await call("monitor_refresh");
      await load();
    } catch (cause) {
      if (!stopped) error.set(describeError(cause));
    } finally {
      if (!stopped) {
        busy.set(false);
        lastPoll.set(Date.now());
      }
    }
  }

  async function toggle(host: HostSummary) {
    if (stopped || toggling()[host.id] || !online()) return;
    const enable = readings()[host.id]?.status === "disabled";
    toggling.set({ ...toggling(), [host.id]: true });
    try {
      await call("monitor_set", { host_id: host.id, enabled: enable });
      await load();
    } catch (cause) {
      if (!stopped) error.set(describeError(cause));
    } finally {
      if (!stopped) toggling.set({ ...toggling(), [host.id]: false });
    }
  }

  void load().then(() => { if (!stopped) lastPoll.set(Date.now()); });
  const timer = setInterval(() => {
    void load().then(() => { if (!stopped) lastPoll.set(Date.now()); });
  }, 15_000);
  cleanup(() => { stopped = true; clearInterval(timer); });

  return <Panel title="服务器监控" wide>
    <View class="flex-row flex-wrap items-center gap-3">
      <Text class="flex-1 text-xs" style={{ color: theme().textMuted }}>{online() ? "后台每 15 秒采样一次" : "后台连接中断，已暂停采样"}</Text>
      <View class="flex-row items-center gap-2">
        <If when={!!lastPoll()}><Text class="text-[11px]" style={{ color: theme().textMuted }}>更新于 {new Date(lastPoll()!).toLocaleTimeString()}</Text></If>
        <Action small accent label={busy() ? "刷新中…" : "立即刷新"} icon="refresh" disabled={busy() || !online()} onPress={() => void refresh()} />
      </View>
    </View>

    <If when={!!error()}><Note warning text={error()} /></If>

    <View class="flex-row flex-wrap gap-3">
      <View class="min-w-[150px] flex-1 gap-1 p-3.5" style={surfaceCardStyle()}>
        <Text class="text-[11px]" style={{ color: theme().textMuted }}>主机总数</Text>
        <Text class="text-2xl font-semibold" style={{ color: theme().textPrimary }}>{hosts().length}</Text>
      </View>
      <View class="min-w-[150px] flex-1 gap-1 p-3.5" style={surfaceCardStyle()}>
        <Text class="text-[11px]" style={{ color: theme().textMuted }}>在线主机</Text>
        <Text class="text-2xl font-semibold" style={{ color: theme().mint }}>{onlineCount()}</Text>
      </View>
      <View class="min-w-[150px] flex-1 gap-1 p-3.5" style={surfaceCardStyle()}>
        <Text class="text-[11px]" style={{ color: theme().textMuted }}>需要处理</Text>
        <Text class="text-2xl font-semibold" style={{ color: alertCount() ? theme().danger : theme().textPrimary }}>{alertCount()}</Text>
      </View>
    </View>

    <If when={!hosts().length}>
      <View class="items-center gap-2 p-8" style={surfaceCardStyle()}>
        <Icon name="host" size={22} color={theme().textMuted} />
        <Text class="text-sm font-medium" style={{ color: theme().textPrimary }}>还没有服务器</Text>
        <Note text="先添加一台 SSH 主机，监控会自动出现在这里。" />
      </View>
    </If>
    <View class="flex-row flex-wrap gap-3">
      <Each of={hosts()} key={host => host.id}>{host =>
        <View class="min-w-[300px] flex-1">
          <MonitorCard host={host()} reading={readings()[host().id]} toggling={!!toggling()[host().id]} onToggle={() => void toggle(host())} />
        </View>}
      </Each>
    </View>
  </Panel>;
}
