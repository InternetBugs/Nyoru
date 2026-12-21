import { Image, Notifications, PanResponder, Scroll, Text, View, cleanup, computed, createMotion, keymap, signal, windowSize } from "nsh";
import { Access, ActivityLog, Collaboration, Inbox } from "./access";
import { dueSoon, waiting } from "./alerts";
import { Input, ContextMenu, Popover } from "nsh/base";
import logo from "../nyoru.png";
import { Files } from "./files";
import { ConnectionView } from "./connection";
import { KeyLibrary, canManageKeys } from "./ssh-keys";
import { canExchangeHosts, ExportHosts, HostExchangeActions } from "./host-exchange";
import { Pairing, Executor } from "./pairing";
import { peerName } from "./session-state";
import { Recordings } from "./recordings";
import { Backups } from "./backup";
import { Extensions } from "./extensions";
import { RecoveryPanel } from "./recovery";
import { Memories, Resources, Snippets } from "./context";
import { AuthPromptDialog, Connect, HostSessions, ManageHost, ImportHosts, currentHost } from "./hosts";
import { Reminders, Tunnels } from "./host-tools";
import { controllerLabel, hostReady, hostTarget, sessionLabel, type HostSummary, type SessionSummary } from "./model";
import { TerminalPane, terminalTools } from "./terminal";
import { Preferences, setupTray } from "./preferences";
import {
  favorite, recent, setPreference, clampSidebarWidth, clampSplitRatio, collabMode, fontSize, saveCollabMode, saveSidebarWidth, saveSplitRatio, setThemeChoice, sidebarWidth, splitRatio,
} from "./settings";
import { nextThemeChoice, theme, themeChoice, themeLabel } from "./theme";
import { animateLayout, springEnter, springTransition, springs } from "./motion";
import { Action, Field, Icon, Note, Panel, Reveal, StatusDot, Title, fieldClass, fieldStyle, registerPanelModeResolver, type IconName, type PanelMode } from "./ui";
import {
  activeFrame, activeSession, activeStream, bootstrap, busy, canQuery, clearError, closeTab, connection, control,
  dismiss, error, focused, identity, inspector, modal, online, openHost, addHost, connectSsh, paletteOpen, paneMaximized, panes, pendingChallenge, queryResult,
  panelHost, peer, refresh, report, run, selectSession, selected, session, sessionTitles, showPanel, sidebar, split, streams, switchDevice, tabs, viewingHome, workspace,
} from "./session-state";

type LibraryFilter = "favorite" | "recent" | "all" | "active" | "handoff";
type LibraryView = "grid" | "list";
const libraryFilter = signal<LibraryFilter>("all");
const libraryGroup = signal("");
const libraryView = signal<LibraryView>("list");
const collabExpanded = signal(false);

const viewModals = new Set(["inbox", "access", "log", "devices", "preferences", "backups", "extensions", "recovery", "ssh-keys", "connecting"]);
const drawerModals = new Set(["files", "memory", "resources", "collab", "host", "add-host"]);
const isSnippetDrawer = () => modal() === "snippets" && !!selected() && !viewingHome();
const currentPanelMode = (): PanelMode => {
  const m = modal();
  if (m === "snippets") return selected() && !viewingHome() ? "drawer" : "view";
  if (viewModals.has(m)) return "view";
  if (drawerModals.has(m)) return "drawer";
  return "modal";
};
registerPanelModeResolver(currentPanelMode);

const isViewOpen = () => viewModals.has(modal()) || (modal() === "snippets" && !isSnippetDrawer());
const isDrawerOpen = () => drawerModals.has(modal()) || isSnippetDrawer();
const showingSession = () => !!selected() && !viewingHome() && !isViewOpen();
const inspecting = () => inspector() && !focused() && showingSession() && !isDrawerOpen();
const navigation = () => sidebar() && !focused() && ((!inspecting() && !isDrawerOpen()) || windowSize().width >= 1060);
const contentWidth = () => windowSize().width - (navigation() ? sidebarWidth() + 5 : 0) - (inspecting() ? 248 : isDrawerOpen() ? 360 : 0);
const stackPanes = () => contentWidth() < (windowSize().height < 650 ? 580 : 780);

const liveHosts = computed(() => {
  const active = new Set<string>();
  const handoff = new Set<string>();
  for (const s of workspace().sessions) {
    if (s.status !== "live") continue;
    active.add(s.host_id);
    if (s.recipient) handoff.add(s.host_id);
  }
  return { active, handoff };
});

const hostFilters = computed(() => {
  const hosts = workspace().hosts;
  const { active, handoff } = liveHosts();
  return [
    { id: "all", label: "全部", icon: "host", count: hosts.length },
    { id: "favorite", label: "收藏", icon: "star", count: hosts.filter(h => favorite(h.id)).length },
    { id: "recent", label: "最近连接", icon: "activity", count: hosts.filter(h => recent(h.id)).length },
    { id: "active", label: "活跃", icon: "active", count: hosts.filter(h => active.has(h.id)).length },
    { id: "handoff", label: "待接手", icon: "handoff", count: hosts.filter(h => handoff.has(h.id)).length },
  ] satisfies { id: LibraryFilter; label: string; icon: IconName; count: number }[];
});

function matchesHost(host: HostSummary, query: string) {
  return [host.name, hostTarget(host), host.tags, host.group].join(" ").toLowerCase().includes(query);
}

function sessionDotColor(s: SessionSummary) {
  const t = theme();
  if (s.status !== "live") return t.textMuted;
  if (s.recipient) return t.amber;
  if (s.can_write) return t.mint;
  return t.accent;
}

function sessionDotPulse(s: SessionSummary): "slow" | "alert" | undefined {
  if (s.status !== "live") return undefined;
  if (s.recipient) return "alert";
  if (s.can_write) return "slow";
  return undefined;
}

function goHome() {
  if (isViewOpen() && !busy()) dismiss();
  viewingHome.set(true);
}

function filterLibrary(filter: LibraryFilter) {
  libraryGroup.set("");
  libraryFilter.set(filter);
  if (showingSession() || isViewOpen()) goHome();
}

function pickSession(id: string) {
  if (isViewOpen() && !busy()) dismiss();
  viewingHome.set(false);
  selectSession(id);
}

function openTool(name: string) {
  animateLayout("shell");
  if (modal() === name) { if (!busy()) dismiss(); return; }
  showPanel(name);
}

function toggleDrawer(name: string) {
  animateLayout("shell");
  if (modal() === name) { if (!busy()) dismiss(); return; }
  inspector.set(false);
  showPanel(name);
}

function themeIcon(): IconName {
  const choice = themeChoice();
  if (choice === "light") return "sun";
  if (choice === "system") return "monitor";
  return "moon";
}

function WindowControlButton(p: { kind: "minimize" | "maximize" | "close" }) {
  const hovered = signal(false);
  const label = { minimize: "最小化", maximize: "最大化", close: "关闭窗口" }[p.kind];
  const bg = () => {
    const t = theme();
    if (!hovered()) return "transparent";
    return p.kind === "close" ? t.closeHover : t.bgSurfaceHover;
  };
  const fg = () => hovered() && p.kind === "close" ? "#FFFFFF" : theme().textSecondary;
  return <View
    desktop={{ windowControl: p.kind }}
    role="button"
    accessibilityLabel={label}
    onMouseEnter={() => hovered.set(true)}
    onMouseLeave={() => hovered.set(false)}
    style={{ backgroundColor: bg() }}
    class="h-10 w-11 items-center justify-center motion-safe:transition-colors motion-safe:duration-100"
  >
    <Icon name={p.kind} size={p.kind === "minimize" ? 12 : 11} color={fg()} stroke={1.5} />
  </View>;
}

function TabItem(p: { id: string }) {
  const hovered = signal(false);
  const s = () => session(p.id);
  const active = () => showingSession() && p.id === selected();
  const enter = createMotion({
    enter: springEnter({ opacity: [0, 1], translateX: [-8, 0], scale: [0.92, 1] }, "snappy"),
  });
  return <View
    onMouseEnter={() => hovered.set(true)}
    onMouseLeave={() => hovered.set(false)}
    style={{
      backgroundColor: active() ? theme().bgSurfaceActive : hovered() ? theme().bgSurfaceHover : theme().bgSurface,
      borderColor: active() ? theme().borderStrong : theme().borderSubtle,
      borderRadius: 6,
      ...springTransition("snappy"),
      ...enter.style,
    }}
    class="h-[30px] max-w-[200px] shrink-0 flex-row items-center gap-1 border pl-2.5 pr-1 motion-safe:transition motion-safe:duration-150 motion-safe:active:scale-[0.96]"
  >
    <View role="tab" testID={"tab-" + p.id} class="min-w-0 flex-1 flex-row items-center gap-2 py-1" onPress={() => pickSession(p.id)}>
      <If when={!!s()}><StatusDot color={sessionDotColor(s()!)} pulse={sessionDotPulse(s()!)} size={6} /></If>
      <Text class="text-xs font-medium" style={{ color: active() ? theme().textPrimary : theme().textSecondary, numberOfLines: 1 }}>
        {sessionTitles()[p.id] || s()?.name}
      </Text>
    </View>
    <Action label="" icon="close" id={"detach-" + p.id} hint="关闭标签" small quiet onPress={() => { animateLayout("list"); closeTab(p.id); }} />
  </View>;
}

function TitleBar() {
  const themePop = createMotion();
  const toggleNav = () => {
    animateLayout("shell");
    const show = !navigation();
    if (show && windowSize().width < 1060) inspector.set(false);
    sidebar.set(show);
    focused.set(false);
  };
  const homeActive = () => !showingSession() && !isViewOpen();
  return <View
    desktop={{ windowDrag: true }}
    class="h-10 shrink-0 flex-row items-center gap-1.5 border-b pl-2"
    style={{ backgroundColor: theme().bgShell, borderColor: theme().border }}
  >
    <Action
      small
      quiet
      icon="panelLeft"
      label=""
      hint={navigation() ? "收起侧栏" : "打开导航"}
      selected={navigation()}
      onPress={toggleNav}
    />
    <View class="flex-row items-center gap-2 px-1">
      <Image src={logo} class="h-[22px] w-[22px] rounded-[5px]" />
      <Text class="text-sm font-semibold" style={{ color: theme().textPrimary }}>Nyoru</Text>
      <If when={!online()}>
        <Text class="text-xs" style={{ color: theme().amber }}>{busy() ? "正在连接" : "后台未连接"}</Text>
      </If>
      <If when={identity()?.demo}>
        <View
          class="rounded-[5px] border px-1.5 py-0.5"
          style={{ backgroundColor: theme().amberSoft, borderColor: theme().amberBorder }}
        >
          <Text class="text-[11px] font-medium" style={{ color: theme().amber }}>演示 · 虚构数据</Text>
        </View>
      </If>
      <If when={peer()}>
        <View
          class="rounded-[5px] border px-1.5 py-0.5"
          style={{ backgroundColor: theme().amberSoft, borderColor: theme().amberBorder }}
        >
          <Text class="text-[11px] font-medium" style={{ color: theme().amber }}>{"远端 · " + peerName()}</Text>
        </View>
      </If>
    </View>
    <View class="mx-1 h-4 w-px" style={{ backgroundColor: theme().border }} />
    <View
      role="button"
      accessibilityLabel="主机库"
      onPress={goHome}
      style={{
        backgroundColor: homeActive() ? theme().bgSurfaceActive : "transparent",
        borderColor: homeActive() ? theme().borderStrong : "transparent",
        borderWidth: 1,
        borderRadius: 6,
        ...springTransition("snappy"),
      }}
      class="h-[30px] shrink-0 flex-row items-center gap-1.5 px-2.5 motion-safe:transition motion-safe:duration-150 motion-safe:active:scale-[0.94]"
    >
      <Icon name="home" size={14} color={homeActive() ? theme().accentLabel : theme().textSecondary} />
      <Text class="text-xs font-medium" style={{ color: homeActive() ? theme().textPrimary : theme().textSecondary }}>主机库</Text>
    </View>
    <Scroll horizontal class="min-w-0 flex-1">
      <View class="flex-row items-center gap-1 pr-2">
        <Each of={tabs()}>{id => <TabItem id={id()} />}</Each>
        <If when={modal() === "connecting" && !!connection()}>
          <View class="h-[30px] max-w-[200px] flex-row items-center gap-2 rounded-[6px] px-3" style={{ backgroundColor: theme().bgSurfaceActive }}>
            <StatusDot color={connection()?.failure ? theme().danger : theme().accent} pulse={connection()?.failure ? undefined : "slow"} />
            <Text class="min-w-0 text-xs font-medium" style={{ color: theme().textPrimary, numberOfLines: 1 }}>{connection()?.host.name}</Text>
          </View>
        </If>
        <If when={!peer() && !identity()?.demo}>
          <Action small quiet icon="plus" label="" hint="新标签" disabled={!online() || busy()} onPress={() => connectSsh()} />
        </If>
      </View>
    </Scroll>
    <View class="flex-row items-center gap-1 pr-1">
      <If when={peer()}>
        <Action small label="返回本机" disabled={busy()} onPress={() => void run(() => switchDevice())} />
      </If>
      <If when={focused()}>
        <Action small quiet label="退出专注模式" onPress={() => focused.set(false)} />
      </If>
      <If when={identity()?.local}>
        <Action small quiet icon="settings" label="" hint="设置" selected={modal() === "preferences"} onPress={() => openTool("preferences")} />
      </If>
      <View style={themePop.style}>
        <Action
          small
          quiet
          icon={themeIcon()}
          label=""
          hint={"切换主题（当前：" + themeLabel(themeChoice()) + "）"}
          onPress={() => {
            setThemeChoice(nextThemeChoice(themeChoice()));
            void themePop.play({ spring: springs.bouncy, keyframes: { rotate: [-42, 0], scale: [0.82, 1] } });
          }}
        />
      </View>
    </View>
    <View class="flex-row items-center">
      <WindowControlButton kind="minimize" />
      <WindowControlButton kind="maximize" />
      <WindowControlButton kind="close" />
    </View>
  </View>;
}

function SidebarSection(p: { label: string; count?: number }) {
  return <View class="flex-row items-center gap-2 px-2">
    <Text class="text-[11px] font-semibold" style={{ color: theme().textMuted }}>{p.label}</Text>
    <View class="h-px flex-1" style={{ backgroundColor: theme().borderSubtle }} />
    <If when={p.count !== undefined}>
      <Text class="text-[11px]" style={{ color: theme().textMuted }}>{p.count}</Text>
    </If>
  </View>;
}

function SidebarToolItem(p: { id?: string; icon: IconName; label: string; count?: number; badge?: number; selected?: boolean; onPress: () => void }) {
  const hovered = signal(false);
  return <View
    testID={p.id}
    role="button"
    accessibilityLabel={p.label}
    onMouseEnter={() => hovered.set(true)}
    onMouseLeave={() => hovered.set(false)}
    onPress={p.onPress}
    style={{
      backgroundColor: p.selected ? theme().accentSoft : hovered() ? theme().bgSurfaceHover : "transparent",
      borderRadius: 6,
      ...springTransition("snappy"),
    }}
    class="h-8 flex-row items-center gap-2.5 px-2 motion-safe:transition-colors motion-safe:duration-150"
  >
    <Icon name={p.icon} size={15} color={p.selected ? theme().accentLabel : hovered() ? theme().textPrimary : theme().textSecondary} />
    <Text class="flex-1 text-xs font-medium" style={{ color: p.selected ? theme().textPrimary : theme().textSecondary, numberOfLines: 1 }}>
      {p.label}
    </Text>
    <If when={p.count !== undefined}>
      <Text class="text-[11px]" style={{ color: theme().textMuted }}>{p.count}</Text>
    </If>
    <If when={!!p.badge}>
      <Reveal enter="zoomIn">
        <View class="rounded-full px-1.5 py-0.5" style={{ backgroundColor: theme().accent }}>
          <Text class="text-[10px] font-semibold" style={{ color: theme().accentText }}>{p.badge}</Text>
        </View>
      </Reveal>
    </If>
  </View>;
}

function BackgroundSessionRow(p: { s: SessionSummary }) {
  const hovered = signal(false);
  return <View
    testID={"session-" + p.s.session_id}
    role="button"
    onMouseEnter={() => hovered.set(true)}
    onMouseLeave={() => hovered.set(false)}
    onPress={() => pickSession(p.s.session_id)}
    style={{ backgroundColor: hovered() ? theme().bgSurfaceHover : "transparent", borderRadius: 6 }}
    class="flex-row items-center gap-2.5 px-2 py-1.5 motion-safe:transition-colors motion-safe:duration-150"
  >
    <Icon name="terminal" size={15} color={theme().textSecondary} />
    <View class="min-w-0 flex-1 gap-0.5">
      <Text class="text-xs font-medium" style={{ color: theme().textPrimary, numberOfLines: 1 }}>
        {sessionTitles()[p.s.session_id] || p.s.name}
      </Text>
      <Text class="text-[11px]" style={{ color: p.s.recipient ? theme().amber : p.s.can_write ? theme().mint : theme().textMuted, numberOfLines: 1 }}>
        {sessionLabel(p.s, identity() ?? undefined)}
      </Text>
    </View>
    <StatusDot color={sessionDotColor(p.s)} size={6} />
  </View>;
}

function SidebarHostRow(p: { h: HostSummary; onOpen: () => void }) {
  const hovered = signal(false);
  const live = () => workspace().sessions.find(s => s.host_id === p.h.id && s.status === "live");
  return <View
    onMouseEnter={() => hovered.set(true)}
    onMouseLeave={() => hovered.set(false)}
    style={{
      backgroundColor: hovered() ? theme().bgSurfaceHover : "transparent",
      borderRadius: 7,
      ...springTransition("snappy"),
    }}
    class="flex-row items-center gap-1 pr-1 motion-safe:transition motion-safe:duration-150 motion-safe:active:scale-[0.98]"
  >
    <View
      role="button"
      testID={(showingSession() ? "host-" : "nav-host-") + p.h.id}
      class="min-w-0 flex-1 flex-row items-center gap-2.5 px-2 py-1.5"
      onPress={p.onOpen}
    >
      <View
        class="h-6 w-6 shrink-0 items-center justify-center rounded-[6px] border"
        style={{ backgroundColor: theme().bgSurface, borderColor: theme().borderSubtle }}
      >
        <Icon name={p.h.unlocked ? "host" : "lock"} size={13} color={live()?.can_write ? theme().mint : p.h.unlocked ? theme().accentLabel : theme().textMuted} />
      </View>
      <View class="min-w-0 flex-1 gap-0.5">
        <Text class="text-xs font-medium" style={{ color: theme().textPrimary, numberOfLines: 1 }}>{p.h.name}</Text>
        <Text class="text-[11px]" style={{ color: theme().textMuted, numberOfLines: 1 }}>
          {p.h.unlocked ? (peer() ? "对端已授权" : hostTarget(p.h)) : "已锁定"}
        </Text>
      </View>
    </View>
    <If when={!peer()}>
      <Action small quiet icon="more" label="" hint={"管理 " + p.h.name} id={(showingSession() ? "manage-" : "nav-manage-") + p.h.id} onPress={() => showPanel("host", p.h.id)} />
    </If>
  </View>;
}

function SidebarResizeHandle() {
  const dragging = signal(false);
  const hovered = signal(false);
  let startWidth = sidebarWidth();
  const responder = PanResponder.create({
    onStartShouldSetPanResponder: () => true,
    onMoveShouldSetPanResponder: () => true,
    onPanResponderGrant: () => {
      startWidth = sidebarWidth();
      dragging.set(true);
    },
    onPanResponderMove: (_, g) => {
      sidebarWidth.set(clampSidebarWidth(startWidth + g.dx));
    },
    onPanResponderRelease: (_, g) => {
      dragging.set(false);
      saveSidebarWidth(startWidth + g.dx);
    },
    onPanResponderTerminate: () => {
      dragging.set(false);
      saveSidebarWidth(sidebarWidth());
    },
  });
  return <View
    {...responder.panHandlers}
    onMouseEnter={() => hovered.set(true)}
    onMouseLeave={() => hovered.set(false)}
    accessibilityLabel="调整侧栏宽度"
    class="w-[5px] shrink-0 items-center justify-center"
    style={{ cursor: "col-resize", backgroundColor: theme().bgCanvas }}
  >
    <View
      class="rounded-full motion-safe:transition motion-safe:duration-150"
      style={{
        width: dragging() || hovered() ? 3 : 1,
        height: dragging() ? "100%" : hovered() ? 56 : "100%",
        backgroundColor: dragging() ? theme().accent : hovered() ? theme().accent : theme().border,
        ...springTransition("snappy"),
      }}
    />
  </View>;
}

function Sidebar() {
  const filter = signal("");
  const query = () => filter().trim().toLowerCase();
  const matches = computed(() => query() ? workspace().hosts.filter(host => matchesHost(host, query())) : []);
  const backgroundSessions = computed(() => {
    const open = new Set(tabs());
    return workspace().sessions.filter(s => s.status === "live" && !open.has(s.session_id));
  });
  const unread = () => waiting() + dueSoon().length;
  const enter = createMotion({ enter: springEnter({ opacity: [0, 1], translateX: [-16, 0] }, "gentle") });
  return <View class="shrink-0 flex-row" style={enter.style}>
    <View
      class="shrink-0 gap-2.5 p-2.5"
      style={{ width: sidebarWidth(), backgroundColor: theme().bgSidebar }}
    >
      <View class="flex-row items-center gap-1.5">
        <View
          class="h-8 min-w-0 flex-1 flex-row items-center gap-1.5 rounded-[7px] border px-2"
          style={{ backgroundColor: theme().bgInput, borderColor: theme().border }}
        >
          <Icon name="search" size={13} color={theme().textMuted} />
          <Input
            testID="sidebar-search"
            value={filter()}
            placeholder="搜索主机"
            accessibilityLabel="搜索主机"
            onChange={e => filter.set(e.value)}
            class="min-w-0 flex-1 text-xs"
            style={{ color: theme().textPrimary, placeholderColor: theme().textMuted }}
          />
          <If when={!!filter()}>
            <Action small quiet icon="close" label="" hint="清空主机搜索" pressEffect={false} onPress={() => filter.set("")} />
          </If>
        </View>
        <Action small quiet icon="refresh" label="" hint="重新加载" disabled={busy()} onPress={() => void bootstrap()} />
      </View>

      <If when={!peer() && !identity()?.demo}>
        <Action quiet id="new-ssh" icon="plus" label="新建 SSH 连接" pressEffect={false} onPress={() => connectSsh()} disabled={!online() || busy()} />
      </If>
      <If when={peer()}>
        <View class="rounded-[7px] border px-2.5 py-1.5" style={{ backgroundColor: theme().amberSoft, borderColor: theme().amberBorder }}>
          <Text class="text-[11px]" style={{ color: theme().amber }}>
            {identity()?.role === "observe" ? "当前身份仅可旁观" : "可按对端授予的权限操作"}
          </Text>
        </View>
      </If>

      <Scroll class="min-h-0 flex-1" testID="navigation">
        <View class="gap-3 pb-2">
          <View class="gap-0.5">
            <SidebarSection label="主机库" />
            <If when={canManageKeys()}>
              <SidebarToolItem icon="key" id="nav-keys" label="SSH 密钥" selected={modal() === "ssh-keys"} onPress={() => openTool("ssh-keys")} />
            </If>
            <Each of={hostFilters()} key={item => item.id}>{item =>
              <SidebarToolItem
                id={"nav-" + item().id}
                icon={item().icon}
                label={item().label}
                count={item().count}
                selected={!showingSession() && !isViewOpen() && !libraryGroup() && libraryFilter() === item().id}
                onPress={() => { filter.set(""); filterLibrary(item().id); }}
              />
            }</Each>
          </View>
          <If when={!!query()}>
            <View class="gap-1">
              <SidebarSection label="搜索结果" count={matches().length} />
              <Each of={matches()} key={h => h.id}>{h =>
                <SidebarHostRow h={h()} onOpen={() => {
                  const host = h();
                  filter.set("");
                  viewingHome.set(false);
                  openHost(host);
                }} />
              }</Each>
              <If when={!matches().length}>
                <Text class="px-2 py-1 text-xs" style={{ color: theme().textMuted }}>没有匹配的主机</Text>
              </If>
            </View>
          </If>
          <If when={!!backgroundSessions().length}>
            <View class="gap-1">
              <SidebarSection label="后台会话" count={backgroundSessions().length} />
              <Each of={backgroundSessions()} key={s => s.session_id}>{s => <BackgroundSessionRow s={s()} />}</Each>
            </View>
          </If>
        </View>
      </Scroll>

      <If when={!peer() && !!identity()?.local}>
        <View class="gap-0.5 border-t pt-2" style={{ borderColor: theme().border }}>
          <SidebarSection label="工具" />
          <View class="mt-1 gap-0.5">
            <SidebarToolItem icon="snippets" label="片段" selected={modal() === "snippets"} onPress={() => openTool("snippets")} />
            <If when={!identity()?.demo}>
              <SidebarToolItem icon="devices" id="devices" label="设备" selected={modal() === "devices"} onPress={() => openTool("devices")} />
            </If>
            <If when={collabMode() || !!unread() || collabExpanded() || ["inbox", "access", "log", "backups", "recovery", "extensions"].includes(modal())}>
              <SidebarToolItem icon="inbox" id="inbox" label="收件箱" badge={unread() || undefined} selected={modal() === "inbox"} onPress={() => openTool("inbox")} />
              <SidebarToolItem icon="access" label="授权" selected={modal() === "access" || ["backups", "recovery", "extensions"].includes(modal())} onPress={() => openTool("access")} />
              <SidebarToolItem icon="activity" label="活动" selected={modal() === "log"} onPress={() => openTool("log")} />
            </If>
            <If when={!collabMode() && !unread()}>
              <SidebarToolItem
                icon="handoff"
                label={collabExpanded() ? "收起协作与管理" : "协作与管理"}
                onPress={() => collabExpanded.set(!collabExpanded())}
              />
            </If>
          </View>
        </View>
      </If>
    </View>
    <SidebarResizeHandle />
  </View>;
}

function Inspector() {
  const enter = createMotion({ enter: springEnter({ opacity: [0, 1], translateX: [18, 0] }, "gentle") });
  return <Scroll
    class="w-[248px] shrink-0 border-l"
    style={{ borderColor: theme().border, backgroundColor: theme().bgSidebar, ...enter.style }}
  >
    <View class="gap-3 p-3.5">
      <View class="flex-row items-center justify-between">
        <Title text="会话信息" />
        <Action small quiet icon="close" label="" hint="收起详情" onPress={() => { animateLayout("shell"); inspector.set(false); }} />
      </View>
      <If when={activeSession()}>{s => <View class="gap-2.5">
        <View class="gap-1 rounded-[8px] border p-3" style={{ backgroundColor: theme().bgSurface, borderColor: theme().border }}>
          <View class="flex-row items-center gap-2">
            <StatusDot color={sessionDotColor(s())} pulse={sessionDotPulse(s())} size={7} />
            <Text class="flex-1 text-sm font-semibold" style={{ color: theme().textPrimary, numberOfLines: 1 }}>{s().name}</Text>
          </View>
          <Text class="text-xs" style={{ color: theme().textSecondary }}>{sessionLabel(s(), identity() ?? undefined)}</Text>
        </View>
        <View class="gap-1.5 rounded-[8px] border p-3" style={{ backgroundColor: theme().bgSurface, borderColor: theme().borderSubtle }}>
          <View class="flex-row justify-between"><Text class="text-xs" style={{ color: theme().textMuted }}>控制者</Text><Text class="text-xs font-medium" style={{ color: theme().textPrimary }}>{controllerLabel(s(), identity() ?? undefined)}</Text></View>
          <View class="flex-row justify-between"><Text class="text-xs" style={{ color: theme().textMuted }}>画面序列</Text><Text class="text-xs font-medium" style={{ color: theme().textPrimary }}>{activeFrame()?.seq ?? s().seq}</Text></View>
          <View class="flex-row justify-between"><Text class="text-xs" style={{ color: theme().textMuted }}>终端尺寸</Text><Text class="text-xs font-medium" style={{ color: theme().textPrimary }}>{s().cols + " × " + s().rows}</Text></View>
          <If when={s().private}><Text class="text-xs" style={{ color: theme().amber }}>私密会话</Text></If>
        </View>
        <If when={!!s().note}>
          <View selectable class="rounded-[8px] border p-2.5" style={{ backgroundColor: theme().amberSoft, borderColor: theme().amberBorder }}>
            <Text class="text-xs leading-5" style={{ color: theme().amber }}>{s().note}</Text>
          </View>
        </If>
        <SidebarSection label="最近事件" />
        <View class="gap-1">
          <Each of={activeFrame()?.events.slice(-8).reverse()}>{event =>
            <Text class="px-1 text-xs" style={{ color: theme().textMuted }}>
              {(event().actor.startsWith("owner@") ? "本人" : event().actor) + " · " + event().op}
            </Text>}
          </Each>
        </View>
      </View>}</If>
    </View>
  </Scroll>;
}

function MoreMenuRow(p: { label: string; icon?: IconName; danger?: boolean; disabled?: boolean; onPress: () => void }) {
  const hovered = signal(false);
  const fg = () => p.danger ? theme().danger : theme().textPrimary;
  return <View
    role="button"
    accessibilityLabel={p.label}
    disabled={!!p.disabled}
    onMouseEnter={() => hovered.set(true)}
    onMouseLeave={() => hovered.set(false)}
    onPress={() => { if (!p.disabled) p.onPress(); }}
    style={{
      backgroundColor: hovered() && !p.disabled ? (p.danger ? theme().dangerSoft : theme().bgSurfaceHover) : "transparent",
      borderRadius: 6,
      ...springTransition("snappy"),
    }}
    class={"h-8 flex-row items-center gap-2 px-2.5 motion-safe:transition motion-safe:duration-100 motion-safe:active:scale-[0.97] " + (p.disabled ? "opacity-40" : "")}
  >
    <If when={!!p.icon}><Icon name={p.icon!} size={14} color={p.danger ? theme().danger : theme().textSecondary} /></If>
    <Text class="text-xs font-medium" style={{ color: fg() }}>{p.label}</Text>
  </View>;
}

function Toolbar() {
  const live = () => activeFrame()?.status === "live" && !!activeStream()?.ready();
  const target = () => activeFrame()?.recipient;
  const hostUnlocked = () => workspace().hosts.some(h => h.id === activeFrame()?.host_id && h.unlocked);
  const moreOpen = signal(false);
  const act = (op: "claim" | "accept" | "takeover") => { const s = activeStream(); if (s) void control(s, op); };
  const pillColor = () => {
    const s = activeSession();
    return s ? sessionDotColor(s) : theme().textMuted;
  };
  const chooseMore = (fn: () => void) => {
    moreOpen.set(false);
    fn();
  };
  const showCollabBar = () => {
    const f = activeFrame();
    if (!f) return false;
    return collabMode() || !!f.recipient || !!f.claimed_by || !activeStream()?.writable() || (f.participants?.length ?? 0) > 1;
  };
  return <View class="h-9 shrink-0 flex-row items-center gap-1.5 px-0.5">
    <If when={showCollabBar() ? activeSession() : null}>{s =>
      <View
        class="h-7 flex-row items-center gap-1.5 rounded-[6px] border px-2.5 motion-safe:transition-colors motion-safe:duration-200"
        style={{ backgroundColor: theme().bgSurface, borderColor: theme().border }}
      >
        <StatusDot color={pillColor()} pulse={sessionDotPulse(s())} size={6} />
        <Text class="text-xs font-medium" style={{ color: theme().textPrimary }}>
          {"控制者  " + controllerLabel(s(), identity() ?? undefined)}
        </Text>
      </View>
    }</If>
    <If when={!showCollabBar() ? activeSession() : null}>{s =>
      <View class="h-7 flex-row items-center gap-2 px-1.5">
        <StatusDot color={sessionDotColor(s())} size={6} />
        <Text class="text-xs font-medium" style={{ color: theme().textSecondary }}>{s().name}</Text>
      </View>
    }</If>
    <View class="flex-1" />

    <If when={hostUnlocked()}>
      <View class="flex-row items-center gap-0.5 rounded-[7px] border p-0.5" style={{ backgroundColor: theme().bgShell, borderColor: theme().borderSubtle }}>
        <If when={!peer()}>
          <Action small quiet icon="folder" label="" hint="文件" selected={modal() === "files"} onPress={() => toggleDrawer("files")} />
        </If>
        <If when={collabMode()}>
          <Action small quiet icon="memory" label="" hint="记忆" selected={modal() === "memory"} onPress={() => toggleDrawer("memory")} />
        </If>
        <If when={!peer()}>
          <Action small quiet icon="cpu" label="" hint="资源" selected={modal() === "resources"} onPress={() => toggleDrawer("resources")} />
        </If>
        <Action small quiet icon="panelRight" label="" hint="详情" selected={inspecting()} onPress={() => {
          animateLayout("shell");
          if (isDrawerOpen() && !busy()) dismiss();
          inspector.set(!inspector());
          focused.set(false);
        }} />
      </View>
    </If>
    <If when={!hostUnlocked()}>
      <Action small quiet icon="panelRight" label="" hint="详情" selected={inspecting()} onPress={() => {
        animateLayout("shell");
        if (isDrawerOpen() && !busy()) dismiss();
        inspector.set(!inspector());
        focused.set(false);
      }} />
    </If>

    <If when={live() && !activeFrame()?.claimed_by && !!target() && (target() === identity()?.id || (identity()?.owner && target() === "owner"))}>
      <Action label="领取任务" small accent disabled={busy()} onPress={() => act("claim")} />
    </If>
    <If when={live() && !!activeFrame()?.claimed_by && activeFrame()?.claimed_by === identity()?.id}>
      <Action label="确认接手" small accent disabled={busy()} onPress={() => act("accept")} />
    </If>
    <If when={live() && !activeStream()?.writable() && identity()?.owner}>
      <Action label="接管终端" small accent disabled={busy()} onPress={() => act("takeover")} />
    </If>
    <If when={!peer() && live() && activeStream()?.writable() && !activeFrame()?.private && showCollabBar()}>
      <Action label="交接" id="handoff" small accent disabled={busy()} onPress={() => showPanel("handoff")} />
    </If>

    <Popover
      open={moreOpen()}
      onOpenChange={e => moreOpen.set(e.open)}
      placement="bottom"
      align="end"
      offset={6}
      popupStyle={{
        backgroundColor: theme().bgElevated,
        borderColor: theme().borderStrong,
        borderWidth: 1,
        borderRadius: 8,
        padding: 4,
        minWidth: 152,
      }}
      trigger={
        <View
          role="button"
          accessibilityLabel="更多操作"
          class="h-7 w-7 items-center justify-center rounded-[6px] border motion-safe:transition motion-safe:duration-150 motion-safe:active:scale-[0.92]"
          style={{
            backgroundColor: moreOpen() ? theme().bgSurfaceActive : theme().bgSurface,
            borderColor: moreOpen() ? theme().borderStrong : theme().border,
            ...springTransition("snappy"),
          }}
        >
          <Icon name="more" size={14} color={theme().textSecondary} />
        </View>
      }
    >
      <Reveal enter="fadeInDown" class="gap-0.5">
        <MoreMenuRow icon="split" label={panes().length === 2 ? "合并" : "分屏"} disabled={workspace().sessions.length < 2} onPress={() => chooseMore(() => { animateLayout("shell"); split(); })} />
        <MoreMenuRow icon="sparkle" label="专注模式" onPress={() => chooseMore(() => { animateLayout("shell"); focused.set(true); })} />
        <If when={identity()?.local && activeFrame()?.kind === "ssh" && !activeFrame()?.private}>
          <MoreMenuRow icon="active" label={activeSession()?.recording ? "录制中" : "录像"} onPress={() => chooseMore(() => showPanel("recordings"))} />
        </If>
        <If when={live() && identity()?.owner && !activeFrame()?.private}>
          <MoreMenuRow icon="handoff" label="协作" onPress={() => chooseMore(() => toggleDrawer("collab"))} />
        </If>
        <If when={live() && activeStream()?.writable()}>
          <View class="my-1 h-px" style={{ backgroundColor: theme().borderSubtle }} />
          <MoreMenuRow icon="close" label="断开 SSH" danger disabled={busy()} onPress={() => chooseMore(() => showPanel("disconnect"))} />
        </If>
      </Reveal>
    </Popover>
  </View>;
}

function SessionDialog() {
  const stream = activeStream()!;
  const epoch = stream.frame()?.epoch;
  const handing = modal() === "handoff";
  const to = signal("");
  const note = signal("");
  return <Panel mode="modal" title={handing ? "交接当前终端" : "结束当前会话"}>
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

function hostStateMeta(host: HostSummary) {
  const s = workspace().sessions.find(item => item.host_id === host.id && item.status === "live");
  if (s?.can_write) return { text: "你在控制", color: theme().mint, bg: theme().mintSoft, border: theme().mintBorder, pulse: "slow" as const };
  if (s?.recipient) return { text: "待接手", color: theme().amber, bg: theme().amberSoft, border: theme().amberBorder, pulse: "alert" as const };
  if (s) return { text: "活跃会话", color: theme().accentLabel, bg: theme().accentSoft, border: theme().accentBorder, pulse: undefined };
  return {
    text: host.unlocked ? "已保存" : "已锁定",
    color: theme().textMuted,
    bg: theme().bgShell,
    border: theme().borderSubtle,
    pulse: undefined,
  };
}

function HostContextMenu(p: { host: HostSummary; children: any }) {
  const open = signal(false);
  const runItem = (fn: () => void) => { open.set(false); fn(); };
  return <ContextMenu
    open={open()}
    onOpenChange={e => open.set(e.open)}
    popupStyle={{ backgroundColor: theme().bgElevated, borderColor: theme().borderStrong, borderWidth: 1, borderRadius: 8, padding: 4, minWidth: 152 }}
    trigger={p.children}
  >
    <View class="gap-0.5">
      <Action small quiet label="连接" onPress={() => runItem(() => { viewingHome.set(false); openHost(p.host); })} />
      <Action small quiet label="新建独立连接" onPress={() => runItem(() => { viewingHome.set(false); openHost(p.host, true); })} />
      <If when={!peer()}>
        <If when={!identity()?.demo}><Action small quiet icon="star" label={favorite(p.host.id) ? "取消收藏" : "收藏主机"}
          onPress={() => runItem(() => void run(() => setPreference("favorite." + p.host.id, !favorite(p.host.id))))} /></If>
        <Action small quiet label="编辑 / 管理主机" onPress={() => runItem(() => showPanel("host", p.host.id))} />
        <If when={!identity()?.demo}><Action small quiet label="选择执行设备" onPress={() => runItem(() => showPanel("executor", p.host.id))} /></If>
        <If when={hostReady(p.host)}>
          <Action small quiet label="文件 SFTP" onPress={() => runItem(() => showPanel("files", p.host.id))} />
        </If>
        <Action small quiet label="端口转发" onPress={() => runItem(() => showPanel("tunnels", p.host.id))} />
      </If>
    </View>
  </ContextMenu>;
}

function HostGridCard(p: { host: HostSummary }) {
  const hovered = signal(false);
  const meta = () => hostStateMeta(p.host);
  const cols = () => contentWidth() >= 920 ? "31.8%" : "48.6%";
  return <View style={{ width: cols() }}>
    <HostContextMenu host={p.host}>
    <View
      onMouseEnter={() => hovered.set(true)}
      onMouseLeave={() => hovered.set(false)}
      style={{
        borderRadius: 6,
        borderColor: hovered() ? theme().borderStrong : theme().border,
        backgroundColor: hovered() ? theme().bgSurfaceHover : theme().bgSurface,
      }}
      class="border p-3.5 motion-safe:transition-colors motion-safe:duration-150"
    >
      <View class="flex-row items-start justify-between gap-2">
        <View
          role="button"
          testID={"host-" + p.host.id}
          onPress={() => { viewingHome.set(false); openHost(p.host); }}
          class="min-w-0 flex-1 gap-3"
        >
          <View class="flex-row items-center gap-2.5">
            <View
              class="h-8 w-8 shrink-0 items-center justify-center rounded-[6px] border"
              style={{ backgroundColor: theme().bgShell, borderColor: theme().borderSubtle }}
            >
              <Icon name={p.host.unlocked ? "host" : "lock"} size={14} color={meta().color} />
            </View>
            <View class="min-w-0 flex-1 gap-0.5">
              <Text class="text-sm font-medium" style={{ color: theme().textPrimary, numberOfLines: 1 }}>{p.host.name}</Text>
              <Text class="text-xs" style={{ color: theme().textMuted, numberOfLines: 1 }}>{hostTarget(p.host)}</Text>
            </View>
          </View>
          <View class="flex-row items-center gap-2">
            <StatusDot color={meta().color} pulse={meta().pulse} size={6} />
            <Text class="text-xs" style={{ color: meta().color }}>{meta().text}</Text>
            <If when={!!p.host.group?.trim()}>
              <Text class="text-xs" style={{ color: theme().textMuted, numberOfLines: 1 }}>{"·  " + p.host.group}</Text>
            </If>
          </View>
        </View>
        <If when={!peer()}>
          <Action small quiet icon="more" label="" hint={"管理 " + p.host.name} id={"manage-" + p.host.id} pressEffect={false} onPress={() => showPanel("host", p.host.id)} />
        </If>
      </View>
    </View>
    </HostContextMenu>
  </View>;
}

function HostListRow(p: { host: HostSummary }) {
  const hovered = signal(false);
  const meta = () => hostStateMeta(p.host);
  return <View>
    <HostContextMenu host={p.host}>
    <View
      onMouseEnter={() => hovered.set(true)}
      onMouseLeave={() => hovered.set(false)}
      class="min-h-[54px] flex-row items-center gap-2 border-b px-2.5 py-2 motion-safe:transition-colors motion-safe:duration-150"
      style={{ borderColor: theme().borderSubtle, backgroundColor: hovered() ? theme().bgSurfaceHover : "transparent" }}
    >
      <View role="button" testID={"host-" + p.host.id} onPress={() => { viewingHome.set(false); openHost(p.host); }} class="min-w-0 flex-1 flex-row items-center gap-3">
        <View
          class="h-7 w-7 shrink-0 items-center justify-center rounded-[6px] border"
          style={{ backgroundColor: theme().bgShell, borderColor: theme().borderSubtle }}
        >
          <Icon name={p.host.unlocked ? "host" : "lock"} size={13} color={meta().color} />
        </View>
        <View class="min-w-0 flex-1 gap-0.5">
          <Text class="text-sm font-medium" style={{ color: theme().textPrimary, numberOfLines: 1 }}>{p.host.name}</Text>
          <Text class="text-xs" style={{ color: theme().textMuted, numberOfLines: 1 }}>{hostTarget(p.host)}</Text>
        </View>
      </View>
      <View class="w-[118px] flex-row items-center gap-2">
        <StatusDot color={meta().color} pulse={meta().pulse} size={6} />
        <Text class="text-xs" style={{ color: meta().color }}>{meta().text}</Text>
      </View>
      <If when={contentWidth() >= 760}>
        <View class="w-[140px]">
          <Text class="text-xs" style={{ color: p.host.group?.trim() ? theme().textSecondary : theme().textMuted, numberOfLines: 1 }}>
            {p.host.group?.trim() || "未分组"}
          </Text>
        </View>
      </If>
      <If when={!peer()}>
        <Action small quiet icon="more" label="" hint={"管理 " + p.host.name} id={"manage-" + p.host.id} pressEffect={false} onPress={() => showPanel("host", p.host.id)} />
      </If>
    </View>
    </HostContextMenu>
  </View>;
}

function HostLibrary() {
  const search = signal("");
  cleanup(() => libraryGroup.set(""));
  const groups = computed(() => [...new Set(workspace().hosts.map(h => h.group?.trim()).filter((value): value is string => !!value))]);
  const candidates = computed(() => {
    const q = search().trim().toLowerCase();
    const { active: live, handoff } = liveHosts();
    return workspace().hosts.filter(host => {
      if (libraryFilter() === "favorite" && !favorite(host.id)) return false;
      if (libraryFilter() === "recent" && !recent(host.id)) return false;
      if (libraryFilter() === "active" && !live.has(host.id)) return false;
      if (libraryFilter() === "handoff" && !handoff.has(host.id)) return false;
      if (libraryGroup() && host.group?.trim() !== libraryGroup()) return false;
      return !q || matchesHost(host, q);
    }).sort((a, b) => {
      if (libraryFilter() === "recent") return recent(b.id) - recent(a.id);
      const aLive = live.has(a.id);
      const bLive = live.has(b.id);
      if (aLive !== bLive) return aLive ? -1 : 1;
      return a.name.localeCompare(b.name, "zh-Hans");
    });
  });
  const quick = () => {
    const value = search().trim();
    if (!value || busy() || !online() || modal()) return;
    const exact = workspace().hosts.filter(h => h.name.toLowerCase() === value.toLowerCase() || hostTarget(h).toLowerCase() === value.toLowerCase());
    if (exact.length === 1 && !value.includes("@") && !value.includes(":") && !value.startsWith("ssh://")) {
      viewingHome.set(false);
      openHost(exact[0]);
    } else connectSsh(value);
  };
  const emptyMessage = () => {
    if (search().trim()) return "没有匹配的主机";
    if (libraryFilter() === "favorite") return "右键点击主机即可收藏";
    if (libraryFilter() === "recent") return "暂无连接记录";
    if (libraryFilter() === "active") return "暂无活跃主机";
    if (libraryFilter() === "handoff") return "暂无待接手的主机";
    if (libraryGroup()) return "这个分组暂无主机";
    if (peer()) return "暂无已授权的主机";
    return "添加第一台主机，或从其他 SSH 客户端导入。";
  };
  return <Scroll class="min-w-0 flex-1" style={{ backgroundColor: theme().bgCanvas }} testID="host-library">
    <View class="gap-4 px-5 py-4">
      <View class="flex-row items-center gap-3">
        <View class="min-w-0 flex-1 gap-0.5">
          <Text class="text-lg font-semibold" style={{ color: theme().textPrimary }}>主机库</Text>
        </View>
        <View class="flex-row items-center gap-0.5">
          <Action small quiet icon="list" label="" hint="列表视图" selected={libraryView() === "list"} pressEffect={false} onPress={() => libraryView.set("list")} />
          <Action small quiet icon="grid" label="" hint="网格视图" selected={libraryView() === "grid"} pressEffect={false} onPress={() => libraryView.set("grid")} />
        </View>
      </View>

      <View class="flex-row items-center gap-2">
        <View class="min-w-0 flex-1 flex-row items-center gap-2 rounded-[8px] border px-2.5" style={{ backgroundColor: theme().bgInput, borderColor: theme().border }}>
          <Icon name="search" size={15} color={theme().textMuted} />
          <Input
            testID="quick-ssh"
            autoFocus={!workspace().hosts.length}
            autoCorrect={false}
            autoCapitalize="none"
            autoComplete="off"
            value={search()}
            maxLength={400}
            placeholder="输入 用户名@主机:端口 或搜索主机"
            accessibilityLabel="搜索主机或 SSH 地址"
            style={{ color: theme().textPrimary, placeholderColor: theme().textMuted }}
            class="min-w-0 flex-1 py-2 text-sm"
            pasteMaxSize={0}
            onChange={e => search.set(e.value)}
            onSubmit={quick}
            submitBehavior="submit"
          />
        </View>
        <Action label="连接" accent pressEffect={false} disabled={!online() || busy() || !search().trim()} onPress={quick} />
        <Action small quiet icon="more" label="" hint="高级连接" pressEffect={false} onPress={() => connectSsh()} disabled={!online() || busy()} />
      </View>

      <View class="gap-2">
        <View class="flex-row flex-wrap items-center gap-3 border-b pb-1.5" style={{ borderColor: theme().border }}>
          <If when={!navigation()}>
            <Each of={hostFilters()} key={item => item.id}>{item => {
              const active = () => libraryFilter() === item().id && !libraryGroup();
              return <View
                role="button"
                testID={"filter-" + item().id}
                onPress={() => filterLibrary(item().id)}
                style={{ borderBottomWidth: 2, borderBottomColor: active() ? theme().accent : "transparent" }}
                class="h-8 flex-row items-center gap-1 px-0.5"
              >
                <Text class="text-xs font-medium" style={{ color: active() ? theme().accentLabel : theme().textSecondary }}>{item().label}</Text>
                <Text class="text-[11px]" style={{ color: active() ? theme().accentLabel : theme().textMuted }}>{item().count}</Text>
              </View>;
            }}</Each>
          </If>
          <Each of={groups()}>{name => {
            const active = () => libraryGroup() === name();
            return <View
              role="button"
              testID={"group-" + name()}
              onPress={() => { libraryFilter.set("all"); libraryGroup.set(active() ? "" : name()); }}
              style={{ borderBottomWidth: 2, borderBottomColor: active() ? theme().accent : "transparent" }}
              class="h-8 flex-row items-center px-0.5"
            >
              <Text class="max-w-[160px] text-xs" style={{ color: active() ? theme().accentLabel : theme().textSecondary, numberOfLines: 1 }}>{name()}</Text>
            </View>;
          }}</Each>
          <Text class="min-w-0 flex-1 text-xs" style={{ color: theme().textMuted, numberOfLines: 1 }}>
            {candidates().length + " 台主机"}
          </Text>
          <View class="flex-row items-center gap-1">
            <If when={!peer() && !identity()?.demo}>
              <Action small quiet icon="plus" id="add-host" label="添加主机" pressEffect={false} disabled={!online() || busy()} onPress={addHost} />
            </If>
            <HostExchangeActions />
          </View>
        </View>
        <If when={!!candidates().length && libraryView() === "grid"}>
          <View class="flex-row flex-wrap gap-2.5">
            <Each of={candidates()} key={host => host.id}>{host => <HostGridCard host={host()} />}</Each>
          </View>
        </If>
        <If when={!!candidates().length && libraryView() === "list"}>
          <Each of={candidates()} key={host => host.id}>{host => <HostListRow host={host()} />}</Each>
        </If>
        <If when={!candidates().length}>
          <View class="flex-row items-center gap-2 py-3">
            <Icon name="host" size={16} color={theme().textMuted} />
            <Note text={emptyMessage()} />
          </View>
        </If>
      </View>
    </View>
  </Scroll>;
}

function GlobalViews() {
  return <>
    <If when={modal() === "connecting" && !!connection()}>
      <Each of={connection() ? [connection()!] : []} key={attempt => attempt.id}>{attempt =>
        <ConnectionView attempt={attempt()} />}</Each>
    </If>
    <If when={modal() === "ssh-keys" && canManageKeys()}><KeyLibrary width={contentWidth()} /></If>
    <If when={modal() === "devices"}><Pairing /></If>
    <If when={modal() === "preferences"}><Preferences /></If>
    <If when={modal() === "backups"}><Backups /></If>
    <If when={modal() === "extensions"}><Extensions /></If>
    <If when={modal() === "recovery"}><RecoveryPanel /></If>
    <If when={modal() === "snippets" && !isSnippetDrawer()}><Snippets /></If>
    <If when={modal() === "access"}><Access /></If>
    <If when={modal() === "log"}><ActivityLog /></If>
    <If when={modal() === "inbox"}><Inbox /></If>
  </>;
}

function SessionDrawers() {
  return <>
    <If when={modal() === "host"}>
      <Each of={workspace().hosts.filter(h => h.id === panelHost())} key={h => h.id}>{h => <ManageHost host={h()} />}</Each>
    </If>
    <If when={modal() === "add-host"}><Connect /></If>
    <If when={modal() === "files"}><Files /></If>
    <If when={modal() === "memory"}><Memories /></If>
    <If when={modal() === "resources"}><Resources /></If>
    <If when={modal() === "collab"}><Collaboration /></If>
    <If when={isSnippetDrawer()}><Snippets /></If>
  </>;
}

function SplitDivider(p: { stacked: boolean }) {
  const dragging = signal(false);
  let startRatio = splitRatio();
  const responder = PanResponder.create({
    onStartShouldSetPanResponder: () => true,
    onMoveShouldSetPanResponder: () => true,
    onPanResponderGrant: () => { startRatio = splitRatio(); dragging.set(true); },
    onPanResponderMove: (_, g) => {
      const span = Math.max(240, p.stacked ? windowSize().height - 120 : contentWidth());
      const delta = p.stacked ? g.dy : g.dx;
      splitRatio.set(clampSplitRatio(startRatio + delta / span));
    },
    onPanResponderRelease: () => { dragging.set(false); saveSplitRatio(splitRatio()); },
    onPanResponderTerminate: () => { dragging.set(false); saveSplitRatio(splitRatio()); },
  });
  return <View
    {...responder.panHandlers}
    class={p.stacked ? "h-1.5 w-full shrink-0 items-center justify-center" : "h-full w-1.5 shrink-0 items-center justify-center"}
    style={{ cursor: p.stacked ? "row-resize" : "col-resize" }}
  >
    <View
      class="rounded-full"
      style={{
        width: p.stacked ? 48 : (dragging() ? 3 : 1),
        height: p.stacked ? (dragging() ? 3 : 1) : 48,
        backgroundColor: dragging() ? theme().accent : theme().border,
      }}
    />
  </View>;
}

function CommandPalette() {
  const query = signal("");
  const close = () => { paletteOpen.set(false); query.set(""); };
  const q = () => query().trim().toLowerCase();
  const match = (text: string) => !q() || text.toLowerCase().includes(q());
  const actions = () => [
    { id: "new-ssh", label: "新建 SSH 连接", run: () => connectSsh() },
    { id: "add-host", label: "添加主机", run: () => addHost() },
    { id: "ssh-keys", label: "SSH 密钥", run: () => showPanel("ssh-keys"), visible: canManageKeys() },
    { id: "import", label: "导入主机 · OpenSSH / CSV / JSON", run: () => showPanel("import"), visible: canExchangeHosts() },
    { id: "export", label: "导出主机 · OpenSSH / CSV / JSON", run: () => showPanel("export"), visible: canExchangeHosts() && !!workspace().hosts.length },
    { id: "snippets", label: "命令片段", run: () => showPanel("snippets") },
    { id: "theme", label: "切换主题（当前：" + themeLabel(themeChoice()) + "）", run: () => setThemeChoice(nextThemeChoice(themeChoice())) },
    { id: "collab", label: collabMode() ? "切回清爽 SSH 模式" : "开启完整协作模式", run: () => saveCollabMode(!collabMode()) },
    { id: "prefs", label: "桌面设置", run: () => showPanel("preferences") },
  ].filter(a => a.visible !== false && match(a.label));
  const matchedHosts = () => workspace().hosts.filter(h => match(h.name + " " + hostTarget(h) + " " + (h.tags ?? "")));
  const matchedSessions = () => workspace().sessions.filter(s => match(s.name + " " + (sessionTitles()[s.session_id] ?? "")));
  return <Panel mode="modal" title="命令面板" close={close}>
    <Input autoFocus value={query()} class={fieldClass} style={fieldStyle()} placeholder="搜索主机、会话或操作…" onChange={e => query.set(e.value)} />
    <If when={matchedHosts().length > 0}>
      <SidebarSection label="主机" count={matchedHosts().length} />
      <Each of={matchedHosts().slice(0, 8)}>{h => <Action small quiet label={h().name + "  ·  " + hostTarget(h())} onPress={() => { close(); viewingHome.set(false); openHost(h()); }} />}</Each>
    </If>
    <If when={matchedSessions().length > 0}>
      <SidebarSection label="会话" count={matchedSessions().length} />
      <Each of={matchedSessions().slice(0, 8)}>{s => <Action small quiet label={(sessionTitles()[s().session_id] || s().name) + " · " + sessionLabel(s(), identity() ?? undefined)} onPress={() => { close(); pickSession(s().session_id); }} />}</Each>
    </If>
    <If when={actions().length > 0}>
      <SidebarSection label="操作" />
      <Each of={actions()}>{a => <Action small quiet label={a().label} onPress={() => { close(); a().run(); }} />}</Each>
    </If>
  </Panel>;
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
    "ctrl+k": () => { if (!modal()) paletteOpen.set(!paletteOpen()); },
    "ctrl+f": () => { if (!modal() && !paletteOpen()) terminalTools()?.find(); },
    "ctrl+shift+c": () => { if (!modal()) terminalTools()?.copy(); },
    "ctrl+shift+v": () => { if (!modal()) terminalTools()?.paste(); },
    "ctrl+shift+w": () => { if (!modal() && selected()) closeTab(selected()!); },
    "ctrl+shift+t": () => { if (!modal()) connectSsh(); },
    "ctrl+shift+d": () => { if (!modal()) { animateLayout("shell"); split(); } },
    "ctrl+tab": () => {
      if (!modal() && tabs().length) {
        viewingHome.set(false);
        selectSession(tabs()[(tabs().indexOf(selected()!) + 1) % tabs().length]);
      }
    },
    "ctrl+=": () => fontSize.set(Math.min(26, fontSize() + 1)),
    "ctrl+-": () => fontSize.set(Math.max(10, fontSize() - 1)),
    "ctrl+0": () => fontSize.set(14),
  }, { when: "always", overFocused: true });
  const ready = () => online() && !busy() && (activeStream()?.ready() ?? true);
  return <View testID={ready() ? "workspace-ready" : undefined} class="flex-1" style={{ backgroundColor: theme().bgCanvas }}>
    <TitleBar />
    <If when={!!error() && !modal()}>
      <Reveal class="flex-row items-center gap-2 border-b px-3 py-2" enter="fadeInDown" duration={160}>
        <View class="flex-1 flex-row items-center gap-2 rounded-[6px] border px-3 py-1.5" style={{ backgroundColor: theme().dangerSoft, borderColor: theme().dangerBorder }}>
          <Text class="flex-1 text-xs" style={{ color: theme().danger }}>{error()}</Text>
          <If when={canQuery()}><Action small label="查询回执" onPress={() => void queryResult()} /></If>
          <Action small quiet label="知道了" onPress={clearError} />
        </View>
      </Reveal>
    </If>
    <View class="min-h-0 flex-1 flex-row">
      <If when={navigation()}><Sidebar /></If>
      <If when={isViewOpen()}><GlobalViews /></If>
      <If when={!isViewOpen()}>
        <View class="min-w-0 flex-1 gap-1.5 p-2" style={{ backgroundColor: theme().bgCanvas }}>
          <If when={showingSession()}>
            <If when={!focused()}><Toolbar /></If>
            <If when={streams().length === 2 && !paneMaximized()}>
              <View class={"min-h-0 flex-1 " + (stackPanes() ? "flex-col" : "flex-row")}>
                <View class="min-h-0 min-w-0" style={{ flexGrow: splitRatio(), flexBasis: 0 }}>
                  <TerminalPane stream={streams()[0]} />
                </View>
                <SplitDivider stacked={stackPanes()} />
                <View class="min-h-0 min-w-0" style={{ flexGrow: 1 - splitRatio(), flexBasis: 0 }}>
                  <TerminalPane stream={streams()[1]} />
                </View>
              </View>
            </If>
            <If when={streams().length !== 2 || !!paneMaximized()}>
              <View class="min-h-0 flex-1 flex-row">
                <Each of={paneMaximized() ? streams().filter(s => s.id === paneMaximized()) : streams()}>{s => <TerminalPane stream={s()} />}</Each>
              </View>
            </If>
          </If>
          <If when={!showingSession()}><HostLibrary /></If>
        </View>
        <If when={isDrawerOpen()}><SessionDrawers /></If>
        <If when={inspecting()}><Inspector /></If>
      </If>
    </View>
    <If when={modal() === "recordings"}><Recordings /></If>
    <If when={modal() === "tunnels" && !!currentHost()}><Tunnels /></If>
    <If when={modal() === "reminders"}><Reminders /></If>
    <If when={modal() === "handoff" || modal() === "disconnect"}><SessionDialog /></If>
    <If when={modal() === "new-host" || modal() === "unlock" || modal() === "retry-quick"}><Connect /></If>
    <If when={modal() === "fingerprint-changed"}>
      <Panel title="警告 · 主机指纹已变化">
        <If when={connection()}>{attempt => <Note text={hostTarget(attempt().host)} />}</If>
        <Note text="可能有人在冒充服务器。请通过可信渠道核实主机指纹后再连接。" />
        <Action label="知道了" onPress={dismiss} />
      </Panel>
    </If>
    <If when={modal() === "host-sessions"}><HostSessions /></If>
    <If when={modal() === "executor" && currentHost()}><Executor /></If>
    <If when={modal() === "import" && canExchangeHosts()}><ImportHosts /></If>
    <If when={modal() === "export" && canExchangeHosts()}><ExportHosts /></If>
    <If when={modal() === "auth-prompt" && !!pendingChallenge()}><AuthPromptDialog /></If>
    <If when={paletteOpen()}><CommandPalette /></If>
  </View>;
}
