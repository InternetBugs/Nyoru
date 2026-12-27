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

type MonitorReading = {
  status: "online" | "error" | "locked";
  sample?: ResourceSample;
  error?: string;
  sampledAt?: number;
  history: { cpu: number[]; memory: number[]; disk: number[] };
};

function ratio(used: number | null | undefined, total: number | null | undefined) {
  if (used == null || total == null || total <= 0) return null;
  return Math.min(100, Math.max(0, used / total * 100));
}

function keepHistory(values: number[], value: number | null) {
  return value == null || !Number.isFinite(value) ? values : [...values.slice(-17), value];
}

function metricTone(value: number | null) {
  if (value == null) return theme().textMuted;
  if (value >= 85) return theme().danger;
  if (value >= 70) return theme().amber;
  return theme().mint;
}

function statusMeta(reading?: Pick<MonitorReading, "status">) {
  if (!reading) return { text: "等待采样", color: theme().textMuted, bg: theme().bgShell, border: theme().borderSubtle, pulse: undefined };
  if (reading.status === "locked") return { text: "未解锁", color: theme().amber, bg: theme().amberSoft, border: theme().amberBorder, pulse: "alert" as const };
  if (reading.status === "error") return { text: "采样失败", color: theme().danger, bg: theme().dangerSoft, border: theme().dangerBorder, pulse: "alert" as const };
  return { text: "在线", color: theme().mint, bg: theme().mintSoft, border: theme().mintBorder, pulse: "slow" as const };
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

function capacity(used: number | null, total: number | null, unit: string, digits: number) {
  return used == null || total == null ? "—" : used.toFixed(digits) + " / " + total.toFixed(digits) + " " + unit;
}

function rate(value: number | null) {
  return value == null ? "—" : value.toFixed(1) + " KiB/s";
}

function MonitorCard(p: { host: HostSummary; reading?: MonitorReading }) {
  const meta = () => statusMeta(hostReady(p.host) ? p.reading : { status: "locked" });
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

    <If when={hostReady(p.host) ? p.reading?.sample : undefined}>{sample =>
      <View class="gap-2.5">
        <Metric label="CPU" percent={sample().cpu_percent} value={sample().cpu_percent == null ? "—" : sample().cpu_percent!.toFixed(1) + "%"} history={p.reading?.history.cpu ?? []} />
        <Metric label="内存" percent={ratio(sample().mem_used_mb, sample().mem_total_mb)} value={capacity(sample().mem_used_mb, sample().mem_total_mb, "MiB", 0)} history={p.reading?.history.memory ?? []} />
        <Metric label="磁盘" percent={ratio(sample().disk_used_gb, sample().disk_total_gb)} value={capacity(sample().disk_used_gb, sample().disk_total_gb, "GiB", 1)} history={p.reading?.history.disk ?? []} />
        <View class="flex-row flex-wrap items-center gap-3 border-t pt-2" style={{ borderColor: theme().borderSubtle }}>
          <Text class="text-[11px]" style={{ color: theme().textSecondary }}>↓ {rate(sample().net_rx_kb)}</Text>
          <Text class="text-[11px]" style={{ color: theme().textSecondary }}>↑ {rate(sample().net_tx_kb)}</Text>
          <Text class="text-[10px]" style={{ color: theme().textMuted }}>{new Date(p.reading!.sampledAt!).toLocaleTimeString()}</Text>
        </View>
      </View>}
    </If>
    <If when={!hostReady(p.host)}><Note text={p.host.unlocked ? "请先核对主机指纹。" : "解锁凭据后才能采样这台主机。"} /></If>
    <If when={hostReady(p.host) && !!p.reading?.error}><Note warning text={p.reading?.error ?? ""} /></If>
    <View class="flex-row items-center justify-end">
      <Action small quiet label={hostReady(p.host) ? "查看详情" : "管理主机"} onPress={detail} />
    </View>
  </View>;
}

export function MonitorDashboard() {
  const readings = signal<Record<string, MonitorReading>>({});
  const lastPoll = signal<number | undefined>(undefined);
  const hosts = () => workspace().hosts;
  const sampling = signal(false);
  let stopped = false;
  const onlineCount = () => hosts().filter(host => hostReady(host) && readings()[host.id]?.status === "online").length;
  const alertCount = () => hosts().filter(host => !hostReady(host) || readings()[host.id]?.status === "error").length;

  async function sampleHost(id: string) {
    const history = readings()[id]?.history ?? { cpu: [], memory: [], disk: [] };
    let reading: MonitorReading;
    try {
      const sample = await call<ResourceSample>("resources", { host_id: id, summary_only: true });
      if (!Object.values(sample).some(Number.isFinite)) throw new Error("未读到有效的资源数据。");
      reading = {
        status: "online", sample, sampledAt: Date.now(),
        history: {
          cpu: keepHistory(history.cpu, sample.cpu_percent),
          memory: keepHistory(history.memory, ratio(sample.mem_used_mb, sample.mem_total_mb)),
          disk: keepHistory(history.disk, ratio(sample.disk_used_gb, sample.disk_total_gb)),
        },
      };
    } catch (cause) {
      reading = { status: "error", error: describeError(cause), history };
    }
    if (!stopped) readings.set({ ...readings(), [id]: reading });
  }

  async function sampleAll() {
    if (stopped || sampling() || !online()) return;
    sampling.set(true);
    const targets = hosts().filter(hostReady);
    let index = 0;
    async function next() {
      while (!stopped && online() && index < targets.length) {
        await sampleHost(targets[index++].id);
      }
    }
    try {
      await Promise.all(Array.from({ length: Math.min(4, targets.length) }, next));
      if (!stopped) lastPoll.set(Date.now());
    } finally {
      if (!stopped) sampling.set(false);
    }
  }
  void sampleAll();
  const timer = setInterval(() => { void sampleAll(); }, 15_000);
  cleanup(() => { stopped = true; clearInterval(timer); });

  return <Panel title="服务器监控" wide>
    <View class="flex-row flex-wrap items-center gap-3">
      <Text class="flex-1 text-xs" style={{ color: theme().textMuted }}>{online() ? "每 15 秒采样一次" : "后台连接中断，已暂停采样"}</Text>
      <View class="flex-row items-center gap-2">
        <If when={!!lastPoll()}><Text class="text-[11px]" style={{ color: theme().textMuted }}>更新于 {new Date(lastPoll()!).toLocaleTimeString()}</Text></If>
        <Action small accent label={sampling() ? "采样中…" : "立即刷新"} icon="refresh" disabled={sampling() || !online()} onPress={() => void sampleAll()} />
      </View>
    </View>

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
        <View class="min-w-[300px] flex-1"><MonitorCard host={host()} reading={readings()[host().id]} /></View>}
      </Each>
    </View>
  </Panel>;
}
