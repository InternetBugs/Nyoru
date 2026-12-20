import { mount, signal, Text, View } from "nsh";
import { Window } from "nsh/desktop";
import { Button, Input } from "nsh/base";
import { Nyoru } from "nyoru-native";

type Reply = { ok?: boolean; data?: unknown; code?: string; message?: string };
type HostSummary = { id: string; name: string; host?: string; username?: string; port?: number; unlocked?: boolean };
type SessionSummary = { session_id: string; name: string; status: string; host_id?: string; controller?: string; can_write?: boolean };
type Workspace = { hosts: HostSummary[]; sessions: SessionSummary[] };

const query = signal('{"op":"prepare"}');
const reply = signal<Reply | null>(null);
const error = signal("");
const busy = signal(false);
const started = signal(false);
const workspace = signal<Workspace>({ hosts: [], sessions: [] });

async function callDaemon() {
  busy.set(true);
  error.set("");
  try {
    if (!started()) {
      await Nyoru.start();
      started.set(true);
    }
    const value = JSON.parse(query());
    const next = JSON.parse(await Nyoru.rpc(JSON.stringify(value))) as Reply;
    reply.set(next);
    if (value.op === "prepare" && next.ok && next.data && typeof next.data === "object") {
      const data = next.data as Partial<Workspace>;
      workspace.set({ hosts: data.hosts ?? [], sessions: data.sessions ?? [] });
    }
  } catch (cause) {
    error.set(cause instanceof Error ? cause.message : String(cause));
  } finally {
    busy.set(false);
  }
}

function App() {
  return (
    <View class="flex-1 bg-[#0d1117] text-[#edf2ff]">
      <View class="h-11 flex-row items-center border-b border-[#27303b] bg-[#12171e] px-4">
        <Text class="text-base font-semibold text-[#edf2ff]">Nyoru</Text>
        <Text class="ml-3 text-xs text-[#87909f]">Native Shell client</Text>
        <View class="flex-1" />
        <Text class="text-xs text-[#85e5cb]">NSH</Text>
      </View>
      <View class="flex-1 flex-row">
        <View class="w-64 border-r border-[#27303b] bg-[#131921] p-3">
          <Text class="mb-3 text-xs font-semibold uppercase text-[#87909f]">Workspace</Text>
          <View class="rounded bg-[#202b39] px-3 py-2">
            <Text class="text-sm text-[#edf2ff]">Local workspace</Text>
            <Text class="mt-1 text-xs text-[#87909f]">Native desktop client</Text>
          </View>
          <Text class="mt-6 text-xs font-semibold uppercase text-[#87909f]">Sessions</Text>
          <Text class="mt-3 text-sm text-[#87909f]">{workspace().sessions.length} 个会话 · {workspace().hosts.length} 台主机</Text>
          {workspace().sessions.map((session) => (
            <View class="mt-2 rounded bg-[#151b23] px-3 py-2">
              <Text class="text-sm text-[#edf2ff]">{session.name}</Text>
              <Text class="mt-1 text-xs text-[#87909f]">{session.status} · {session.can_write ? "可输入" : "旁观"}</Text>
            </View>
          ))}
          {workspace().hosts.map((host) => (
            <View class="mt-2 rounded bg-[#151b23] px-3 py-2">
              <Text class="text-sm text-[#edf2ff]">{host.name}</Text>
              <Text class="mt-1 text-xs text-[#87909f]">{host.username && host.host ? `${host.username}@${host.host}` : "需要配置"}</Text>
            </View>
          ))}
        </View>
        <View class="flex-1 p-5">
          <Text class="text-2xl font-semibold text-[#edf2ff]">打开一个终端</Text>
          <Text class="mt-2 text-sm text-[#aeb7c7]">桌面端已经切换到 NSH 原生渲染入口。</Text>
          <View class="mt-6 max-w-3xl rounded border border-[#27303b] bg-[#151b23] p-4">
            <Text class="text-xs font-semibold uppercase text-[#87909f]">Daemon RPC</Text>
            <Input
              value={query()}
              onChange={(event) => query.set(event.value)}
              class="mt-3 rounded border border-[#394555] bg-[#0e1319] px-3 py-2 text-sm text-[#edf2ff]"
              placeholder='{"op":"prepare"}'
            />
            <View class="mt-3 flex-row items-center gap-3">
              <Button onPress={() => void callDaemon()} disabled={busy()}>
                {busy() ? "请求中…" : "发送请求"}
              </Button>
              {error() && <Text class="flex-1 text-sm text-[#ff9c9c]">{error()}</Text>}
            </View>
            {reply() && (
              <Text class="mt-4 rounded bg-[#0e1319] p-3 text-xs text-[#c1b2ff]">
                {JSON.stringify(reply(), null, 2)}
              </Text>
            )}
          </View>
          <View class="mt-6 rounded border border-[#27303b] bg-[#151b23] p-4">
            <Text class="text-xs font-semibold uppercase text-[#87909f]">迁移状态</Text>
            <Text class="mt-2 text-sm text-[#aeb7c7]">UI 壳层、窗口和本地 RPC 已采用 NSH。终端渲染和完整工作区将在同一客户端内继续迁移。</Text>
          </View>
        </View>
      </View>
    </View>
  );
}

mount(() => <Window id="main" title="Nyoru" titleBar={{ style: "hidden" }}>{App}</Window>);
