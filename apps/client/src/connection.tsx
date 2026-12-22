import { Scroll, Text, View, cleanup, effect, keymap, signal, windowSize } from "nsh";
import { localCall } from "./client";
import {
  busy, canQuery, dismiss, error, initialTarget, openHost, queryResult, showPanel, workspace,
  type ConnectionAttempt,
} from "./session-state";
import { hostTileIndex, islandStyle, radii, surfaceCardStyle, theme } from "./theme";
import { Action, Icon, StatusDot } from "./ui";

const stages = {
  jump: { text: "正在连接跳板主机", width: "22%" },
  handshake: { text: "正在连接服务器并核对指纹", width: "40%" },
  authenticate: { text: "正在验证登录身份", width: "68%" },
  terminal: { text: "正在打开远程终端", width: "90%" },
} as const;
type Entry = { step: keyof typeof stages; ms: number; hop?: number };

function label(entry: Entry) {
  return stages[entry.step].text + (entry.hop ? " " + entry.hop : "");
}

export function ConnectionView(p: { attempt: ConnectionAttempt }) {
  const host = p.attempt.host;
  const address = host.host?.includes(":") ? "[" + host.host + "]" : host.host;
  const endpoint = address ? "SSH " + address + ":" + (host.port ?? 22) : "SSH";
  const expanded = signal(false);
  const entries = signal<Entry[]>([]);
  const last = () => entries()[entries().length - 1];
  const failure = () => p.attempt.failure;
  const current = () => workspace().hosts.find(h => h.id === host.id);
  const unknown = () => failure()?.code === "RESULT_UNKNOWN" || failure()?.code === "INVALID_REPLY";
  const lineColor = () => failure() ? theme().danger : theme().accent;
  const elapsed = signal(0);
  const duration = () => {
    const ms = failure()?.elapsed ?? elapsed();
    return ms < 1000 ? ms + " ms" : (ms / 1000).toFixed(1) + " 秒";
  };
  let reading = false;
  let refreshAfterRead = false;
  let disposed = false;
  async function readLog() {
    if (disposed) return;
    if (reading) { refreshAfterRead = true; return; }
    reading = true;
    try {
      const log = await localCall<Entry[]>("connection_log", { connection_id: p.attempt.id });
      if (!disposed && Array.isArray(log)) entries.set(log.filter(e => e && Object.hasOwn(stages, e.step)));
    } catch { /* Older Workers can still finish the original open request. */ }
    finally {
      reading = false;
      if (refreshAfterRead) {
        refreshAfterRead = false;
        void readLog();
      }
    }
  }
  const timer = setInterval(() => {
    elapsed.set(Date.now() - p.attempt.started);
    void readLog();
  }, 300);
  effect(() => {
    if (failure()) {
      clearInterval(timer);
      void readLog();
    }
  });
  cleanup(() => { disposed = true; clearInterval(timer); });
  keymap.bind("escape", () => { if (failure() && !busy()) dismiss(); }, { when: "always", overFocused: true });
  function retry() {
    if (busy() || unknown()) return;
    const saved = current();
    dismiss();
    if (saved) openHost(saved, true);
  }
  function edit() {
    if (busy()) return;
    dismiss();
    if (host.id) showPanel("host", host.id);
    else if (host.host) {
      initialTarget.set({ host: host.host, port: host.port ?? 22, username: host.username ?? "" });
      showPanel("retry-quick");
    }
  }
  const idx = hostTileIndex(host.id || host.name);
  return <View class="min-w-0 flex-1 overflow-hidden" style={islandStyle()}>
    <Scroll testID="ssh-connection" class="min-h-0 flex-1">
      <View class="items-center px-6 pb-8" style={{ paddingTop: Math.max(40, Math.floor(windowSize().height * 0.14)) }}>
        <View class="w-full gap-6 p-6" style={{ maxWidth: 580, ...surfaceCardStyle({ radius: radii.island }) }}>
          <View class="flex-row items-center gap-3.5">
            <View
              class="h-12 w-12 shrink-0 items-center justify-center"
              style={{
                backgroundColor: theme().hostTiles[idx],
                backgroundImage: theme().hostTileGradients[idx],
                borderRadius: radii.card,
                borderCurve: "continuous",
              }}
            >
              <Icon name="host" size={24} color="#FFFFFF" />
            </View>
            <View class="min-w-0 flex-1 gap-1">
              <Text class="text-lg font-semibold" style={{ color: theme().textPrimary, numberOfLines: 1 }}>{host.name}</Text>
              <Text class="text-sm" style={{ color: theme().textSecondary, numberOfLines: 1 }}>{endpoint}</Text>
            </View>
            <Action small label={expanded() ? "收起日志" : "显示日志"} onPress={() => expanded.set(!expanded())} />
          </View>
          <View class="gap-3">
            <View class="flex-row items-center gap-2">
              <View class="h-9 w-9 items-center justify-center rounded-full" style={{ backgroundColor: lineColor() }}>
                <Icon name="plug" color={theme().accentText} size={17} />
              </View>
              <View class="h-1.5 flex-1 overflow-hidden rounded-full" style={{ backgroundColor: theme().bgInput }}>
                <View class="h-1.5 rounded-full motion-safe:transition motion-safe:duration-200"
                  style={{ backgroundColor: lineColor(), width: last() ? stages[last().step].width : "10%" }} />
              </View>
              <View class="h-9 w-9 items-center justify-center rounded-full" style={{ backgroundColor: theme().bgSurfaceActive }}>
                <Icon name="terminal" color={theme().textPrimary} size={18} />
              </View>
            </View>
            <View class="flex-row items-center gap-2">
              <If when={!failure()}><StatusDot size={6} color={theme().accent} pulse="slow" /></If>
              <Text class="min-w-0 flex-1 text-sm" style={{ color: failure() ? theme().danger : theme().textPrimary }}>
                {failure()?.message ?? (last() ? label(last()) : p.attempt.answering ? "正在提交交互验证" : "正在准备 SSH 连接")}
              </Text>
              <Text class="text-xs" style={{ color: theme().textMuted }}>{duration()}</Text>
            </View>
          </View>
          <If when={expanded()}>
            <View
              selectable
              class="gap-2 border p-4"
              style={{
                backgroundColor: theme().bgInput,
                borderColor: theme().borderSubtle,
                borderRadius: radii.card,
                borderCurve: "continuous",
              }}
            >
              <Text class="text-xs" style={{ color: theme().textSecondary }}>{p.attempt.answering ? "提交交互验证" : "发起 SSH 连接"}</Text>
              <Each of={entries()}>{entry => <Text class="text-xs" style={{ color: theme().textSecondary }}>
                {"+" + entry().ms + " ms    " + label(entry())}
              </Text>}</Each>
              <If when={!!failure()}><Text class="text-xs" style={{ color: theme().danger }}>{failure()?.code}</Text></If>
            </View>
          </If>
          <If when={!!failure()}>
            <If when={unknown() && error() !== failure()?.message}><Text class="text-sm" style={{ color: theme().amber }}>{error()}</Text></If>
            <View class="flex-row flex-wrap justify-end gap-2">
              <Action label="返回" disabled={busy()} onPress={dismiss} />
              <If when={unknown() && canQuery()}><Action accent label="查询回执" onPress={() => void queryResult()} /></If>
              <If when={!unknown() && (!!current() || !host.id)}>
                <Action label={host.id ? "编辑主机" : "修改连接"} disabled={busy()} onPress={edit} />
              </If>
              <If when={!unknown() && !!current() && failure()?.code !== "FINGERPRINT_CHANGED"}>
                <Action accent label="重新连接" disabled={busy()} onPress={retry} />
              </If>
            </View>
          </If>
        </View>
      </View>
    </Scroll>
  </View>;
}
