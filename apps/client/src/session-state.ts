import { Nyoru } from "nyoru-native";
import { Storage, batch, computed, signal } from "nsh";
import { call, client, currentRoute, describeError, localCall, peerRpc, setRoute, RpcError, type Rpc } from "./client";
import type { HostSummary, Identity, SessionSummary, Workspace } from "./model";
import { SessionStream, type Control } from "./session-stream";
import { pollInbox, setupAlerts } from "./alerts";
import { loadSettings, refreshPreferences, setPreference } from "./settings";
import { parseTarget, type SshTarget } from "./ssh-target";

export const identity = signal<Identity | null>(null);
export const workspace = signal<Workspace>({ hosts: [], sessions: [] });
export const selected = signal<string | null>(null);
export const viewingHome = signal(false);
export const tabs = signal<string[]>([]);
export const panes = signal<string[]>([]);
export const inspector = signal(false);
export const sidebar = signal(true);
export const focused = signal(false);
export const busy = signal(false);
export const error = signal("");
export const online = signal(false);
export const peer = signal(false);
export const peerName = signal("");
export const incomingInvitation = signal("");
export const preferredExecutors = signal<Record<string, string>>({});
export const modal = signal("");
export const panelHost = signal("");
export const initialTarget = signal<SshTarget | undefined>(undefined);
export const streams = signal<SessionStream[]>([]);
export const paneMaximized = signal<string | null>(null);
export const sessionTitles = signal<Record<string, string>>({});
export const paletteOpen = signal(false);
export type AuthChallenge = {
  challenge_id: string;
  name: string;
  instructions: string;
  prompts: { prompt: string; echo: boolean }[];
};
export const pendingChallenge = signal<AuthChallenge | null>(null);
export type ConnectionAttempt = {
  id: string;
  host: HostSummary;
  answering: boolean;
  started: number;
  failure?: { code: string; message: string; elapsed: number };
};
export const connection = signal<ConnectionAttempt | null>(null);
export const activeSession = computed(() => session(selected()));
export const activeStream = computed(() => streams().find(s => s.id === selected()));
export const activeFrame = computed(() => activeStream()?.frame());
let storageKey = "";
let deviceScope = "local";
let savedLayout: { tabs: string[]; panes: string[]; selected: string | null; key: string } | undefined;
let revision = 0;
let refreshing: Promise<void> | undefined;
let lostRequest: string | undefined;
export const canQuery = signal(false);

export function session(id: string | null) {
  return workspace().sessions.find(s => s.session_id === id) ?? null;
}

export function report(cause: unknown) {
  if (cause instanceof RpcError && cause.code === "RESULT_UNKNOWN" && cause.requestId && !cause.requestId.includes("/")) {
    lostRequest = cause.requestId;
    canQuery.set(true);
  }
  error.set(describeError(cause));
}

export async function queryResult() {
  if (!lostRequest) return;
  const request = lostRequest;
  try {
    const result = await call<{ op: string; status: string }>("operation", { id: request });
    if (request !== lostRequest) return;
    error.set(result.op + " · " + (result.status === "RECORDED" ? "后台已记录" : result.status));
  } catch (cause) { if (request === lostRequest) report(cause); }
}

export function clearError() {
  error.set("");
  canQuery.set(false);
  lostRequest = undefined;
}

export function updateSession(next: SessionSummary) {
  const current = session(next.session_id);
  if (current && (next.epoch < current.epoch || (next.epoch === current.epoch && next.seq < current.seq))) return;
  if (current && JSON.stringify(current) === JSON.stringify(next)) return;
  const sessions = current ? workspace().sessions.map(s => s === current ? next : s) : [next, ...workspace().sessions];
  workspace.set({ ...workspace(), sessions });
}

function layout(ids: string[], visible: string[], active: string | null) {
  const allowed = [...new Set(ids.filter(id => !!session(id)))];
  const shown = [...new Set(visible.filter(id => allowed.includes(id)))].slice(0, 2);
  if (!shown.length && allowed.length) shown.push(allowed[allowed.length - 1]);
  const next = active && shown.includes(active) ? active : shown[0] ?? null;
  if (next !== selected()) activeStream()?.invalidate();
  const old = streams();
  for (const stream of old) if (!shown.includes(stream.id)) stream.stop();
  const live = shown.map(id => old.find(stream => stream.id === id) ?? new SessionStream(id, currentRoute(), updateSession, deviceScope));
  batch(() => {
    tabs.set(allowed);
    panes.set(shown);
    selected.set(next);
    streams.set(live);
    if (!next) focused.set(false);
  });
  for (const stream of live) if (!old.includes(stream)) stream.start();
  if (storageKey) void Storage.setItem(storageKey, JSON.stringify({ tabs: allowed, panes: shown, active: next })).catch(report);
}

export function selectSession(id: string) {
  if (!session(id)) return;
  viewingHome.set(false);
  if (id === selected()) return;
  const next = panes().includes(id) ? panes() : panes().length === 2 ? panes().map(p => p === selected() ? id : p) : [id];
  layout([...tabs(), id], next, id);
}

export function closeTab(id: string) {
  layout(tabs().filter(t => t !== id), panes().filter(p => p !== id), selected());
}

export function split() {
  const id = selected();
  if (!id) return;
  paneMaximized.set(null);
  if (panes().length > 1) { layout(tabs(), [id], id); return; }
  const other = tabs().find(t => t !== id) ?? workspace().sessions.find(s => s.session_id !== id)?.session_id;
  if (other) layout([...tabs(), other], [id, other], id);
}

export function setSessionTitle(id: string, title: string) {
  const clean = title.trim();
  if (!clean || sessionTitles()[id] === clean) return;
  sessionTitles.set({ ...sessionTitles(), [id]: clean });
}

export function togglePaneMaximize(id: string) {
  paneMaximized.set(paneMaximized() === id ? null : id);
}

export function showPanel(name: string, host = activeSession()?.host_id ?? "") {
  if (busy() || (peer() && !["handoff", "disconnect", "memory", "host-sessions"].includes(name))) return;
  if (!canQuery()) clearError();
  for (const stream of streams()) stream.invalidate();
  panelHost.set(host);
  modal.set(name);
}

export function dismiss() {
  modal.set("");
  connection.set(null);
  pendingChallenge.set(null);
  initialTarget.set(undefined);
  if (!canQuery()) clearError();
}

type HostEndpoint = { host: string; port: number; jump: string[] };

function sameEndpoint(profile: HostSummary, target: HostEndpoint) {
  const jump = profile.jump ?? [];
  return profile.host?.toLowerCase() === target.host.toLowerCase() && (profile.port ?? 22) === target.port &&
    jump.length === target.jump.length && jump.every((id, i) => id === target.jump[i]);
}

export async function probeFingerprint(target: HostEndpoint) {
  const { fingerprint } = await call<{ fingerprint: string }>("probe", target);
  if (!fingerprint) throw new Error("无法获取主机指纹。");

  function check(records: string[], source: string) {
    if (!Array.isArray(records)) throw new Error("无法读取已保存的服务器指纹。");
    if (!records.length || records.includes(fingerprint)) return;
    const address = target.host.includes(":") ? "[" + target.host + "]" : target.host;
    throw new RpcError("FINGERPRINT_CHANGED", address + ":" + target.port + " 的指纹与" + source + "不一致，已停止登录。");
  }
  // 同一地址和跳板链上的不同登录账号共用服务器身份。
  const saved = workspace().hosts.filter(h => h.fingerprint && sameEndpoint(h, target));
  check(saved.map(h => h.fingerprint!), " Nyoru 保存的记录");
  if (!peer() && identity()?.local && !identity()?.demo) {
    const { fingerprints } = await call<{ fingerprints: string[] }>("system_known_hosts", {
      host: target.host, port: target.port,
    });
    check(fingerprints, "本机 known_hosts 记录");
  }
  return fingerprint;
}

export function connectSsh(raw = "") {
  if (busy() || peer() || !online() || modal() || identity()?.demo) return;
  const target = parseTarget(raw);
  if (raw.trim() && !target) {
    report(new Error("请填写主机地址或 用户名@主机:端口。IPv6 地址请加方括号，密码请在登录时填写。"));
    return;
  }
  if (target?.username) {
    const endpoint = { ...target, jump: [] };
    const matches = workspace().hosts.filter(h => h.username === target.username && sameEndpoint(h, endpoint));
    if (matches.length === 1) { openHost(matches[0]); return; }
  }
  initialTarget.set(target);
  showPanel("new-host");
}

export function addHost() {
  if (busy() || peer() || !online() || modal() || identity()?.demo) return;
  initialTarget.set(undefined);
  showPanel("add-host");
}

// Older Workers can still list local sessions. Never attach to or close them.
const sshOnly = (s: SessionSummary) => s.kind === "ssh";

async function loadList() {
  const ticket = revision;
  const rpc = currentRoute();
  const [hosts, sessions] = await Promise.all([rpc<HostSummary[]>("hosts"), rpc<SessionSummary[]>("sessions")])
    .catch(cause => { if (ticket === revision) throw cause; return [[], []] as [HostSummary[], SessionSummary[]]; });
  if (ticket !== revision) return;
  const fresh = sessions.filter(sshOnly).map(item => {
    const prior = session(item.session_id);
    if (prior && (prior.epoch > item.epoch || (prior.epoch === item.epoch && prior.seq > item.seq))) return prior;
    streams().find(s => s.id === item.session_id)?.sync(item);
    return item;
  });
  workspace.set({ hosts, sessions: fresh });
  if (tabs().some(id => !session(id))) layout(tabs(), panes(), selected());
  online.set(true);
  if (!peer() && identity()?.local && !identity()?.demo && storageKey) void refreshPreferences().catch(report);
  if (!peer() && identity()?.local) void pollInbox(fresh, identity()!).catch(cause => { if (!peer()) report(cause); });
}

export async function refresh(afterWrite = false) {
  // 保存前发出的列表查询可能还没有新主机，等它结束后再读一次。
  if (afterWrite && refreshing) await refreshing.catch(() => {});
  if (!refreshing) refreshing = loadList().finally(() => { refreshing = undefined; });
  return refreshing;
}

export async function run(work: () => Promise<void>) {
  if (busy()) return false;
  busy.set(true);
  if (!canQuery()) clearError();
  try { await work(); return true; }
  catch (cause) {
    report(cause);
    if (cause instanceof RpcError && cause.code === "FINGERPRINT_CHANGED") modal.set("fingerprint-changed");
    return false;
  }
  finally { busy.set(false); }
}

export async function bootstrap() {
  await run(async () => {
    const home = await client.start();
    identity.set(await call<Identity>("whoami"));
    await refresh();
    if (peer() || storageKey) return;
    storageKey = "layout.v1." + home;
    const preferred = await Storage.getItem("executors." + storageKey);
    if (preferred) {
      try { preferredExecutors.set(JSON.parse(preferred)); } catch { preferredExecutors.set({}); }
    }
    if (identity()?.local) {
      await loadSettings(home);
      if (!identity()?.demo) {
        await refreshPreferences().catch(report);
        const link = await Nyoru.invitation();
        if (link) {
          incomingInvitation.set(link);
          modal.set("devices");
        }
      }
    }
    await setupAlerts(home);
    const saved = await Storage.getItem(storageKey);
    if (saved && !tabs().length) {
      try {
        const state = JSON.parse(saved);
        if (Array.isArray(state?.tabs) && Array.isArray(state?.panes)) layout(state.tabs, state.panes, state.active);
      } catch { /* A malformed layout never starts a command or a connection. */ }
    }
  });
}

export async function switchDevice(remote?: Rpc, device?: string, name = "", requiredHost?: string) {
  if (!!remote === peer()) return;
  const rpc = remote ?? localCall;
  const me = await rpc<Identity>("whoami");
  if (remote && (!device || me.device !== device || !me.id.startsWith("circle@") || !me.owner || me.local)) throw new Error("无法确认执行设备身份。");
  const hosts = await rpc<HostSummary[]>("hosts");
  if (requiredHost && !hosts.find(host => host.id === requiredHost)?.unlocked) {
    throw new Error("请先在执行设备上同步主机并完成首次登录。");
  }
  const sessions = await rpc<SessionSummary[]>("sessions");
  revision++;
  if (remote) savedLayout = { tabs: tabs(), panes: panes(), selected: selected(), key: storageKey };
  storageKey = "";
  layout([], [], null);
  clearError();
  setRoute(rpc);
  deviceScope = remote ? device + "/" + me.id : "local";
  batch(() => {
    peer.set(!!remote);
    peerName.set(name);
    identity.set(me);
    workspace.set({ hosts, sessions: sessions.filter(sshOnly) });
    online.set(true);
    dismiss();
  });
  if (!remote && savedLayout) {
    storageKey = savedLayout.key;
    layout(savedLayout.tabs, savedLayout.panes, savedLayout.selected);
    savedLayout = undefined;
  }
}

function connectionHost(op: string, args: Record<string, unknown>) {
  if (peer() || !identity()?.local || identity()?.demo) return;
  if (op === "auth_respond") return connection()?.host;
  if (op === "open") return workspace().hosts.find(h => h.id === args.host_id);
  if (op === "quick_open") {
    const host = String(args.host);
    return { id: "", name: host, host, username: String(args.username), port: Number(args.port) };
  }
}

export async function openTerminal(op: "open" | "branch" | "quick_open" | "auth_respond", args: Record<string, unknown>) {
  const host = connectionHost(op, args);
  const attempt = host && { id: crypto.randomUUID(), host, answering: op === "auth_respond", started: Date.now() };
  if (attempt) {
    connection.set(attempt);
    modal.set("connecting");
  }
  let res: SessionSummary | ({ auth_pending: true } & AuthChallenge);
  try {
    if (op === "open" && host?.fingerprint === "") {
      if (!host.host) throw new Error("主机资料已变更，请重新选择主机。");
      const target = { host: host.host, port: host.port ?? 22, jump: host.jump ?? [] };
      const fingerprint = await probeFingerprint(target);
      await call("edit_host", { host_id: host.id, fingerprint, probed_target: target });
      await refresh(true);
    }
    res = await call(op, {
      ...args,
      ...(op === "auth_respond" ? {} : { cols: 100, rows: 30 }),
      ...(attempt ? { connection_id: attempt.id } : {}),
    });
    if (!("auth_pending" in res) && !sshOnly(res)) throw new Error("后台没有返回 SSH 会话，请检查服务版本。");
  } catch (cause) {
    if (attempt) {
      pendingChallenge.set(null);
      const code = cause instanceof RpcError ? cause.code : "INVALID_REPLY";
      connection.set({ ...attempt, failure: { code, message: describeError(cause), elapsed: Date.now() - attempt.started } });
    }
    throw cause;
  }
  if ("auth_pending" in res && res.auth_pending) {
    pendingChallenge.set({
      challenge_id: res.challenge_id,
      name: res.name,
      instructions: res.instructions,
      prompts: res.prompts,
    });
    modal.set("auth-prompt");
    return;
  }
  const next = res as SessionSummary;
  revision++;
  updateSession(next);
  if (next.host_id && !identity()?.demo) void setPreference("recent." + next.host_id, Date.now()).catch(report);
  dismiss();
  selectSession(next.session_id);
}

export function reconnectSession(s: SessionSummary) {
  const host = workspace().hosts.find(h => h.id === s.host_id);
  if (!host) {
    report(new Error("这是临时会话或主机已移除，请重新输入地址连接。"));
    return;
  }
  openHost(host, true);
}

export function hostSessions(hostId: string) {
  return workspace().sessions.filter(s => s.host_id === hostId && s.status === "live")
    .sort((a, b) => (b.created ?? 0) - (a.created ?? 0));
}

export async function useExecutor(host: HostSummary, id: string, remember: boolean) {
  const info = await localCall<{ devices: {id: string; name: string; online: boolean}[] }>("circle_info");
  const target = info.devices.find(d => d.id === id);
  if (id && !target?.online) {
    panelHost.set(host.id);
    modal.set("executor");
    throw new Error("首选执行设备离线，请选择其他设备。");
  }
  if (remember) {
    const next = { ...preferredExecutors(), [host.id]: id };
    await Storage.setItem("executors." + storageKey, JSON.stringify(next));
    preferredExecutors.set(next);
  }
  if (target) {
    await switchDevice(peerRpc(id), id, target.name, host.id);
  } else if (!host.unlocked || host.username === "") {
    panelHost.set(host.id);
    modal.set("unlock");
    return;
  }
  await openTerminal("open", { host_id: host.id });
}

export function openHost(host: HostSummary, force = false) {
  if (busy()) return;
  if (!force) {
    const live = hostSessions(host.id);
    const recent = live.find(s => s.can_write || s.private);
    if (recent) { dismiss(); selectSession(recent.session_id); return; }
    if (live.length) { showPanel("host-sessions", host.id); return; }
  }
  if (peer() && identity()?.role === "observe") { report(new Error("此身份仅允许旁观。")); return; }
  const preferred = preferredExecutors()[host.id];
  if (!peer() && preferred) {
    void run(() => useExecutor(host, preferred, false));
    return;
  }
  if (!host.unlocked || host.username === "") {
    if (peer()) report(new Error("请先在执行设备上解锁凭据。"));
    else showPanel("unlock", host.id);
    return;
  }
  void run(() => openTerminal("open", { host_id: host.id }));
}

export async function control(stream: SessionStream, op: Control, args = {}, epoch = stream.frame()?.epoch) {
  await run(async () => {
    revision++;
    if (!await stream.control(op, args, epoch)) throw new Error("会话状态已变化，请核对最新画面。");
    dismiss();
  });
}
