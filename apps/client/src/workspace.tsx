import { Image, Notifications, Scroll, Text, View, cleanup, computed, createMotion, keymap, signal, windowSize } from "nsh";
import { Access, ActivityLog, Collaboration, Inbox } from "./access";
import { dueSoon, waiting } from "./alerts";
import { Input } from "nsh/base";
import logo from "../nyoru.png";
import { Files } from "./files";
import { Pairing } from "./pairing";
import { Recordings } from "./recordings";
import { Backups } from "./backup";
import { Extensions } from "./extensions";
import { RecoveryPanel } from "./recovery";
import { Memories, Resources, Snippets } from "./context";
import { Connect, HostSessions, ManageHost, ImportHosts, currentHost } from "./hosts";
import { Reminders, Tunnels } from "./host-tools";
import { controllerLabel, hostTarget, sessionLabel, type HostSummary } from "./model";
import { TerminalPane, terminalTools } from "./terminal";
import { Preferences, setupTray } from "./preferences";
import { fontSize, trayReady } from "./settings";
import { Action, Field, Icon, Note, Panel, Reveal, Title, fieldClass, type IconName } from "./ui";
import {
  activeFrame, activeSession, activeStream, bootstrap, busy, canQuery, clearError, closeTab, control,
  dismiss, error, focused, identity, inspector, modal, online, openHost, connectSsh, panes, queryResult,
  peer, refresh, report, run, selectSession, selected, session, showPanel, sidebar, split, status, streams, switchDevice, tabs, workspace,
} from "./session-state";

const inspecting = () => inspector() && !focused() && !!selected();
const navigation = () => sidebar() && !focused() && (!inspecting() || windowSize().width >= 1080);
const contentWidth = () => windowSize().width - 16 - (navigation() ? 232 : 0) - (inspecting() ? 232 : 0);
const stackPanes = () => contentWidth() < (windowSize().height < 650 ? 580 : 780);
type LibraryFilter = "all" | "active" | "handoff";
const libraryFilter = signal<LibraryFilter>("all");

function TitleBar() {
  const title = () => activeSession()?.name ?? (peer() ? "对端主机库" : "主机库");
  return <View desktop={{ windowDrag: true }} class="h-12 shrink-0 flex-row items-center gap-3 border-b border-[#232840] bg-[#0f1225] px-4">
    <Image src={logo} class="h-7 w-7" />
    <View class="w-28 shrink-0">
      <Text class="text-base font-semibold text-[#f2f3ff]">Nyoru</Text>
    </View>
    <If when={identity()?.demo}><Text class="shrink-0 text-xs text-[#f1cf87]">演示 · 虚构数据</Text></If>
    <View class="min-w-0 flex-1">
      <Text class="text-sm font-semibold text-[#e7eaff]" style={{ numberOfLines: 1 }}>{title()}</Text>
    </View>
    <If when={peer()}><Text class="shrink-0 text-xs text-[#f1cf87]">{"远端 · " + identity()?.id}</Text></If>
    <If when={!navigation()}><Action small quiet label="打开导航" onPress={() => {
      const show = !navigation();
      if (show && windowSize().width < 1080) inspector.set(false);
      sidebar.set(show); focused.set(false);
    }} /></If>
    <If when={peer()}>
      <Action small label="返回本机" disabled={busy()} onPress={() => void run(() => switchDevice())} />
    </If>
    <View class="flex-1" />
    <If when={focused()}><Action small quiet label="退出专注模式" onPress={() => focused.set(false)} /></If>
    <View class="w-4" />
    <Each of={["minimize", "maximize", "close"] as const}>{kind =>
      <View desktop={{ windowControl: kind() }} role="button" accessibilityLabel={{ minimize: "最小化", maximize: "最大化", close: "关闭窗口" }[kind()]}
        class={"h-12 w-11 items-center justify-center motion-safe:transition-colors motion-safe:duration-100 " + (kind() === "close" ? "hover:bg-[#aa3752] active:bg-[#8f2b43]" : "hover:bg-[#232840] active:bg-[#2d3452]")}>
        <Icon name={kind()} size={kind() === "minimize" ? 12 : 11} color="#d7dbee" />
      </View>}
    </Each>
  </View>;
}

function SidebarSection(p: { label: string; count?: number }) {
  return <View class="mt-2 flex-row items-center gap-2 px-2.5">
    <Text class="text-[11px] font-semibold text-[#8f99b8]">{p.label}</Text>
    <View class="h-px flex-1 bg-[#303650]" />
    <If when={p.count !== undefined}><Text class="text-[11px] text-[#727da2]">{p.count}</Text></If>
  </View>;
}

function SidebarItem(p: { id?: string; icon: IconName; label: string; description?: string; badge?: number; selected?: boolean; onPress: () => void }) {
  return <View testID={p.id} role="button" accessibilityLabel={p.label} onPress={p.onPress}
    class={(p.selected ? "bg-[#35305c] " : "hover:bg-[#20243d] active:bg-[#2b3050] ") + "min-h-10 flex-row items-center gap-2.5 rounded-md px-2.5 py-2 motion-safe:transition-colors motion-safe:duration-150"}>
    <View class="h-7 w-7 shrink-0 items-center justify-center">
      <Icon name={p.icon} size={18} color={p.selected ? "#e4dcff" : "#9aa5c4"} />
    </View>
    <View class="min-w-0 flex-1 gap-0.5">
      <Text class={(p.selected ? "text-[#f0edff] " : "text-[#d7dbee] ") + "text-sm"}>{p.label}</Text>
      <If when={!!p.description}><Text class="text-[10px] text-[#8f99b8]" style={{ numberOfLines: 1 }}>{p.description}</Text></If>
    </View>
    <If when={!!p.badge}><Text class="rounded-md bg-[#5d4eb2] px-1.5 text-xs text-[#f2efff]">{p.badge}</Text></If>
  </View>;
}

function Sidebar() {
  const filter = signal("");
  const hosts = computed(() => workspace().hosts.filter(h => [h.name, hostTarget(h), h.tags].join(" ").toLowerCase().includes(filter().trim().toLowerCase())));
  const unread = () => waiting() + dueSoon().length;
  const activeCount = () => workspace().sessions.filter(s => s.status === "live").length;
  const handoffCount = () => workspace().sessions.filter(s => s.status === "live" && !!s.recipient).length;
  const home = () => !selected();
  const enter = createMotion({ enter: { duration: 180, easing: "easeOut", keyframes: { opacity: [0, 1], translateX: [-10, 0] } } });
  return <View class="w-56 shrink-0 gap-3 border-r border-[#232840] bg-[#13162b] p-3" style={enter.style}>
    <View class="flex-row items-center justify-between">
      <Title text={peer() ? "对端主机库" : home() ? "主机库" : "主机与会话"} />
      <Action small quiet label="重新加载" disabled={busy()} onPress={() => void bootstrap()} />
    </View>
    <If when={identity()?.demo}><Note text="演示工作区 · 仅使用虚构数据" /></If>
    <If when={peer()}>
      <Note text={identity()?.role === "observe" ? "当前身份只能旁观" : "可按对端授予的权限操作"} />
    </If>
    <If when={!peer() && !identity()?.demo}>
      <Action accent id="new-ssh" icon="plus" label="新建 SSH 连接" onPress={() => connectSsh()} disabled={!online() || busy()} />
    </If>
    <Scroll class="min-h-0 flex-1" testID="navigation"><View class="gap-2">
      <If when={!!workspace().sessions.length || !home()}>
        <View class="gap-1">
          <SidebarSection label="会话" count={workspace().sessions.length} />
          <Each of={workspace().sessions} key={s => s.session_id}>{s =>
            <View testID={"session-" + s().session_id} role="button" class={"flex-row items-center gap-2.5 rounded-md px-2.5 py-2 motion-safe:transition-colors motion-safe:duration-150 " + (selected() === s().session_id ? "bg-[#35305c]" : "hover:bg-[#20243d] active:bg-[#2b3050]")}
              onPress={() => selectSession(s().session_id)}>
              <View class="h-7 w-7 shrink-0 items-center justify-center">
                <Icon name="terminal" size={18} color={selected() === s().session_id ? "#e4dcff" : s().can_write ? "#85e5cb" : "#9aa5c4"} />
              </View>
              <View class="min-w-0 flex-1 gap-0.5">
                <Text class="text-sm font-semibold text-[#e7eaff]" style={{ numberOfLines: 1 }}>{s().name}</Text>
                <Text class={s().can_write ? "text-xs text-[#85e5cb]" : "text-xs text-[#a7b0cd]"} style={{ numberOfLines: 1 }}>{sessionLabel(s(), identity() ?? undefined)}</Text>
              </View>
            </View>}
          </Each>
          <If when={!workspace().sessions.length}><Note text="还没有打开的会话" /></If>
        </View>
      </If>
      <If when={home()}>
        <SidebarSection label="主机库" />
        <SidebarItem icon="hosts" label="全部主机" badge={workspace().hosts.length || undefined} selected={libraryFilter() === "all"} onPress={() => libraryFilter.set("all")} />
        <SidebarItem icon="active" label="活跃会话" badge={activeCount() || undefined} selected={libraryFilter() === "active"} onPress={() => libraryFilter.set("active")} />
        <SidebarItem icon="handoff" label="待接手" badge={handoffCount() || undefined} selected={libraryFilter() === "handoff"} onPress={() => libraryFilter.set("handoff")} />
      </If>
      <If when={!home()}>
        <View class="mt-2 flex-row items-center justify-between">
          <SidebarSection label="主机" count={workspace().hosts.length} />
          <If when={!peer() && !identity()?.demo}><View class="flex-row gap-1">
            <Action label="导入" small quiet onPress={() => showPanel("import")} />
          </View></If>
        </View>
        <If when={!!workspace().hosts.length}>
          <Input class={fieldClass} value={filter()} placeholder="搜索名称、地址、标签" onChange={e => filter.set(e.value)} />
        </If>
        <Each of={hosts()} key={h => h.id}>{h =>
          <View class="flex-row items-center gap-1">
            <View role="button" testID={"host-" + h().id} class="flex-1 gap-1 rounded-md px-2 py-2 hover:bg-[#20243d] active:bg-[#2b3050] motion-safe:transition-colors motion-safe:duration-150" onPress={() => openHost(h())}>
              <View class="flex-row items-center gap-2">
                <View class="h-7 w-7 shrink-0 items-center justify-center rounded-md bg-[#282d49]"><Icon name="host" size={16} color={h().unlocked ? "#c1b2ff" : "#727da2"} /></View>
                <View class="min-w-0 flex-1 gap-0.5">
                  <Text class="text-sm text-[#e7eaff]" style={{ numberOfLines: 1 }}>{h().name}</Text>
                  <Text class="text-xs text-[#a7b0cd]" style={{ numberOfLines: 1 }}>{h().unlocked ? (peer() ? "对端已授权" : hostTarget(h())) : "已锁定"}</Text>
                </View>
              </View>
            </View>
            <If when={!peer()}><Action small quiet icon="more" label="" hint={"管理 " + h().name} id={"manage-" + h().id} onPress={() => showPanel("host", h().id)} /></If>
          </View>}
        </Each>
        <If when={!hosts().length}><Note text={filter() ? "没有匹配的主机" : "还没有主机资料"} /></If>
      </If>
      <If when={!peer() && !!identity()?.local}>
        <View class="mt-3 gap-1 border-t border-[#303650] pt-3">
          <SidebarSection label="工作区工具" />
          <SidebarItem icon="snippets" label="片段" description="可复用命令" onPress={() => showPanel("snippets")} />
          <SidebarItem icon="inbox" id="inbox" label="收件箱" description="交接与审批请求" badge={unread() || undefined} selected={!!unread()} onPress={() => showPanel("inbox")} />
          <SidebarItem icon="access" label="授权" description="Agent 与 Web 访问权限" onPress={() => showPanel("access")} />
          <SidebarItem icon="activity" label="活动" description="会话与系统记录" onPress={() => showPanel("log")} />
          <If when={!identity()?.demo}><SidebarItem icon="devices" id="devices" label="设备" description="设备配对与恢复" onPress={() => showPanel("devices")} /></If>
        </View>
      </If>
    </View></Scroll>
  </View>;
}

function TabBar() {
  return <View class="h-10 shrink-0 flex-row items-center gap-2">
    <Scroll horizontal class="flex-1"><View class="flex-row gap-1">
      <Each of={tabs()}>{id =>
        <View class={"h-8 flex-row items-center rounded-md border motion-safe:transition-colors motion-safe:duration-150 " +
          (id() === selected() ? "border-[#4b4378] bg-[#35305c]" : "border-[#232840] bg-[#161a30] hover:bg-[#1d2139]")}>
          <View role="tab" testID={"tab-" + id()} class="max-w-[180px] px-3 py-1.5" onPress={() => selectSession(id())}>
            <Text class="text-sm text-[#e7eaff]" style={{ numberOfLines: 1 }}>{session(id())?.name}</Text>
          </View>
          <Action label="" icon="close" id={"detach-" + id()} hint="关闭标签" small quiet onPress={() => closeTab(id())} />
        </View>}
      </Each>
    </View></Scroll>
  </View>;
}

function Inspector() {
  const enter = createMotion({ enter: { duration: 180, easing: "easeOut", keyframes: { opacity: [0, 1], translateX: [10, 0] } } });
  return <Scroll class="w-56 shrink-0 border-l border-[#232840] bg-[#13162b]" style={enter.style}><View class="gap-3 p-3">
    <Title text="会话信息" />
    <If when={activeSession()}>{s => <View class="gap-2">
      <Title text={s().name} />
      <Note text={sessionLabel(s(), identity() ?? undefined)} />
      <Note text={"控制者  " + controllerLabel(s(), identity() ?? undefined)} />
      <Note text={"画面序列  " + (activeFrame()?.seq ?? s().seq)} />
      <Note text={"终端尺寸  " + s().cols + " × " + s().rows} />
      <If when={s().private}><Note text="私密会话" /></If>
      <If when={!!s().note}><View selectable><Text class="mt-2 text-sm text-[#f1cf87]">{s().note}</Text></View></If>
      <Each of={activeFrame()?.events.slice(-8).reverse()}>{event => <Note text={(event().actor.startsWith("owner@") ? "本人" : event().actor) + " · " + event().op} />}</Each>
    </View>}</If>
  </View></Scroll>;
}

function Toolbar() {
  const live = () => activeFrame()?.status === "live" && !!activeStream()?.ready();
  const target = () => activeFrame()?.recipient;
  const act = (op: "claim" | "accept" | "takeover") => { const s = activeStream(); if (s) void control(s, op); };
  return <View class="min-h-[34px] shrink-0 flex-row flex-wrap items-center gap-2 px-1">
    <Text class="text-xs text-[#c1b2ff]">{activeSession() ? "控制者  " + controllerLabel(activeSession()!, identity() ?? undefined) : ""}</Text>
    <If when={!!activeFrame()?.note && contentWidth() >= 710}><Text class="max-w-[210px] text-xs text-[#f1cf87]" style={{ numberOfLines: 1 }}>{activeFrame()?.note}</Text></If>
    <View class="flex-1" />
    <Action small quiet label={panes().length === 2 ? "合并" : "分屏"} disabled={workspace().sessions.length < 2} onPress={split} />
    <Action small quiet label="专注模式" onPress={() => focused.set(true)} />
    <Action small quiet label="详情" hint="会话详情" selected={inspector() && !focused()} onPress={() => { inspector.set(!inspector()); focused.set(false); }} />
    <If when={identity()?.local && activeFrame()?.kind === "ssh" && !activeFrame()?.private}>
      <Action id="recordings" small label={activeSession()?.recording ? "录制中" : "录像"} selected={activeSession()?.recording} onPress={() => showPanel("recordings")} />
    </If>
    <If when={workspace().hosts.some(h => h.id === activeFrame()?.host_id && h.unlocked)}>
      <If when={!peer()}><Action label="文件" small onPress={() => showPanel("files")} /></If>
      <Action label="记忆" small onPress={() => showPanel("memory")} />
      <If when={!peer()}><Action label="资源" small onPress={() => showPanel("resources")} /></If>
    </If>
    <If when={live() && !activeFrame()?.claimed_by && !!target() && (target() === identity()?.id || (identity()?.owner && target() === "owner"))}>
      <Action label="领取任务" small accent disabled={busy()} onPress={() => act("claim")} />
    </If>
    <If when={live() && !!activeFrame()?.claimed_by && activeFrame()?.claimed_by === identity()?.id}>
      <Action label="确认接手" small accent disabled={busy()} onPress={() => act("accept")} />
    </If>
    <If when={live() && !activeStream()?.writable() && identity()?.owner}>
      <Action label="接管终端" small disabled={busy()} onPress={() => act("takeover")} />
    </If>
    <If when={live() && identity()?.owner && !activeFrame()?.private}>
      <Action small label="协作" onPress={() => showPanel("collab")} />
    </If>
    <If when={live() && activeStream()?.writable()}>
      <If when={!activeFrame()?.private}>
        <Action label="交接" id="handoff" small disabled={busy()} onPress={() => showPanel("handoff")} />
      </If>
      <Action label="断开 SSH" small quiet disabled={busy()} onPress={() => showPanel("disconnect")} />
    </If>
  </View>;
}

function SessionDialog() {
  const stream = activeStream()!;
  const epoch = stream.frame()?.epoch;
  const handing = modal() === "handoff";
  const to = signal("");
  const note = signal("");
  return <Panel title={handing ? "交接当前终端" : "结束当前会话"}>
    <Title text={activeSession()?.name ?? ""} />
    <If when={handing}>
      <Note text="交接后立即释放输入权。接收者需要先领取并查看最新画面，再确认接手。" />
      <Field autoFocus value={to()} set={to.set} label="接收者 Agent ID，例如 codex" />
      <Field multiline value={note()} set={note.set} label="交接说明，可选" />
    </If>
    <If when={!handing}><Note warning text="这会关闭连接，正在运行的程序可能停止。如果想稍后回来，只需关闭标签。" /></If>
    <View class="flex-row justify-end gap-2">
      <Action label="取消" disabled={busy()} onPress={dismiss} />
      <Action label={handing ? "发起交接" : "确认结束"} danger={!handing} accent={handing} disabled={busy() || (handing && !to().trim()) || !stream.writable() || stream.frame()?.epoch !== epoch}
        onPress={() => void control(stream, handing ? "handoff" : "close", handing ? { to: to().trim(), note: note().trim() } : {}, epoch)} />
    </View>
  </Panel>;
}

const hostTileClasses = ["bg-[#40376c]", "bg-[#254e67]", "bg-[#6a4933]", "bg-[#315d4d]", "bg-[#5d426d]"];

function HostCard(p: { host: HostSummary; index: number }) {
  const live = workspace().sessions.find(s => s.host_id === p.host.id && s.status === "live");
  const state = live?.can_write ? "你在控制" : live?.recipient ? "待接手" : live ? "活跃会话" : p.host.unlocked ? "已保存" : "已锁定";
  const enter = createMotion({ enter: "fadeIn", duration: 180, delay: Math.min(p.index, 8) * 20 });
  return <View class="flex-row items-center gap-2 border-b border-[#202541] px-3 py-2 hover:bg-[#191e37] active:bg-[#222845] motion-safe:transition-colors motion-safe:duration-150" style={enter.style}>
    <View role="button" testID={"host-" + p.host.id} onPress={() => openHost(p.host)} class="min-w-0 flex-1 flex-row items-center gap-3">
      <View class={"h-7 w-7 shrink-0 items-center justify-center rounded-md " + hostTileClasses[p.index % hostTileClasses.length]}>
        <Text class="text-xs font-semibold text-[#f4f2ff]">{p.host.name.slice(0, 1).toUpperCase()}</Text>
      </View>
      <View class="min-w-0 flex-1 flex-row items-center gap-2">
        <Text class="max-w-[42%] text-sm font-medium text-[#f2f3ff]" style={{ numberOfLines: 1 }}>{p.host.name}</Text>
        <Text class="min-w-0 flex-1 text-xs text-[#8f99b8]" style={{ numberOfLines: 1 }}>{hostTarget(p.host)}</Text>
      </View>
      <Text class={state === "你在控制" ? "text-xs text-[#85e5cb]" : state === "待接手" ? "text-xs text-[#f1cf87]" : "text-xs text-[#8f99b8]"}>{state}</Text>
    </View>
    <If when={!peer()}><Action small quiet icon="more" label="" hint={"管理 " + p.host.name} id={"manage-" + p.host.id} onPress={() => showPanel("host", p.host.id)} /></If>
  </View>;
}

function HostLibrary() {
  const search = signal("");
  const group = signal("");
  const groups = computed(() => [...new Set(workspace().hosts.map(h => h.group?.trim()).filter((value): value is string => !!value))]);
  const candidates = computed(() => {
    const q = search().trim().toLowerCase();
    const live = new Set(workspace().sessions.filter(s => s.status === "live").map(s => s.host_id));
    const handoff = new Set(workspace().sessions.filter(s => s.status === "live" && !!s.recipient).map(s => s.host_id));
    return workspace().hosts.filter(host => {
      if (libraryFilter() === "active" && !live.has(host.id)) return false;
      if (libraryFilter() === "handoff" && !handoff.has(host.id)) return false;
      if (group() && (host.group?.trim() ?? "未分组") !== group()) return false;
      return !q || [host.name, hostTarget(host), host.tags, host.group].join(" ").toLowerCase().includes(q);
    });
  });
  const quick = () => {
    const value = search().trim();
    if (!value || busy() || !online() || modal()) return;
    const exact = workspace().hosts.filter(h => h.name.toLowerCase() === value.toLowerCase() || hostTarget(h).toLowerCase() === value.toLowerCase());
    if (exact.length === 1 && !value.includes("@") && !value.includes(":") && !value.startsWith("ssh://")) openHost(exact[0]);
    else connectSsh(value);
  };
  const title = () => libraryFilter() === "active" ? "活跃会话" : libraryFilter() === "handoff" ? "待接手" : "主机库";
  const enter = createMotion({ enter: "fadeIn", duration: 200 });
  return <Scroll class="min-w-0 flex-1 bg-[#0d1020]" testID="host-library">
    <View class="gap-4 p-4" style={enter.style}>
      <View class="flex-row items-center gap-3">
        <View class="min-w-0 flex-1 gap-0.5">
          <Text class="text-base font-semibold text-[#f2f3ff]">{title()}</Text>
          <Note text={peer() ? "选择已授权的主机，或接回正在运行的 SSH 会话。" : "查找已保存的主机，或直接输入服务器地址。"} />
        </View>
        <If when={!peer() && !identity()?.demo}><Action accent icon="plus" label="新建 SSH 连接" onPress={() => connectSsh()} disabled={!online() || busy()} /></If>
      </View>
      <View class="gap-1.5 rounded-md border border-[#262c48] bg-[#12152a] p-2.5">
        <View class="flex-row items-center gap-2">
          <View class="min-w-0 flex-1">
            <Input testID="quick-ssh" autoFocus={!workspace().hosts.length} autoCorrect={false} autoCapitalize="none" autoComplete="off" value={search()} maxLength={400}
              placeholder="搜索主机，或输入 用户名@主机:端口" accessibilityLabel="搜索主机或 SSH 地址" class={fieldClass + " h-9 w-full"}
              pasteMaxSize={0} onChange={e => search.set(e.value)} onSubmit={quick} submitBehavior="submit" />
          </View>
          <Action label="连接" accent disabled={!online() || busy() || !search().trim()} onPress={quick} />
        </View>
        <View class="flex-row items-center gap-2">
          <View class="min-w-0 flex-1 flex-row flex-wrap items-center gap-1">
            <Text class="text-xs text-[#c1b2ff]">连接 SSH 服务器</Text>
            <Text class="text-xs text-[#8f99b8]">· 默认端口 22 · 首次连接请核对主机指纹</Text>
          </View>
          <Action small quiet label="高级连接" onPress={() => connectSsh()} disabled={!online() || busy()} />
        </View>
      </View>
      <View class="flex-row flex-wrap items-center gap-1.5">
        <View role="button" testID="group-all" onPress={() => { group.set(""); libraryFilter.set("all"); }}
          class={"h-7 flex-row items-center gap-1.5 rounded-full border px-2.5 motion-safe:transition motion-safe:duration-150 motion-safe:active:scale-95 " +
            (group() === "" && libraryFilter() === "all" ? "border-[#6a5f9e] bg-[#2c2850]" : "border-[#262c48] bg-[#12152a] hover:bg-[#1a1e38]")}>
          <Text class="text-xs font-medium text-[#e5e7fd]">全部主机</Text>
          <Text class="text-[11px] text-[#8f99b8]">{workspace().hosts.length}</Text>
        </View>
        <Each of={groups()}>{name => <View role="button" testID={"group-" + name()} onPress={() => { group.set(name()); libraryFilter.set("all"); }}
          class={"h-7 flex-row items-center gap-1.5 rounded-full border px-2.5 motion-safe:transition motion-safe:duration-150 motion-safe:active:scale-95 " +
            (group() === name() ? "border-[#6a5f9e] bg-[#2c2850]" : "border-[#262c48] bg-[#12152a] hover:bg-[#1a1e38]")}>
          <Text class="max-w-[160px] text-xs font-medium text-[#e5e7fd]" style={{ numberOfLines: 1 }}>{name()}</Text>
          <Text class="text-[11px] text-[#8f99b8]">{workspace().hosts.filter(h => (h.group?.trim() ?? "未分组") === name()).length}</Text>
        </View>}</Each>
      </View>
      <View class="gap-2">
        <View class="flex-row items-center gap-2">
          <Text class="flex-1 text-sm font-semibold text-[#e5e7fd]">主机</Text>
          <Text class="text-xs text-[#8f99b8]">{candidates().length}</Text>
          <If when={!peer() && !identity()?.demo}><Action label="导入" small quiet onPress={() => showPanel("import")} /></If>
        </View>
        <If when={!!candidates().length}>
          <View class="overflow-hidden rounded-md border border-[#262c48] bg-[#12152a]">
            <Each of={candidates()} key={host => host.id}>{host => <HostCard host={host()} index={workspace().hosts.indexOf(host())} />}</Each>
          </View>
        </If>
        <If when={!candidates().length}><View class="rounded-md border border-dashed border-[#333a5c] p-6"><Note text={search() ? "没有匹配的主机" : "还没有符合条件的主机"} /></View></If>
      </View>
    </View>
  </Scroll>;
}

export function WorkspaceShell() {
  setupTray();
  void bootstrap();
  cleanup(Notifications.on("press", e => { if (!peer() && !modal() && (e.id === "nyoru-inbox" || e.id === "nyoru-due")) showPanel("inbox"); }));
  const timer = setInterval(() => {
    if (!identity() || !online()) void bootstrap();
    else if (!busy()) void refresh().catch(cause => { online.set(false); report(cause); });
  }, 6000);
  cleanup(() => { clearInterval(timer); streams().forEach(s => s.stop()); });
  keymap.bind({
    "ctrl+f": () => { if (!modal()) terminalTools()?.find(); },
    "ctrl+shift+c": () => { if (!modal()) terminalTools()?.copy(); },
    "ctrl+shift+v": () => { if (!modal()) terminalTools()?.paste(); },
    "ctrl+shift+w": () => { if (!modal() && selected()) closeTab(selected()!); },
    "ctrl+shift+t": () => { if (!modal()) connectSsh(); },
    "ctrl+shift+d": () => { if (!modal()) split(); },
    "ctrl+tab": () => { if (!modal() && tabs().length) selectSession(tabs()[(tabs().indexOf(selected()!) + 1) % tabs().length]); },
    "ctrl+=": () => fontSize.set(Math.min(26, fontSize() + 1)),
    "ctrl+-": () => fontSize.set(Math.max(10, fontSize() - 1)),
    "ctrl+0": () => fontSize.set(14),
  }, { when: "always", overFocused: true });
  return <View class="flex-1 bg-[#111326]">
    <TitleBar />
    <If when={!!error() && !modal()}><Reveal class="flex-row items-center gap-2 bg-[#402436] px-3 py-2" enter="fadeInDown" duration={160}>
      <Text class="flex-1 text-sm text-[#ffb6c1]">{error()}</Text>
      <If when={canQuery()}><Action small label="查询回执" onPress={() => void queryResult()} /></If>
      <Action small quiet label="知道了" onPress={clearError} />
    </Reveal></If>
    <View class="min-h-0 flex-1 flex-row">
      <If when={navigation()}><Sidebar /></If>
      <View class="min-w-0 flex-1 gap-1 px-2 pb-1">
        <If when={!!selected()}>
          <If when={!focused()}><TabBar /><Toolbar /></If>
          <View class={"min-h-0 flex-1 gap-2 " + (stackPanes() ? "flex-col" : "flex-row")}>
            <Each of={streams()}>{s => <TerminalPane stream={s()} />}</Each>
          </View>
        </If>
        <If when={!selected()}><HostLibrary /></If>
      </View>
      <If when={inspecting()}><Inspector /></If>
    </View>
    <View desktop={{ windowDrag: true }} class="h-8 shrink-0 flex-row items-center gap-3 px-4">
      <View class={online() ? "h-2 w-2 rounded-full bg-[#85e5cb]" : "h-2 w-2 rounded-full bg-[#f1cf87]"} />
      <Text class="text-xs text-[#bbc2db]">{status()}</Text>
      <Text class="flex-1 text-xs text-[#939bb8]">{activeFrame() ? activeFrame()!.cols + " × " + activeFrame()!.rows : peer() ? "对端工作区" : "SSH 工作区"}</Text>
      <Text class="text-xs text-[#939bb8]">{trayReady() ? "关闭窗口后收起到托盘" : "关闭窗口后，后台会话继续运行"}</Text>
      <If when={identity()?.local}><Action small quiet label="设置" onPress={() => showPanel("preferences")} /></If>
    </View>
    <If when={modal() === "devices"}><Pairing /></If>
    <If when={modal() === "preferences"}><Preferences /></If>
    <If when={modal() === "recordings"}><Recordings /></If>
    <If when={modal() === "backups"}><Backups /></If>
    <If when={modal() === "extensions"}><Extensions /></If>
    <If when={modal() === "recovery"}><RecoveryPanel /></If>
    <If when={modal() === "tunnels" && !!currentHost()}><Tunnels /></If>
    <If when={modal() === "reminders"}><Reminders /></If>
    <If when={modal() === "handoff" || modal() === "disconnect"}><SessionDialog /></If>
    <If when={modal() === "new-host" || modal() === "unlock"}><Connect /></If>
    <If when={modal() === "host-sessions"}><HostSessions /></If>
    <If when={modal() === "host" && !!currentHost()}><ManageHost /></If>
    <If when={modal() === "import"}><ImportHosts /></If>
    <If when={modal() === "files"}><Files /></If>
    <If when={modal() === "memory"}><Memories /></If>
    <If when={modal() === "resources"}><Resources /></If>
    <If when={modal() === "snippets"}><Snippets /></If>
    <If when={modal() === "access"}><Access /></If>
    <If when={modal() === "log"}><ActivityLog /></If>
    <If when={modal() === "inbox"}><Inbox /></If>
    <If when={modal() === "collab"}><Collaboration /></If>
  </View>;
}
