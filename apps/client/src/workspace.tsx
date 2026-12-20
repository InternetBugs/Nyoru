import { Scroll, Text, View, effect, signal } from "nsh";
import { Button, Input } from "nsh/base";
import { NyoruClient, describeError, RpcError } from "./client";
import {
  controllerLabel,
  hostTarget,
  sessionLabel,
  type Frame,
  type HostSummary,
  type Identity,
  type SessionSummary,
  type Workspace,
} from "./model";
import { TerminalPane } from "./terminal";
import { activeSession, frame, selected, workspace } from "./session-state";

const client = new NyoruClient();
const identity = signal<Identity | null>(null);
const error = signal("");
const busy = signal(false);
const status = signal("准备连接本地后台");
const handoffOpen = signal(false);
const handoffTo = signal("");
const handoffNote = signal("");

let refreshPromise: Promise<void> | undefined;
let bootstrapPromise: Promise<void> | undefined;

function selectedSession() {
  const id = selected();
  return workspace().sessions.find((item) => item.session_id === id) ?? null;
}

function replaceSession(next: SessionSummary) {
  const exists = workspace().sessions.some((item) => item.session_id === next.session_id);
  const sessions = exists
    ? workspace().sessions.map((item) => (item.session_id === next.session_id ? next : item))
    : [next, ...workspace().sessions];
  workspace.set({ ...workspace(), sessions });
}

async function refresh() {
  if (refreshPromise) return refreshPromise;
  refreshPromise = (async () => {
    const next = await client.call<Workspace>("prepare");
    workspace.set({ hosts: next.hosts ?? [], sessions: next.sessions ?? [] });
    const current = selected();
    if (current && !next.sessions.some((item) => item.session_id === current)) {
      selected.set(null);
      frame.set(null);
    }
    status.set("后台在线");
  })().finally(() => {
    refreshPromise = undefined;
  });
  return refreshPromise;
}

async function bootstrap() {
  if (identity()) return;
  if (bootstrapPromise) return bootstrapPromise;
  busy.set(true);
  error.set("");
  bootstrapPromise = (async () => {
    try {
      await client.start();
      identity.set(await client.rpc<Identity>("whoami"));
      await refresh();
    } catch (cause) {
      status.set("后台未连接");
      error.set(describeError(cause));
    } finally {
      busy.set(false);
      bootstrapPromise = undefined;
    }
  })();
  return bootstrapPromise;
}

async function observe(id: string, after?: number) {
  try {
    const args = after === undefined ? { session_id: id } : { session_id: id, after };
    const next = await client.call<Frame>("observe", args);
    if (selected() !== id) return;
    frame.set(next);
    replaceSession(next);
    error.set("");
    status.set("实时观察");
  } catch (cause) {
    if (selected() === id) error.set(describeError(cause));
  }
}

async function heartbeat(id: string) {
  const current = selectedSession();
  if (!current?.can_write || current.session_id !== id) return;
  try {
    replaceSession(await client.call<SessionSummary>("heartbeat", { session_id: id, epoch: current.epoch }));
  } catch (cause) {
    if (selected() === id) error.set(describeError(cause));
  }
}

async function openHost(host: HostSummary) {
  busy.set(true);
  error.set("");
  try {
    if (!host.can_open) throw new Error(host.unlocked ? "当前身份不能打开这台主机。" : "请先解锁这台主机的凭据。");
    const next = await client.call<SessionSummary>("open", { host_id: host.id, cols: 100, rows: 30 });
    replaceSession(next);
    selected.set(next.session_id);
    frame.set(null);
    await observe(next.session_id);
  } catch (cause) {
    error.set(describeError(cause));
  } finally {
    busy.set(false);
  }
}

async function openLocal(shell: string) {
  busy.set(true);
  error.set("");
  try {
    const next = await client.call<SessionSummary>("local_open", { shell, cols: 100, rows: 30 });
    replaceSession(next);
    selected.set(next.session_id);
    frame.set(null);
    await observe(next.session_id);
  } catch (cause) {
    error.set(describeError(cause));
  } finally {
    busy.set(false);
  }
}

async function sessionAction(op: "claim" | "accept" | "takeover" | "close") {
  const current = selectedSession();
  if (!current) return;
  busy.set(true);
  error.set("");
  try {
    const args: Record<string, unknown> = { session_id: current.session_id, epoch: current.epoch };
    if (op === "accept") args.seq = frame()?.seq ?? current.seq;
    const next = await client.call<SessionSummary>(op, args);
    replaceSession(next);
    if (op === "close") {
      frame.set(null);
      status.set("会话已断开");
    } else {
      await observe(current.session_id);
    }
  } catch (cause) {
    error.set(describeError(cause));
  } finally {
    busy.set(false);
  }
}

async function submitHandoff() {
  const current = selectedSession();
  const to = handoffTo().trim();
  if (!current || !to) {
    error.set("请填写接收者身份。可以使用 Agent ID，例如 codex 或 muse。");
    return;
  }
  busy.set(true);
  error.set("");
  try {
    const next = await client.call<SessionSummary>("handoff", {
      session_id: current.session_id,
      epoch: current.epoch,
      to,
      note: handoffNote().trim(),
    });
    replaceSession(next);
    handoffOpen.set(false);
    handoffTo.set("");
    handoffNote.set("");
    await observe(current.session_id);
  } catch (cause) {
    error.set(describeError(cause));
  } finally {
    busy.set(false);
  }
}

function beginHandoff() {
  handoffTo.set("");
  handoffNote.set("");
  handoffOpen.set(true);
  status.set("准备交接");
}

async function sendInput(data: string) {
  const current = selectedSession();
  if (!current?.can_write) return;
  busy.set(true);
  error.set("");
  try {
    const next = await client.call<SessionSummary>("input", {
      session_id: current.session_id,
      epoch: current.epoch,
      data,
    });
    replaceSession(next);
    await observe(current.session_id, frame()?.seq);
  } catch (cause) {
    error.set(describeError(cause));
  } finally {
    busy.set(false);
  }
}

async function resize(cols: number, rows: number) {
  const current = selectedSession();
  if (!current?.can_write || (current.cols === cols && current.rows === rows)) return;
  try {
    const next = await client.call<SessionSummary>("resize", {
      session_id: current.session_id,
      epoch: current.epoch,
      cols,
      rows,
    });
    replaceSession(next);
    await observe(current.session_id, frame()?.seq);
  } catch (cause) {
    if (cause instanceof RpcError && cause.code === "RESULT_UNKNOWN") error.set(describeError(cause));
  }
}

effect(() => {
  const id = selected();
  const timer = id ? setInterval(() => void observe(id, frame()?.seq), 850) : undefined;
  const leaseTimer = id ? setInterval(() => void heartbeat(id), 10_000) : undefined;
  return () => {
    if (timer !== undefined) clearInterval(timer);
    if (leaseTimer !== undefined) clearInterval(leaseTimer);
  };
});

function selectSession(id: string) {
  selected.set(id);
  frame.set(null);
  void observe(id);
}

function HostRow(props: { key?: string; host: HostSummary; onOpen: () => void }) {
  const host = props.host;
  return (
    <Button class="mb-2 w-full flex-col items-start rounded border border-transparent bg-[#151d27] px-3 py-2" onPress={props.onOpen} disabled={!host.can_open}>
      <Text class="text-sm font-semibold text-[#e9eef8]">{host.name}</Text>
      <Text class="mt-1 text-xs text-[#8997ab]">{hostTarget(host)}</Text>
      <Text class="mt-1 text-xs text-[#85e5cb]">{host.unlocked ? "凭据已解锁" : "凭据已锁定"}</Text>
    </Button>
  );
}

function SessionRow(props: { key?: string; session: SessionSummary; active: boolean; onOpen: () => void }) {
  return (
    <Button class={props.active ? "mb-2 w-full flex-col items-start rounded border border-[#8b7bd1] bg-[#292344] px-3 py-2" : "mb-2 w-full flex-col items-start rounded border border-transparent bg-[#151d27] px-3 py-2"} onPress={props.onOpen}>
      <Text class="text-sm font-semibold text-[#e9eef8]">{props.session.name}</Text>
      <Text class="mt-1 text-xs text-[#8997ab]">{sessionLabel(props.session, identity() ?? undefined)}</Text>
    </Button>
  );
}

function Sidebar() {
  return (
    <View class="w-72 border-r border-[#27303b] bg-[#111820]">
      <Scroll class="flex-1 p-3">
        <Text class="mb-3 text-xs font-semibold text-[#93a0b4]">工作区</Text>
        <View class="mb-5 rounded border border-[#304050] bg-[#1a2632] p-3">
          <Text class="text-sm font-semibold text-[#edf2ff]">本机工作区</Text>
          <Text class="mt-1 text-xs text-[#8b99ac]">后台独立运行，窗口关闭不会结束会话</Text>
        </View>
        <Text class="mb-2 text-xs font-semibold text-[#93a0b4]">本地终端</Text>
        <View class="mb-5 gap-2">
          <Button class="w-full rounded bg-[#c3b4ff] px-3 py-2 text-[#161323]" onPress={() => void openLocal("powershell")} disabled={busy()}><Text>PowerShell</Text></Button>
          <View class="flex-row gap-2">
            <Button class="flex-1 rounded bg-[#1a2632] px-2 py-2" onPress={() => void openLocal("wsl")} disabled={busy()}><Text>WSL</Text></Button>
            <Button class="flex-1 rounded bg-[#1a2632] px-2 py-2" onPress={() => void openLocal("default")} disabled={busy()}><Text>默认 Shell</Text></Button>
          </View>
        </View>
        <Text class="mb-2 text-xs font-semibold text-[#93a0b4]">活动会话 · {workspace().sessions.length}</Text>
        <Each of={workspace().sessions}>{(session) => <SessionRow session={session()} active={selected() === session().session_id} onOpen={() => selectSession(session().session_id)} />}</Each>
        <If when={workspace().sessions.length === 0}><Text class="mb-5 text-xs text-[#7e8b9f]">还没有打开的会话</Text></If>
        <Text class="mb-2 text-xs font-semibold text-[#93a0b4]">主机 · {workspace().hosts.length}</Text>
        <Each of={workspace().hosts}>{(host) => <HostRow host={host()} onOpen={() => void openHost(host())} />}</Each>
        <If when={workspace().hosts.length === 0}><Text class="text-xs text-[#7e8b9f]">还没有主机资料</Text></If>
      </Scroll>
    </View>
  );
}

function Inspector() {
  return (
    <View class="w-64 border-l border-[#27303b] bg-[#111820] p-4">
      <Text class="mb-4 text-xs font-semibold text-[#93a0b4]">会话信息</Text>
      {workspace().sessions.find((item) => item.session_id === selected()) ? <View>
        <Text class="text-base font-semibold text-[#edf2ff]">{workspace().sessions.find((item) => item.session_id === selected())!.name}</Text>
        <Text class="mt-2 text-xs text-[#8b99ac]">状态</Text>
        <Text class="mt-1 text-sm text-[#85e5cb]">{sessionLabel(workspace().sessions.find((item) => item.session_id === selected())!, identity() ?? undefined)}</Text>
        <Text class="mt-4 text-xs text-[#8b99ac]">控制者</Text>
        <Text class="mt-1 text-sm text-[#d6deed]">{controllerLabel(workspace().sessions.find((item) => item.session_id === selected())!, identity() ?? undefined)}</Text>
        <Text class="mt-4 text-xs text-[#8b99ac]">画面序列</Text>
        <Text class="mt-1 text-sm text-[#d6deed]">{frame()?.seq ?? workspace().sessions.find((item) => item.session_id === selected())!.seq}</Text>
        <Text class="mt-4 text-xs text-[#8b99ac]">终端尺寸</Text>
        <Text class="mt-1 text-sm text-[#d6deed]">{frame()?.cols ?? workspace().sessions.find((item) => item.session_id === selected())!.cols ?? 0} × {frame()?.rows ?? workspace().sessions.find((item) => item.session_id === selected())!.rows ?? 0}</Text>
        {workspace().sessions.find((item) => item.session_id === selected())!.note && <Text class="mt-4 rounded bg-[#1a2632] p-3 text-xs text-[#c5cfdf]">{workspace().sessions.find((item) => item.session_id === selected())!.note}</Text>}
      </View> : <Text class="text-sm leading-6 text-[#7e8b9f]">选择左侧的主机或会话，这里会显示控制权、画面序列和交接说明。</Text>}
    </View>
  );
}

function SessionToolbar() {
  return (
    <View class="h-12 shrink-0 flex-row items-center gap-2 border-b border-[#27303b] bg-[#121b24] px-4" accessibilityDescription={activeSession()?.session_id ?? "empty-toolbar"}>
      <If when={!!activeSession()}>
        <View class="flex-row flex-wrap items-center gap-2">
        <Text class="mr-2 text-xs text-[#93a0b4]">{sessionLabel(activeSession()!, identity() ?? undefined)}</Text>
        <If when={!!activeSession()?.recipient && !activeSession()?.claimed_by}><Button onPress={() => void sessionAction("claim")} disabled={busy()}><Text>领取任务</Text></Button></If>
        <If when={!!activeSession()?.claimed_by && !activeSession()?.can_write}><Button onPress={() => void sessionAction("accept")} disabled={busy()}><Text>确认接手</Text></Button></If>
        <If when={!activeSession()?.can_write && !!identity()?.owner}><Button onPress={() => void sessionAction("takeover")} disabled={busy()}><Text>接管终端</Text></Button></If>
        <If when={!!activeSession()?.can_write && !activeSession()?.private}><Button testID="handoff" class="rounded bg-[#253245] px-3 py-1" onPress={beginHandoff}><Text>交接</Text></Button></If>
        <If when={!!activeSession()?.can_write && activeSession()?.status === "live"}><Button class="bg-[#412733] text-[#ffb6c1]" onPress={() => void sessionAction("close")} disabled={busy()}><Text>断开 SSH</Text></Button></If>
        </View>
      </If>
    </View>
  );
}

function HandoffDialog() {
  return (
    <If when={handoffOpen()}>
      <View class="absolute inset-0 items-center justify-center bg-[#00000099] p-6" accessibilityDescription="handoff-dialog">
        <View class="w-[480px] max-w-full rounded border border-[#3b4b5d] bg-[#17222d] p-5">
          <Text class="text-lg font-semibold text-[#edf2ff]">交接当前终端</Text>
          <Text class="mt-2 text-sm leading-6 text-[#aab8c9]">接收者会先看到最新画面，再确认接手。交接前你仍然拥有输入权。</Text>
          <Input value={handoffTo()} onChange={(event) => handoffTo.set(event.value)} class="mt-4 rounded border border-[#435466] bg-[#0c121a] px-3 py-2 text-sm text-[#edf2ff]" placeholder="接收者 Agent ID，例如 codex" />
          <Input value={handoffNote()} onChange={(event) => handoffNote.set(event.value)} class="mt-3 rounded border border-[#435466] bg-[#0c121a] px-3 py-2 text-sm text-[#edf2ff]" placeholder="交接说明，可选" />
          <View class="mt-4 flex-row justify-end gap-2">
            <Button onPress={() => handoffOpen.set(false)} disabled={busy()}><Text>取消</Text></Button>
            <Button class="bg-[#c3b4ff] text-[#161323]" onPress={() => void submitHandoff()} disabled={busy() || !handoffTo().trim()}><Text>发起交接</Text></Button>
          </View>
        </View>
      </View>
    </If>
  );
}

export function WorkspaceShell() {
  void bootstrap();
  const selectedId = selected();
  const observedSeq = frame()?.seq ?? 0;
  return (
    <View class="flex-1 bg-[#0d131b] text-[#edf2ff]" accessibilityDescription={`${selectedId ?? "none"}:${observedSeq}`}>
      <View class="h-12 flex-row items-center border-b border-[#27303b] bg-[#121a23] px-4">
        <Text class="text-base font-semibold text-[#edf2ff]">Nyoru</Text>
        <Text class="ml-3 text-xs text-[#8795a8]">Native Shell 工作区</Text>
        <View class="flex-1" />
        <View class="mr-3 h-2 w-2 rounded-full bg-[#85e5cb]" />
        <Text class="text-xs text-[#85e5cb]">{status()}</Text>
      </View>
      {error() && <View class="border-b border-[#633a45] bg-[#2a1c24] px-4 py-2"><Text class="text-sm text-[#ffb6c1]">{error()}</Text></View>}
      <View class="flex-1 flex-row">
        <Sidebar />
        <View class="flex-1 bg-[#090d13]" accessibilityDescription={`${selected() ?? "none"}:${frame()?.seq ?? 0}`}>
          <SessionToolbar />
          <TerminalPane busy={busy()} onCommand={(value) => void sendInput(value)} onResize={(cols, rows) => void resize(cols, rows)} />
        </View>
        <Inspector />
      </View>
      <HandoffDialog />
    </View>
  );
}

