import { Text, View, signal } from "nsh";
import { Nyoru } from "nyoru-native";
import { localCall } from "./client";
import { GrantFields, duration, grantFields, hostName, modes, type Issued } from "./grant-fields";
import { checkCloud, cloudCommands, cloudOrigin, type Check, type Scope } from "./cloud-agent";
import { busy, canQuery, clearError, identity, peer, run, workspace } from "./session-state";
import { theme } from "./theme";
import { Action, Copy, Field, Icon, Note, SurfaceCard, Title } from "./ui";

const clients = { codex: "Codex", claude: "Claude Code", mcp: "通用 MCP" };
type Client = keyof typeof clients;
type Preview = { path: string | null; snippet: string };
type Plan = { id: string; label: string; scope: Scope; local?: Preview; cloud?: ReturnType<typeof cloudCommands> };
export const managed = (id: string) => /^nyoru-(codex|claude|mcp)-[a-f0-9]{12}$/.test(id);
export const canSetup = () => !!identity()?.local && !!identity()?.owner && !identity()?.demo && !peer();

async function setup<T>(action: "preview" | "install" | "test" | "remove", id: string, token = ""): Promise<T> {
  if (!canSetup() || !managed(id)) throw new Error("请在本机授权页操作。");
  return JSON.parse(await Nyoru.agentSetup(action, id, token));
}

export const removeSetup = (id: string) => setup("remove", id);

function Report(p: { result: Check; remote?: boolean }) {
  const expanded = signal(false);
  return <SurfaceCard class="gap-2">
    <View class="flex-row items-center gap-2">
      <Icon name="check" color={theme().mint} />
      <Text class="text-sm font-semibold" style={{ color: theme().mint }}>{p.remote ? "HTTPS 只读自检通过" : "本地 MCP 只读自检通过"}</Text>
    </View>
    <Title text={p.result.id + " · " + modes[p.result.role]} />
    <Note text={p.result.hosts + " 台可见主机 · " + p.result.tasks + " 项可见任务"} />
    <Action small quiet label={expanded() ? "收起工具" : "查看发现的 " + p.result.tools.length + " 个工具"} onPress={() => expanded.set(!expanded())} />
    <If when={expanded()}>
      <Note text={p.result.tools.join("、")} />
      <Note text="每次调用都会核对当前授权。" />
    </If>
  </SurfaceCard>;
}

export function TestConnection(p: { id: string }) {
  const result = signal<Check | null>(null);
  return <View class="gap-2">
    <Action small icon="plug" label="测试连接" disabled={busy()} onPress={() => void run(async () => {
      result.set(null);
      result.set(await setup<Check>("test", p.id));
    })} />
    <If when={result()}>{check => <Report result={check()} />}</If>
  </View>;
}

function CloudConnector(p: { plan: Plan; commands: ReturnType<typeof cloudCommands> }) {
  const { id, scope } = p.plan;
  const commands = p.commands;
  const { origin } = commands;
  const token = signal("");
  const result = signal<Check | null>(null);
  const test = () => run(async () => {
    const secret = token().trim();
    token.set("");
    result.set(null);
    result.set(await checkCloud(origin, id, scope, secret));
  });
  return <View class="gap-3">
    <Title text="在服务器签发独立令牌" />
    <Note text="在提供该 HTTPS 入口的服务器上，进入 /opt/nyoru 执行。把令牌填入云端 Agent 的 Bearer 凭据栏。" />
    <View selectable><Note text={commands.grant} /></View>
    <View class="flex-row flex-wrap gap-2">
      <Copy label="复制签发命令" value={commands.grant} />
      <Copy label="复制撤销命令" value={commands.revoke} />
    </View>
    <Title text="HTTP API 连接器" />
    <Note text="可将这段说明发给 Muse，其他云端 Agent 也可以直接导入 OpenAPI。" />
    <View selectable><Note text={commands.prompt} /></View>
    <View class="flex-row flex-wrap gap-2">
      <Copy label="复制连接器说明" value={commands.prompt} />
      <Copy label="复制 OpenAPI 地址" value={origin + "/openapi.json"} />
      <Copy label="复制 API 基础地址" value={origin} />
    </View>
    <Title text="测试服务器入口（可选）" />
    <Note text={"仅向 " + origin + " 发送本次令牌，检查身份、授权主机和任务。"} />
    <Field label="服务器签发的令牌" secret readonly={busy()} value={token()} set={v => { token.set(v); result.set(null); }} />
    <Action label="测试 HTTPS 连接" icon="plug" disabled={busy() || !token().trim()} onPress={() => void test()} />
    <If when={result()}>{check => <Report remote result={check()} />}</If>
  </View>;
}

export function AgentSetup(p: { finish: () => void; reload: () => Promise<void> }) {
  const remote = signal(false);
  const client = signal<Client>("codex");
  const localFields = grantFields("all");
  const cloudFields = grantFields("all");
  const fields = () => remote() ? cloudFields : localFields;
  const address = signal("");
  const extra = signal("");
  const plan = signal<Plan | null>(null);
  const done = signal<Check | null>(null);
  const hostIds = () => {
    if (fields().scope() === "all") return workspace().hosts.map(h => h.id);
    if (!remote()) return localFields.hosts();
    const additional = extra().split(/[\s,，]+/).filter(Boolean);
    return Array.from(new Set([...cloudFields.hosts(), ...additional]));
  };
  const valid = () => hostIds().length > 0 && (!remote() || !!cloudOrigin(address()));
  function switchRoute(cloud: boolean) {
    remote.set(cloud);
    if (!canQuery()) clearError();
  }
  const preview = () => run(async () => {
    if (!canSetup() || !valid()) return;
    const selected = remote() ? "cloud" : client();
    const id = "nyoru-" + selected + "-" + crypto.randomUUID().replace(/-/g, "").slice(0, 12);
    const mode = fields().mode();
    if (mode === "browser") throw new Error("请选择 Agent 权限。");
    const scope: Scope = { mode, ttl_seconds: fields().ttl(), host_ids: hostIds() };
    if (scope.host_ids.length > 256) throw new Error("一次最多选择 256 台主机。");
    if (selected === "cloud") {
      const origin = cloudOrigin(address());
      plan.set({ id, label: "云端 Agent · HTTP API", scope, cloud: cloudCommands(origin, id, scope) });
    } else {
      if (scope.host_ids.some(id => !workspace().hosts.some(h => h.id === id))) throw new Error("请重新选择可用主机。");
      plan.set({ id, label: clients[selected], scope, local: await setup<Preview>("preview", id) });
    }
  });
  const connect = (item: Plan) => run(async () => {
    if (!canSetup() || !item.local || done()) return;
    const { id, label, scope } = item;
    // A grant ID is single-use, even if publishing its configuration fails.
    let issued: Issued;
    try {
      issued = await localCall<Issued>("grant", { id, label, ...scope });
    } catch (error) {
      plan.set(null);
      await p.reload().catch(() => {});
      throw error;
    }
    try {
      done.set(await setup<Check>("install", id, issued.token));
    } catch (error) {
      plan.set(null);
      try { await localCall("revoke", { id }); }
      catch { throw new Error("接入失败，无法确认撤销结果。请在已授权中核对 " + id); }
      finally { await p.reload().catch(() => {}); }
      throw new Error(String(error) + " 本次授权已撤销。");
    }
    await p.reload();
  });
  return <View class="gap-4">
    <If when={!plan()}>
      <Title text="选择接入平台" />
      <View class="flex-row flex-wrap gap-2">
        <Action label="本地 Agent · MCP" icon="terminal" selected={!remote()} disabled={busy()} onPress={() => switchRoute(false)} />
        <Action label="云端 Agent · HTTP API" icon="plug" selected={remote()} disabled={busy()} onPress={() => switchRoute(true)} />
      </View>
      <If when={remote()}>
        <Note text="通过 HTTPS 接入 Muse 等云端 Agent。请使用服务器的 Agent 入口。" />
        <Field label="服务器 HTTPS 地址" placeholder="https://ssh.example.org" value={address()} set={address.set} />
        <If when={!!address() && !cloudOrigin(address())}><Note warning text="请填写外部 HTTPS 域名，可带端口，省略路径和凭据。" /></If>
        <GrantFields fields={cloudFields} remoteIds={extra} />
      </If>
      <If when={!remote()}>
        <Title text="本地客户端" />
        <View class="flex-row flex-wrap gap-2">
          <Each of={Object.keys(clients) as Client[]}>{key =>
            <Action small label={clients[key()]} selected={key() === client()} disabled={busy()} onPress={() => client.set(key())} />}
          </Each>
        </View>
        <Note text={client() === "mcp" ? "生成可复制到其他客户端的 stdio 配置。" : "确认后自动写入 " + clients[client()] + " 的用户配置。"} />
        <GrantFields fields={localFields} />
      </If>
      <Action label={remote() ? "生成 HTTP API 接入说明" : "预览配置"} accent disabled={busy() || !valid()} onPress={() => void preview()} />
    </If>
    <If when={plan()}>{current => <View class="gap-3">
      <Title text={current().label + " · " + modes[current().scope.mode] + " · " + duration(current().scope.ttl_seconds)} />
      <Note text={current().scope.host_ids.map(hostName).join("、")} />
      <If when={current().cloud}>{commands => <CloudConnector plan={current()} commands={commands()} />}</If>
      <If when={current().local && !done()}>
        <Title text={current().local!.path ? "将添加到用户配置" : "通用 MCP 配置预览"} />
        <If when={current().local?.path}>{path => <View selectable><Note text={path()} /></View>}</If>
        <SurfaceCard class="gap-2">
          <View selectable><Text class="text-sm" style={{ color: theme().textSecondary }}>{current().local!.snippet}</Text></View>
        </SurfaceCard>
        <Note text={"令牌由系统凭据库保存。自检通过后" + (current().local!.path ? "写入配置。" : "即可复制配置。")} />
        <If when={current().scope.mode === "operate"}><Note warning text="该实例可以直接在所选主机执行命令。" /></If>
        <Action accent icon="plug" label={busy() ? "正在接入…" : "确认并接入"} disabled={busy()} onPress={() => void connect(current())} />
      </If>
      <If when={done()}>{check => <View class="gap-3">
        <Report result={check()} />
        <If when={current().local?.path}>
          <Note text={"配置已保存。重新打开 " + current().label + "，请它使用 Nyoru 调用 whoami 和 tasks 核对接入。"} />
        </If>
        <If when={!current().local?.path}>
          <Note text="把配置合并到本地 Agent 的 MCP 设置，重新加载后调用 whoami 核对实例。" />
          <Copy label="复制 MCP 配置" value={current().local!.snippet} />
        </If>
        <Note text="要共享已有终端，请打开终端的「更多操作 → 协作 → 邀请旁观」。" />
      </View>}</If>
      <View class="flex-row flex-wrap gap-2">
        <If when={!done()}><Action label="上一步" disabled={busy()} onPress={() => { plan.set(null); if (!canQuery()) clearError(); }} /></If>
        <If when={!!done() || !!current().cloud}><Action accent label="完成" disabled={busy()} onPress={p.finish} /></If>
      </View>
    </View>}</If>
  </View>;
}
