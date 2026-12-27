import { Scroll, Text, View, signal } from "nsh";
import { call, RpcError } from "./client";
import { dueSoon, incoming, notifications, pollInbox, toggleAlerts, type Approval } from "./alerts";
import { activeStream, busy, control, dismiss, identity, openTerminal, refresh, run, selectSession, showPanel, workspace } from "./session-state";
import { Action, Copy, Field, Note, Panel, Title } from "./ui";
import { surfaceCardStyle, theme } from "./theme";
import { AgentSetup, TestConnection, canSetup, managed, removeSetup } from "./agent-setup";
import { GrantFields, grantFields, hostName, modes, type Agent, type Issued } from "./grant-fields";

type Site = { url: string | null };
type PublicStatus = { enabled: boolean; interval_seconds: number; hosts: { host_id: string; label: string }[] };
const active = (a: Agent) => !a.revoked && a.expires > Date.now() / 1000;
const time = (t: number) => new Date(t * 1000).toLocaleString();

function PublicStatusPanel() {
  const saved = signal<PublicStatus | null>(null);
  const draft = signal<PublicStatus["hosts"]>([]);
  const interval = signal("30");
  const url = signal("");
  const selected = (id: string) => draft().find(item => item.host_id === id);
  function apply(config: PublicStatus) {
    saved.set(config);
    draft.set(config.hosts);
    interval.set(String(config.interval_seconds));
  }
  void run(async () => {
    apply(await call<PublicStatus>("public_status_get"));
    url.set((await call<Site>("web_status")).url ?? "");
  });
  function toggle(id: string) {
    draft.set(selected(id)
      ? draft().filter(item => item.host_id !== id)
      : [...draft(), { host_id: id, label: "" }]);
  }
  function rename(id: string, label: string) {
    draft.set(draft().map(item => item.host_id === id ? { ...item, label } : item));
  }
  const save = () => run(async () => {
    const seconds = Number(interval());
    if (!Number.isInteger(seconds) || seconds < 15 || seconds > 3600) throw new Error("采样间隔需要在 15 到 3600 秒之间。");
    const hosts = draft().filter(item => workspace().hosts.some(host => host.id === item.host_id));
    if (!hosts.length || hosts.length > 64) throw new Error("请选择 1 到 64 台主机。");
    if (hosts.some(item => !item.label.trim())) throw new Error("请为每台主机填写公开别名。");
    apply(await call<PublicStatus>("public_status_set", { enabled: true, interval_seconds: seconds, hosts }));
  });
  const disable = () => run(async () => {
    const current = await call<PublicStatus>("public_status_get");
    apply(await call<PublicStatus>("public_status_set", { ...current, enabled: false }));
  });
  return <View class="gap-3">
    <If when={!!saved()}>
      <View class="flex-row items-center gap-2">
        <Title text={saved()?.enabled ? "已启用公开查询" : "公开查询已关闭"} />
        <If when={!!saved()?.enabled}>
          <Action small label="关闭公开查询" disabled={busy()} onPress={disable} />
        </If>
      </View>
      <Note warning text="任何人都能查看公开别名、采样时间、CPU、内存、磁盘和网络速率。请在别名中避开地址和账号。" />
      <Note text="设置只在本机生效。公网访问需要配置同机 HTTPS 反向代理，页面路径为 /status，数据接口为 /status.json。" />
      <If when={!url()}><Note text="本机 Web 入口已关闭。开启入口后，后台才会开始采样。" /></If>
      <If when={!!url() && !!saved()?.enabled}><Copy label="复制本机预览地址" value={url() + "/status"} /></If>
      <Field label="自动采样间隔（秒）" value={interval()} set={interval.set} max={4} />
      <Title text="选择公开主机" />
      <If when={!workspace().hosts.length}><Note text="先在主机库添加 SSH 主机。" /></If>
      <Each of={workspace().hosts} key={host => host.id}>{host =>
        <View class="gap-2">
          <Action small label={host().name + (host().unlocked ? "" : " · 已锁定")} selected={!!selected(host().id)} onPress={() => toggle(host().id)} />
          <If when={!!selected(host().id)}>
            <Field label={"公开别名 · " + host().name} value={selected(host().id)?.label ?? ""} set={value => rename(host().id, value)} max={64} />
          </If>
        </View>}
      </Each>
      <Action accent label={saved()?.enabled ? "保存公开设置" : "保存并开启公开查询"} disabled={busy() || !draft().length} onPress={save} />
    </If>
  </View>;
}

export function Access() {
  const agents = signal<Agent[]>([]);
  const rules = signal<(Agent & {name: string})[]>([]);
  const fields = grantFields();
  const { mode, ttl, hosts } = fields;
  const id = signal("");
  const label = signal("");
  const cleaned = signal<string[]>([]);
  const confirm = signal("");
  const site = signal<Site | null>(null);
  const tab = signal("已授权");
  const issued = signal<Issued | null>(null);
  const load = async () => {
    agents.set(await call<Agent[]>("agents"));
    if (identity()?.local && !identity()?.demo) rules.set((await call<{agents: (Agent & {name: string})[]}>("circle_rules")).agents ?? []);
  };
  void run(load);
  const cleanup = async (id: string) => {
    await removeSetup(id);
    cleaned.set([...cleaned(), id]);
  };
  function select(name: string) {
    confirm.set(""); tab.set(name);
    if (name === "Web 入口") void run(async () => site.set(await call<Site>("web_status")));
  }
  const grant = () => run(async () => {
    const result = await call<Issued>("grant", { id: id().trim(), label: label().trim() || id().trim(),
      host_ids: hosts(), mode: mode(), ttl_seconds: ttl() });
    issued.set(result); id.set(""); label.set(""); hosts.set([]); mode.set("observe");
  });
  return <Panel title="访问与授权">
    <If when={issued()}>{item => <View class="gap-3">
      <Title text={"已签发给 " + item().id} />
      <Note warning text="令牌仅显示一次，请存入接入端的安全设置。复制后请注意剪贴板历史。" />
      <View selectable><Text class="text-sm" style={{ color: theme().mint }}>{item().token}</Text></View>
      <Copy label="复制令牌" value={item().token} />
      <Note text={"到期时间  " + time(item().expires)} />
      <Action label="完成" accent onPress={() => { issued.set(null); select("已授权"); void run(load); }} />
    </View>}</If>
    <If when={!issued()}>
      <View class="flex-row flex-wrap gap-2">
        <If when={canSetup()}>
          <Action small icon="plug" label="Agent 接入向导" accent={tab() !== "Agent 接入向导"} selected={tab() === "Agent 接入向导"}
            disabled={busy()} onPress={() => select("Agent 接入向导")} />
        </If>
        <Each of={["已授权", "授权 Agent", "Web 入口", ...(identity()?.local && identity()?.owner && !identity()?.demo ? ["公网状态"] : [])]}>{t =>
        <Action small label={t()} selected={tab() === t()} disabled={busy()} onPress={() => select(t())} />}
      </Each></View>
      <If when={canSetup() && tab() === "Agent 接入向导"}>
        <AgentSetup finish={() => select("已授权")} reload={load} />
      </If>
      <If when={tab() === "已授权"}>
        <View class="flex-row flex-wrap gap-2">
          <Action small label="加密备份与恢复" disabled={busy()} onPress={() => showPanel("backups")} />
          <Action small label="联合恢复" disabled={busy()} onPress={() => showPanel("recovery")} />
          <Action small label="扩展管理" disabled={busy()} onPress={() => showPanel("extensions")} />
        </View>
        <Each of={rules()}>{a => <View class="gap-2 p-4" style={surfaceCardStyle()}>
          <Title text={a().label + " · " + modes[a().mode] + " · " + a().name} />
          <Note text={a().host_ids.map(hostName).join("、") + " · " + (a().revoked ? "已撤销" : time(a().expires) + " 到期")} />
          <If when={active(a())}><Action small label="用此规则在本机授权" onPress={() => {
            id.set(a().id); label.set(a().label); mode.set(a().mode);
            hosts.set(a().host_ids.filter(id => workspace().hosts.some(h => h.id === id)));
            select("授权 Agent");
          }} /></If>
        </View>}</Each>
        <If when={!agents().length && !rules().length}><Note text="还没有签发过授权。" /></If>
        <Each of={agents()} key={a => a.id}>{a => <View class="gap-2 p-4" style={surfaceCardStyle()}>
          <Title text={a().label + " · " + modes[a().mode]} />
          <Note text={a().id + " · " + (a().revoked ? "已撤销" : active(a()) ? time(a().expires) + " 到期" : "已到期")} />
          <Note text={a().host_ids.map(hostName).join("、")} />
          <If when={canSetup() && managed(a().id)}>
            <If when={active(a())}><TestConnection id={a().id} /></If>
            <If when={confirm() === a().id}><Note warning text={a().id.startsWith("nyoru-mcp-")
              ? "撤销后将清理本机凭据。请在客户端移除手动添加的配置。"
              : "撤销后将清理本机凭据和向导添加的 MCP 配置。"} /></If>
            <If when={!active(a()) && !cleaned().includes(a().id)}>
              <Action small label="清理本机接入配置" disabled={busy()} onPress={() => void run(() => cleanup(a().id))} />
            </If>
          </If>
          <If when={active(a())}><Action small danger label={confirm() === a().id ? "确认撤销授权" : "撤销"} disabled={busy()} onPress={() => {
            if (confirm() !== a().id) { confirm.set(a().id); return; }
            const id = a().id;
            void run(async () => {
              await call("revoke", { id });
              confirm.set("");
              try { if (canSetup() && managed(id)) await cleanup(id); }
              finally { await load(); await refresh(); }
            });
          }} /></If>
        </View>}</Each>
        <Action label={notifications() ? "关闭桌面通知" : "开启桌面通知"} onPress={() => void run(toggleAlerts)} disabled={busy()} />
        <Note text="新交接、审批和到期提醒只通知有待办，不显示主机名或命令。" />
      </If>
      <If when={tab() === "授权 Agent"}>
        <Field label="实例 ID" value={id()} set={id.set} />
        <Field label="显示名称，可选" value={label()} set={label.set} />
        <GrantFields fields={fields} />
        <Action label="签发令牌" accent disabled={busy() || !hosts().length || !id().trim()} onPress={grant} />
      </If>
      <If when={tab() === "Web 入口" && !!site()}>
        <Note warning text="入口仅监听本机回环。浏览器令牌拥有本人权限，可接管终端，有效期一小时。" />
        <If when={!!site()?.url}>
          <Title text={site()!.url!} /><Copy value={site()!.url!} label="复制地址" />
          <Action label="生成浏览器令牌" disabled={busy()} onPress={() => void run(async () => issued.set(await call<Issued>("web_login")))} />
        </If>
        <Action label={site()?.url ? "关闭入口" : "开启入口"} disabled={busy()} onPress={() => void run(async () => {
          site.set(await call<Site>(site()?.url ? "web_stop" : "web_start"));
        })} />
      </If>
      <If when={tab() === "公网状态"}><PublicStatusPanel /></If>
    </If>
  </Panel>;
}

export function Inbox() {
  const items = signal<Approval[]>([]);
  const confirm = signal("");
  const frozen = signal<string[]>([]);
  const incomingSessions = () => workspace().sessions.filter(s => incoming(s, identity()));
  const load = async () => {
    const next = await call<{ items: Approval[] }>("approval_list");
    items.set(next.items); confirm.set("");
    await refresh();
  };
  void run(load);
  async function decide(item: Approval, decision: "approve" | "deny") {
    const request_id = item.request_id;
    if (decision === "approve" && confirm() !== request_id) { confirm.set(request_id); return; }
    await run(async () => {
      try { await call("approval_decide", { request_id, decision }); }
      catch (cause) {
        if (cause instanceof RpcError && cause.code === "RESULT_UNKNOWN") frozen.set([...frozen(), request_id]);
        throw cause;
      }
      await load();
      await pollInbox(workspace().sessions, identity()!);
    });
  }
  return <Panel wide title="收件箱">
    <View class="flex-row items-center justify-between">
      <Title text={"七天内到期或已过期 · " + dueSoon().length} />
      <Action small label="到期提醒" disabled={busy()} onPress={() => showPanel("reminders")} />
    </View>
    <Each of={dueSoon()}>{r => <Note warning text={new Date(r().due * 1000).toISOString().slice(0, 10) + " · " + r().title} />}</Each>
    <View class="flex-row items-center justify-between"><Title text="待接手的终端" /><Action small label="刷新收件箱" disabled={busy()} onPress={() => void run(load)} /></View>
    <If when={!incomingSessions().length}><Note text="没有待接手的终端。" /></If>
    <Each of={incomingSessions()}>{s => <View class="gap-2 p-4" style={surfaceCardStyle()}>
      <Title text={s().name} /><Note text={s().note ?? ""} />
      <Action label="先查看终端" onPress={() => { dismiss(); selectSession(s().session_id); }} />
    </View>}</Each>
    <Title text="操作审批" />
    <If when={!items().length}><Note text="没有等待审批的操作。" /></If>
    <Each of={items()}>{i => <View class="gap-2 p-4" style={surfaceCardStyle()}>
      <Title text={i().agent + " · " + i().op + " · " + (i().host_id ? hostName(i().host_id!) : i().session_id ?? "本机")} />
      <Note text={"到期时间  " + time(i().expires)} />
      <Scroll class="max-h-44"><View selectable><Text class="text-sm" style={{ color: theme().textPrimary }}>{JSON.stringify(i().request, null, 2)}</Text></View></Scroll>
      <View class="flex-row gap-2">
        <Action label="拒绝" disabled={busy() || frozen().includes(i().request_id)} onPress={() => void decide(i(), "deny")} />
        <Action label={confirm() === i().request_id ? "确认执行这项操作" : "批准"} danger={confirm() === i().request_id}
          disabled={busy() || frozen().includes(i().request_id) || i().expires * 1000 <= Date.now()} onPress={() => void decide(i(), "approve")} />
      </View>
    </View>}</Each>
  </Panel>;
}

type Activity = { op: string; actor: string; time: number; target?: string };
export function ActivityLog() {
  const events = signal<Activity[]>([]);
  void run(async () => events.set(await call<Activity[]>("events")));
  return <Panel title="操作记录">
    <Action label="会话录像" disabled={busy()} onPress={() => showPanel("recordings")} />
    <Note text="最近的操作摘要，不含按键和终端输出。" />
    <Each of={events()}>{e => <View class="gap-1 p-3.5" style={surfaceCardStyle()}>
      <Title text={e().actor + " · " + e().op} /><Note text={time(e().time) + (e().target ? " · " + e().target : "")} />
    </View>}</Each>
  </Panel>;
}

export function Collaboration() {
  const stream = activeStream()!;
  const frame = stream.frame()!;
  const agents = signal<Agent[]>([]);
  const rules = signal<(Agent & {name: string})[]>([]);
  const warning = signal("");
  const invalid = () => !stream.ready() || stream.frame()?.epoch !== frame.epoch || busy();
  void run(async () => agents.set((await call<Agent[]>("agents")).filter(a => active(a) && a.host_ids.includes(frame.host_id))));
  return <Panel title={"协作 · " + frame.name}>
    <Note text="受邀实例可以读取画面和可用历史。输入权需要另行交接。" />
    <Each of={agents()}>{a => <View class="flex-row items-center justify-between">
      <Title text={a().label + " · " + modes[a().mode]} />
      <If when={!frame.participants?.includes(a().id)}><Action small label="邀请旁观" disabled={invalid()} onPress={() => void control(stream, "share", { to: a().id }, frame.epoch)} /></If>
      <If when={frame.participants?.includes(a().id)}><Action small danger label={warning() === a().id ? "确认移除" : "移除参与者"} disabled={invalid()}
        onPress={() => warning() === a().id ? void control(stream, "unshare", { to: a().id }, frame.epoch) : warning.set(a().id)} /></If>
    </View>}</Each>
    <If when={!agents().length}><Note text="还没有在这台主机上获授权的 Agent。" /></If>
    <Action label="在同一主机新开分支" disabled={invalid()} onPress={() => void run(() => openTerminal("branch", { session_id: stream.id }))} />
    <If when={warning() === "private"}><Note warning text="将接管终端，移除所有 Agent 并停止录制。此会话无法再次分享。" /></If>
    <Action danger label={warning() === "private" ? "确认转为私密" : "转为私密会话"} disabled={invalid()}
      onPress={() => warning() === "private" ? void control(stream, "private", {}, frame.epoch) : warning.set("private")} />
  </Panel>;
}
