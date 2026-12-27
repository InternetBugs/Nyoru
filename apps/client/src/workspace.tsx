import { Image, Notifications, PanResponder, Scroll, Text, View, cleanup, computed, createMotion, keymap, signal, windowSize } from "nsh";
import { Access, ActivityLog, Collaboration, Inbox } from "./access";
import { dueSoon, waiting } from "./alerts";
import { Input, ContextMenu, Menu, MenuItem, Popover } from "nsh/base";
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
import { MonitorDashboard } from "./monitor";
import { AuthPromptDialog, Connect, HostSessions, ManageHost, ImportHosts, currentHost } from "./hosts";
import { Reminders, Tunnels } from "./host-tools";
import { controllerLabel, hostReady, hostTags, hostTarget, sessionLabel, type HostSummary, type SessionSummary } from "./model";
import { TerminalPane, terminalTools } from "./terminal";
import { Preferences, setupTray } from "./preferences";
import {
  favorite, recent, setPreference, clampSidebarWidth, clampSplitRatio, collabMode, fontSize, saveCollabMode, saveSidebarWidth, saveSplitRatio, setThemeChoice, sidebarWidth, splitRatio,
} from "./settings";
import {
  hostTileIndex, islandStyle, nextThemeChoice, popupCardStyle, radii, surfaceCardStyle, theme, themeChoice, themeLabel,
} from "./theme";
import { animateLayout, hoverLift, springEnter, springTransition, springs } from "./motion";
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
const libraryTag = signal("");
const libraryView = signal<LibraryView>("grid");

const viewModals = new Set(["inbox", "access", "log", "devices", "preferences", "backups", "extensions", "recovery", "ssh-keys", "connecting", "monitor"]);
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
const shellGap = () => windowSize().width < 960 ? 6 : 10;
const contentWidth = () => windowSize().width - shellGap() * 2 - (navigation() ? sidebarWidth() + shellGap() : 0) - (inspecting() ? 256 + shellGap() : isDrawerOpen() ? 360 + shellGap() : 0);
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
  libraryTag.set("");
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
  const fg = () => hovered() && p.kind === "close" ? "#FFFFFF" : hovered() ? theme().textPrimary : theme().textSecondary;
  return <View
    desktop={{ windowControl: p.kind }}
    role="button"
    accessibilityLabel={label}
    onMouseEnter={() => hovered.set(true)}
    onMouseLeave={() => hovered.set(false)}
    style={{
      backgroundColor: bg(),
      borderRadius: radii.mini,
      borderCurve: "continuous",
      ...springTransition("snappy"),
    }}
    class="h-9 w-9 items-center justify-center motion-safe:transition motion-safe:duration-150 motion-safe:active:scale-[0.90]"
  >
    <Icon name={p.kind} size={p.kind === "minimize" ? 13 : 12} color={fg()} stroke={1.6} />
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
      backgroundColor: active() ? theme().bgSurface : hovered() ? theme().bgIsland : "transparent",
      borderColor: active() ? theme().border : hovered() ? theme().borderSubtle : "transparent",
      borderRadius: radii.pill,
      boxShadow: active() ? theme().shadowCard : undefined,
      ...springTransition("snappy"),
      ...enter.style,
    }}
    class="h-9 max-w-[214px] shrink-0 flex-row items-center gap-1 border pl-3 pr-1 motion-safe:transition motion-safe:duration-150 motion-safe:active:scale-[0.96]"
  >
    <View role="tab" testID={"tab-" + p.id} class="min-w-0 flex-1 flex-row items-center gap-2 py-1" onPress={() => pickSession(p.id)}>
      <If when={!!s()}><StatusDot color={sessionDotColor(s()!)} pulse={sessionDotPulse(s()!)} size={6} /></If>
      <Text class="text-xs font-medium" style={{ color: active() ? theme().textPrimary : theme().textSecondary, numberOfLines: 1 }}>
        {sessionTitles()[p.id] || s()?.name}
      </Text>
    </View>
    <Action label="" icon="close" id={"detach-" + p.id} hint="关闭标签" small quiet pill onPress={() => { animateLayout("list"); closeTab(p.id); }} />
  </View>;
}

function TitleBar() {
  const themePop = createMotion();
  const homeHovered = signal(false);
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
    class="h-11 shrink-0 flex-row items-center gap-2"
    style={{ paddingLeft: shellGap(), paddingRight: shellGap() }}
  >
    <Action
      quiet
      icon="panelLeft"
      label=""
      hint={navigation() ? "收起侧栏" : "打开导航"}
      selected={navigation()}
      onPress={toggleNav}
    />
    <View class="flex-row items-center gap-2 px-1">
      <Image src={logo} style={{ width: 24, height: 24, borderRadius: 7, borderCurve: "continuous" }} />
      <Text class="text-sm font-semibold" style={{ color: theme().textPrimary }}>Nyoru</Text>
      <If when={!online()}>
        <View
          class="rounded-full border px-2 py-0.5"
          style={{ backgroundColor: theme().amberSoft, borderColor: theme().amberBorder }}
        >
          <Text class="text-[11px] font-medium" style={{ color: theme().amber }}>{busy() ? "正在连接" : "后台未连接"}</Text>
        </View>
      </If>
      <If when={identity()?.demo}>
        <View
          class="rounded-full border px-2 py-0.5"
          style={{ backgroundColor: theme().amberSoft, borderColor: theme().amberBorder }}
        >
          <Text class="text-[11px] font-medium" style={{ color: theme().amber }}>演示 · 虚构数据</Text>
        </View>
      </If>
      <If when={peer()}>
        <View
          class="rounded-full border px-2 py-0.5"
          style={{ backgroundColor: theme().amberSoft, borderColor: theme().amberBorder }}
        >
          <Text class="text-[11px] font-medium" style={{ color: theme().amber }}>{"远端 · " + peerName()}</Text>
        </View>
      </If>
    </View>
    <View
      role="button"
      testID="home-tab"
      accessibilityLabel="主机库"
      onMouseEnter={() => homeHovered.set(true)}
      onMouseLeave={() => homeHovered.set(false)}
      onPress={goHome}
      style={{
        backgroundColor: homeActive() ? theme().bgSurface : homeHovered() ? theme().bgIsland : "transparent",
        borderColor: homeActive() ? theme().border : homeHovered() ? theme().borderSubtle : "transparent",
        borderWidth: 1,
        borderRadius: radii.pill,
        boxShadow: homeActive() ? theme().shadowCard : undefined,
        ...springTransition("snappy"),
      }}
      class="h-9 shrink-0 flex-row items-center gap-1.5 px-4 motion-safe:transition motion-safe:duration-150 motion-safe:active:scale-[0.95]"
    >
      <Icon name="home" size={16} color={homeActive() ? theme().accentLabel : theme().textSecondary} />
      <Text class="text-sm font-medium" style={{ color: homeActive() ? theme().textPrimary : theme().textSecondary }}>主机库</Text>
    </View>
    <Scroll horizontal class="min-w-0 flex-1">
      <View class="flex-row items-center gap-1.5 pr-2">
        <Each of={tabs()}>{id => <TabItem id={id()} />}</Each>
        <If when={modal() === "connecting" && !!connection()}>
          <View
            class="h-9 max-w-[200px] flex-row items-center gap-2 rounded-full border px-4"
            style={{ backgroundColor: theme().bgSurface, borderColor: theme().border, boxShadow: theme().shadowCard }}
          >
            <StatusDot color={connection()?.failure ? theme().danger : theme().accent} pulse={connection()?.failure ? undefined : "slow"} />
            <Text class="min-w-0 text-xs font-medium" style={{ color: theme().textPrimary, numberOfLines: 1 }}>{connection()?.host.name}</Text>
          </View>
        </If>
        <If when={!peer() && !identity()?.demo}>
          <Action quiet pill icon="plus" label="" hint="新标签" disabled={!online() || busy()} onPress={() => connectSsh()} />
        </If>
      </View>
    </Scroll>
    <View class="flex-row items-center gap-1">
      <If when={peer()}>
        <Action pill label="返回本机" disabled={busy()} onPress={() => void run(() => switchDevice())} />
      </If>
      <If when={focused()}>
        <Action quiet pill label="退出专注模式" onPress={() => focused.set(false)} />
      </If>
      <If when={identity()?.local}>
        <Action quiet pill icon="settings" label="" hint="设置" selected={modal() === "preferences"} onPress={() => openTool("preferences")} />
      </If>
      <View style={themePop.style}>
        <Action
          quiet
          pill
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
    <View class="ml-1 flex-row items-center gap-1">
      <WindowControlButton kind="minimize" />
      <WindowControlButton kind="maximize" />
      <WindowControlButton kind="close" />
    </View>
  </View>;
}

function SidebarSection(p: { label: string; count?: number }) {
  return <View class="flex-row items-center gap-2 px-2.5 pb-0.5 pt-1">
    <Text class="text-[11px] font-semibold" style={{ color: theme().textMuted }}>{p.label}</Text>
    <View class="flex-1" />
    <If when={p.count !== undefined}>
      <Text class="text-[11px]" style={{ color: theme().textMuted }}>{p.count}</Text>
    </If>
  </View>;
}

function SidebarToolItem(p: {
  id?: string; icon: IconName; label: string; count?: number; badge?: number; selected?: boolean;
} & ({ onPress: () => void; expanded?: never } | { expanded: boolean; onPress?: never })) {
  const hovered = signal(false);
  return <View
    testID={p.id}
    role="button"
    accessibilityLabel={p.label}
    accessibilityState={{ expanded: p.expanded }}
    focusVisibleStyle={{ borderColor: theme().accent }}
    onMouseEnter={() => hovered.set(true)}
    onMouseLeave={() => hovered.set(false)}
    onPress={p.onPress}
    style={{
      backgroundColor: p.selected ? theme().accentSoft : hovered() ? theme().bgSurfaceHover : "transparent",
      borderColor: p.selected ? theme().accentBorder : "transparent",
      borderWidth: 1,
      borderRadius: radii.control,
      borderCurve: "continuous",
      ...springTransition("snappy"),
    }}
    class="h-9 flex-row items-center gap-2.5 px-2.5 motion-safe:transition motion-safe:duration-150 motion-safe:active:scale-[0.97]"
  >
    <Icon name={p.icon} size={15} color={p.selected ? theme().accentLabel : hovered() ? theme().textPrimary : theme().textSecondary} />
    <Text class="flex-1 text-xs font-medium" style={{ color: p.selected ? theme().textPrimary : theme().textSecondary, numberOfLines: 1 }}>
      {p.label}
    </Text>
    <If when={p.count !== undefined}>
      <Text class="text-[11px]" style={{ color: p.selected ? theme().accentLabel : theme().textMuted }}>{p.count}</Text>
    </If>
    <If when={!!p.badge}>
      <Reveal enter="zoomIn">
        <View class="rounded-full px-1.5 py-0.5" style={{ backgroundColor: theme().accent }}>
          <Text class="text-[10px] font-semibold" style={{ color: theme().accentText }}>{p.badge}</Text>
        </View>
      </Reveal>
    </If>
    <If when={p.expanded !== undefined}>
      <View class="motion-safe:transition-transform motion-safe:duration-150" style={{ rotate: p.expanded ? 90 : -90, ...springTransition() }}>
        <Icon name="chevron" size={15} color={p.selected ? theme().accentLabel : theme().textMuted} />
      </View>
    </If>
  </View>;
}

const collabTools = [
  { id: "inbox", label: "收件箱", icon: "inbox" },
  { id: "access", label: "授权", icon: "access" },
  { id: "log", label: "活动", icon: "activity" },
] as const;
const currentCollabTool = computed(() => {
  const page = modal();
  if (["backups", "recovery", "extensions"].includes(page)) return "access";
  return collabTools.find(tool => tool.id === page)?.id;
});

function CollaborationMenu() {
  const open = signal(false);
  // Match the trigger inside the sidebar's 12px padding and 1px border.
  const menuWidth = () => sidebarWidth() - 2 * (12 + 1);
  return <Menu
    open={open()}
    onOpenChange={e => open.set(e.open)}
    presentation="popover"
    placement="top"
    align="start"
    offset={6}
    popupStyle={{ ...popupCardStyle(menuWidth()), boxShadow: theme().shadowCardHover }}
    popupClass="motion-safe:transition motion-safe:duration-150"
    popupStartingClass="motion-safe:opacity-0 motion-safe:translate-y-1"
    trigger={<SidebarToolItem icon="users" label="协作与管理" expanded={open()} selected={open() || !!currentCollabTool()} />}
  >
    <Each of={collabTools}>{tool =>
      <MenuItem
        testID={tool().id}
        accessibilityLabel={tool().label}
        onSelect={() => openTool(tool().id)}
        class="h-9 flex-row items-center gap-2.5 px-2.5"
        style={{ borderRadius: radii.control, borderCurve: "continuous" }}
        focusStyle={{ backgroundColor: theme().bgSurfaceHover }}
      >
        <Icon name={tool().icon} size={15} color={theme().textSecondary} />
        <Text class="flex-1 text-xs font-medium" style={{ color: theme().textPrimary }}>{tool().label}</Text>
        <If when={currentCollabTool() === tool().id}><Icon name="check" size={15} color={theme().accent} /></If>
      </MenuItem>
    }</Each>
  </Menu>;
}

function BackgroundSessionRow(p: { s: SessionSummary }) {
  const hovered = signal(false);
  return <View
    testID={"session-" + p.s.session_id}
    role="button"
    onMouseEnter={() => hovered.set(true)}
    onMouseLeave={() => hovered.set(false)}
    onPress={() => pickSession(p.s.session_id)}
    style={{
      backgroundColor: hovered() ? theme().bgSurfaceHover : "transparent",
      borderRadius: radii.control,
      borderCurve: "continuous",
      ...springTransition("snappy"),
    }}
    class="flex-row items-center gap-2.5 px-2.5 py-2 motion-safe:transition motion-safe:duration-150 motion-safe:active:scale-[0.98]"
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
    <StatusDot color={sessionDotColor(p.s)} pulse={sessionDotPulse(p.s)} size={6} />
  </View>;
}

function SidebarHostRow(p: { h: HostSummary; onOpen: () => void }) {
  const hovered = signal(false);
  const live = () => workspace().sessions.find(s => s.host_id === p.h.id && s.status === "live");
  const idx = hostTileIndex(p.h.id);
  return <View
    onMouseEnter={() => hovered.set(true)}
    onMouseLeave={() => hovered.set(false)}
    style={{
      backgroundColor: hovered() ? theme().bgSurfaceHover : "transparent",
      borderRadius: radii.control,
      borderCurve: "continuous",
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
        class="h-7 w-7 shrink-0 items-center justify-center"
        style={{
          backgroundColor: p.h.unlocked ? theme().hostTiles[idx] : theme().bgSurface,
          backgroundImage: p.h.unlocked ? theme().hostTileGradients[idx] : undefined,
          borderRadius: radii.mini,
          borderCurve: "continuous",
        }}
      >
        <Icon name={p.h.unlocked ? "host" : "lock"} size={13} color={p.h.unlocked ? "#FFFFFF" : theme().textMuted} />
      </View>
      <View class="min-w-0 flex-1 gap-0.5">
        <View class="flex-row items-center gap-1.5">
          <Text class="min-w-0 flex-1 text-xs font-medium" style={{ color: theme().textPrimary, numberOfLines: 1 }}>{p.h.name}</Text>
          <If when={!!live()}><StatusDot color={sessionDotColor(live()!)} size={5} /></If>
        </View>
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
    class="shrink-0 items-center justify-center"
    style={{ width: shellGap(), cursor: "col-resize" }}
  >
    <View
      class="rounded-full motion-safe:transition motion-safe:duration-150"
      style={{
        width: dragging() || hovered() ? 3 : 2,
        height: dragging() ? 72 : hovered() ? 48 : 28,
        opacity: dragging() || hovered() ? 1 : 0.35,
        backgroundColor: dragging() || hovered() ? theme().accent : theme().borderStrong,
        ...springTransition("snappy"),
      }}
    />
  </View>;
}

function Sidebar() {
  const filter = signal("");
  const searchFocused = signal(false);
  const query = () => filter().trim().toLowerCase();
  const matches = computed(() => query() ? workspace().hosts.filter(host => matchesHost(host, query())) : []);
  const backgroundSessions = computed(() => {
    const open = new Set(tabs());
    return workspace().sessions.filter(s => s.status === "live" && !open.has(s.session_id));
  });
  const unread = () => waiting() + dueSoon().length;
  const showCollabTools = () => collabMode() || unread() > 0;
  const enter = createMotion({ enter: springEnter({ opacity: [0, 1], translateX: [-14, 0], scale: [0.99, 1] }, "gentle") });
  return <View class="shrink-0 flex-row" style={enter.style}>
    <View
      class="shrink-0 gap-2.5 overflow-hidden p-3"
      style={{
        width: sidebarWidth(),
        ...islandStyle({ backgroundColor: theme().bgSidebar }),
      }}
    >
      <View class="flex-row items-center gap-1.5">
        <View
          class="h-9 min-w-0 flex-1 flex-row items-center gap-2 rounded-full border px-3 motion-safe:transition motion-safe:duration-150"
          style={{
            backgroundColor: theme().bgInput,
            borderColor: searchFocused() ? theme().accent : theme().borderSubtle,
            boxShadow: searchFocused() ? [{ x: 0, y: 0, blur: 0, spread: 2, color: theme().accentSoft }] : undefined,
          }}
        >
          <Icon name="search" size={13} color={searchFocused() ? theme().accentLabel : theme().textMuted} />
          <Input
            testID="sidebar-search"
            value={filter()}
            placeholder="搜索主机"
            accessibilityLabel="搜索主机"
            onFocus={() => searchFocused.set(true)}
            onBlur={() => searchFocused.set(false)}
            onChange={e => filter.set(e.value)}
            class="min-w-0 flex-1 text-xs"
            style={{ color: theme().textPrimary, placeholderColor: theme().textMuted }}
          />
          <If when={!!filter()}>
            <Action small quiet pill icon="close" label="" hint="清空主机搜索" onPress={() => filter.set("")} />
          </If>
        </View>
        <Action small quiet pill icon="refresh" label="" hint="重新加载" disabled={busy()} onPress={() => void bootstrap()} />
      </View>

      <If when={!peer() && !identity()?.demo}>
        <Action pill id="new-ssh" icon="plus" label="新建 SSH 连接" onPress={() => connectSsh()} disabled={!online() || busy()} />
      </If>
      <If when={peer()}>
        <View
          class="border px-3 py-2"
          style={{
            backgroundColor: theme().amberSoft,
            borderColor: theme().amberBorder,
            borderRadius: radii.control,
            borderCurve: "continuous",
          }}
        >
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
            <If when={!peer()}><SidebarToolItem icon="activity" id="nav-monitor" label="服务器监控" selected={modal() === "monitor"} onPress={() => openTool("monitor")} /></If>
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
                <Text class="px-2.5 py-1 text-xs" style={{ color: theme().textMuted }}>没有匹配的主机</Text>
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
        <View class="gap-0.5 border-t pt-2.5" style={{ borderColor: theme().borderSubtle }}>
          <SidebarSection label="工具" />
          <View class="mt-0.5 gap-0.5">
            <SidebarToolItem icon="snippets" label="片段" selected={modal() === "snippets"} onPress={() => openTool("snippets")} />
            <If when={!identity()?.demo}>
              <SidebarToolItem icon="devices" id="devices" label="设备" selected={modal() === "devices"} onPress={() => openTool("devices")} />
            </If>
            <If when={showCollabTools()}>
              <Each of={collabTools}>{tool =>
                <SidebarToolItem
                  id={tool().id} icon={tool().icon} label={tool().label}
                  badge={tool().id === "inbox" ? unread() : undefined}
                  selected={currentCollabTool() === tool().id}
                  onPress={() => openTool(tool().id)}
                />
              }</Each>
            </If>
            <If when={!showCollabTools()}><CollaborationMenu /></If>
          </View>
        </View>
      </If>
    </View>
    <SidebarResizeHandle />
  </View>;
}

function Inspector() {
  const enter = createMotion({ enter: springEnter({ opacity: [0, 1], translateX: [18, 0], scale: [0.99, 1] }, "gentle") });
  return <Scroll
    class="w-[256px] shrink-0 overflow-hidden"
    style={{ ...islandStyle({ backgroundColor: theme().bgSidebar }), ...enter.style }}
  >
    <View class="gap-3.5 p-4">
      <View class="flex-row items-center justify-between">
        <Title text="会话信息" />
        <Action small quiet pill icon="close" label="" hint="收起详情" onPress={() => { animateLayout("shell"); inspector.set(false); }} />
      </View>
      <If when={activeSession()}>{s => <View class="gap-3">
        <View class="gap-1.5 p-3.5" style={surfaceCardStyle()}>
          <View class="flex-row items-center gap-2">
            <StatusDot color={sessionDotColor(s())} pulse={sessionDotPulse(s())} size={7} />
            <Text class="flex-1 text-sm font-semibold" style={{ color: theme().textPrimary, numberOfLines: 1 }}>{s().name}</Text>
          </View>
          <Text class="text-xs" style={{ color: theme().textSecondary }}>{sessionLabel(s(), identity() ?? undefined)}</Text>
        </View>
        <View class="gap-2 p-3.5" style={surfaceCardStyle()}>
          <View class="flex-row justify-between"><Text class="text-xs" style={{ color: theme().textMuted }}>控制者</Text><Text class="text-xs font-medium" style={{ color: theme().textPrimary }}>{controllerLabel(s(), identity() ?? undefined)}</Text></View>
          <View class="flex-row justify-between"><Text class="text-xs" style={{ color: theme().textMuted }}>画面序列</Text><Text class="text-xs font-medium" style={{ color: theme().textPrimary }}>{activeFrame()?.seq ?? s().seq}</Text></View>
          <View class="flex-row justify-between"><Text class="text-xs" style={{ color: theme().textMuted }}>终端尺寸</Text><Text class="text-xs font-medium" style={{ color: theme().textPrimary }}>{s().cols + " × " + s().rows}</Text></View>
          <If when={s().private}><Text class="text-xs" style={{ color: theme().amber }}>私密会话</Text></If>
        </View>
        <If when={!!s().note}>
          <View
            selectable
            class="border p-3"
            style={{
              backgroundColor: theme().amberSoft,
              borderColor: theme().amberBorder,
              borderRadius: radii.card,
              borderCurve: "continuous",
            }}
          >
            <Text class="text-xs leading-5" style={{ color: theme().amber }}>{s().note}</Text>
          </View>
        </If>
        <SidebarSection label="最近事件" />
        <View class="gap-1.5">
          <Each of={activeFrame()?.events.slice(-8).reverse()}>{event =>
            <Text class="px-1.5 text-xs" style={{ color: theme().textMuted }}>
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
      borderRadius: 10,
      borderCurve: "continuous",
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
  return <View class="h-9 shrink-0 flex-row items-center gap-2 px-0.5">
    <If when={showCollabBar() ? activeSession() : null}>{s =>
      <View
        class="h-8 flex-row items-center gap-2 rounded-full border px-3 motion-safe:transition-colors motion-safe:duration-200"
        style={{ backgroundColor: theme().bgIsland, borderColor: theme().borderSubtle, boxShadow: theme().shadowCard }}
      >
        <StatusDot color={pillColor()} pulse={sessionDotPulse(s())} size={6} />
        <Text class="text-xs font-medium" style={{ color: theme().textPrimary }}>
          {"控制者  " + controllerLabel(s(), identity() ?? undefined)}
        </Text>
      </View>
    }</If>
    <If when={!showCollabBar() ? activeSession() : null}>{s =>
      <View
        class="h-8 flex-row items-center gap-2 rounded-full border px-3"
        style={{ backgroundColor: theme().bgIsland, borderColor: theme().borderSubtle, boxShadow: theme().shadowCard }}
      >
        <StatusDot color={sessionDotColor(s())} pulse={sessionDotPulse(s())} size={6} />
        <Text class="text-xs font-medium" style={{ color: theme().textSecondary }}>{sessionLabel(s(), identity() ?? undefined)}</Text>
      </View>
    }</If>
    <View class="flex-1" />

    <If when={hostUnlocked()}>
      <View
        class="flex-row items-center gap-0.5 rounded-full border p-1"
        style={{ backgroundColor: theme().bgIsland, borderColor: theme().borderSubtle, boxShadow: theme().shadowCard }}
      >
        <If when={!peer()}>
          <Action small quiet pill icon="folder" label="" hint="文件" selected={modal() === "files"} onPress={() => toggleDrawer("files")} />
        </If>
        <If when={collabMode()}>
          <Action small quiet pill icon="memory" label="" hint="记忆" selected={modal() === "memory"} onPress={() => toggleDrawer("memory")} />
        </If>
        <If when={!peer()}>
          <Action small quiet pill icon="cpu" label="" hint="资源" selected={modal() === "resources"} onPress={() => toggleDrawer("resources")} />
        </If>
        <Action small quiet pill icon="panelRight" label="" hint="详情" selected={inspecting()} onPress={() => {
          animateLayout("shell");
          if (isDrawerOpen() && !busy()) dismiss();
          inspector.set(!inspector());
          focused.set(false);
        }} />
      </View>
    </If>
    <If when={!hostUnlocked()}>
      <Action small quiet pill icon="panelRight" label="" hint="详情" selected={inspecting()} onPress={() => {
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
      popupStyle={popupCardStyle(160)}
      trigger={
        <View
          role="button"
          accessibilityLabel="更多操作"
          class="h-8 w-8 items-center justify-center rounded-full border motion-safe:transition motion-safe:duration-150 motion-safe:active:scale-[0.92]"
          style={{
            backgroundColor: moreOpen() ? theme().bgSurfaceActive : theme().bgIsland,
            borderColor: moreOpen() ? theme().borderStrong : theme().borderSubtle,
            boxShadow: theme().shadowCard,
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
    popupStyle={popupCardStyle(160)}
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
  const idx = hostTileIndex(p.host.id);
  const cols = () => contentWidth() >= 960 ? "31.9%" : contentWidth() >= 540 ? "48.6%" : "100%";
  const enter = createMotion({ enter: springEnter({ opacity: [0, 1], translateY: [6, 0], scale: [0.985, 1] }, "card") });
  return <View style={{ width: cols(), ...enter.style }}>
    <HostContextMenu host={p.host}>
    <View
      onMouseEnter={() => hovered.set(true)}
      onMouseLeave={() => hovered.set(false)}
      style={{
        ...surfaceCardStyle({ hovered: hovered() }),
        ...hoverLift(hovered(), -2),
      }}
      class="p-4 motion-safe:active:scale-[0.985]"
    >
      <View class="flex-row items-start justify-between gap-2">
        <View
          role="button"
          testID={"host-" + p.host.id}
          onPress={() => { viewingHome.set(false); openHost(p.host); }}
          class="min-w-0 flex-1 gap-3.5"
        >
          <View class="flex-row items-center gap-3">
            <View
              class="h-10 w-10 shrink-0 items-center justify-center"
              style={{
                backgroundColor: p.host.unlocked ? theme().hostTiles[idx] : theme().bgShell,
                backgroundImage: p.host.unlocked ? theme().hostTileGradients[idx] : undefined,
                borderRadius: radii.control,
                borderCurve: "continuous",
                boxShadow: p.host.unlocked
                  ? [{ x: 0, y: 1, blur: 0, spread: 0, color: "#FFFFFF38", inset: true }, { x: 0, y: 4, blur: 10, spread: -3, color: theme().hostTiles[idx] + "88" }]
                  : undefined,
                borderWidth: p.host.unlocked ? 0 : 1,
                borderColor: theme().borderSubtle,
              }}
            >
              <Icon name={p.host.unlocked ? "host" : "lock"} size={18} color={p.host.unlocked ? "#FFFFFF" : theme().textMuted} />
            </View>
            <View class="min-w-0 flex-1 gap-0.5">
              <Text class="text-sm font-semibold" style={{ color: theme().textPrimary, numberOfLines: 1 }}>{p.host.name}</Text>
              <Text class="text-xs" style={{ color: theme().textMuted, numberOfLines: 1 }}>{hostTarget(p.host)}</Text>
            </View>
          </View>
          <View class="flex-row flex-wrap items-center gap-1.5">
            <View
              class="flex-row items-center gap-1.5 rounded-full border px-2.5 py-0.5"
              style={{ backgroundColor: meta().bg, borderColor: meta().border }}
            >
              <StatusDot color={meta().color} pulse={meta().pulse} size={6} />
              <Text class="text-[11px] font-medium" style={{ color: meta().color }}>{meta().text}</Text>
            </View>
            <If when={!!p.host.group?.trim()}>
              <View
                class="rounded-full border px-2.5 py-0.5"
                style={{ backgroundColor: theme().bgShell, borderColor: theme().borderSubtle }}
              >
                <Text class="max-w-[110px] text-[11px]" style={{ color: theme().textSecondary, numberOfLines: 1 }}>{p.host.group}</Text>
              </View>
            </If>
            <If when={hostTags(p.host).length > 0}>
              <View
                class="rounded-full border px-2.5 py-0.5"
                style={{ backgroundColor: theme().bgShell, borderColor: theme().borderSubtle }}
              >
                <Text class="max-w-[180px] text-[11px]" style={{ color: theme().textMuted, numberOfLines: 1 }}>
                  {hostTags(p.host).slice(0, 3).map(tag => "#" + tag).join(" ") + (hostTags(p.host).length > 3 ? " +" + (hostTags(p.host).length - 3) : "")}
                </Text>
              </View>
            </If>
          </View>
        </View>
        <If when={!peer()}>
          <Action small quiet pill icon="more" label="" hint={"管理 " + p.host.name} id={"manage-" + p.host.id} onPress={() => showPanel("host", p.host.id)} />
        </If>
      </View>
    </View>
    </HostContextMenu>
  </View>;
}

function HostListRow(p: { host: HostSummary }) {
  const hovered = signal(false);
  const meta = () => hostStateMeta(p.host);
  const idx = hostTileIndex(p.host.id);
  const enter = createMotion({ enter: springEnter({ opacity: [0, 1], translateY: [5, 0] }, "card") });
  return <View style={enter.style}>
    <HostContextMenu host={p.host}>
    <View
      onMouseEnter={() => hovered.set(true)}
      onMouseLeave={() => hovered.set(false)}
      class="min-h-[58px] flex-row items-center gap-3 px-3.5 py-2.5 motion-safe:active:scale-[0.99]"
      style={{
        backgroundColor: hovered() ? theme().bgSurfaceHover : theme().bgSurface,
        borderColor: hovered() ? theme().borderStrong : theme().borderSubtle,
        borderWidth: 1,
        borderRadius: radii.card,
        borderCurve: "continuous",
        boxShadow: hovered() ? theme().shadowCardHover : theme().shadowCard,
        ...hoverLift(hovered(), -1),
      }}
    >
      <View role="button" testID={"host-" + p.host.id} onPress={() => { viewingHome.set(false); openHost(p.host); }} class="min-w-0 flex-1 flex-row items-center gap-3">
        <View
          class="h-9 w-9 shrink-0 items-center justify-center"
          style={{
            backgroundColor: p.host.unlocked ? theme().hostTiles[idx] : theme().bgShell,
            backgroundImage: p.host.unlocked ? theme().hostTileGradients[idx] : undefined,
            borderRadius: 11,
            borderCurve: "continuous",
            borderWidth: p.host.unlocked ? 0 : 1,
            borderColor: theme().borderSubtle,
          }}
        >
          <Icon name={p.host.unlocked ? "host" : "lock"} size={16} color={p.host.unlocked ? "#FFFFFF" : theme().textMuted} />
        </View>
        <View class="min-w-0 flex-1 gap-0.5">
          <Text class="text-sm font-semibold" style={{ color: theme().textPrimary, numberOfLines: 1 }}>{p.host.name}</Text>
          <Text class="text-xs" style={{ color: theme().textMuted, numberOfLines: 1 }}>{hostTarget(p.host)}</Text>
        </View>
      </View>
      <View
        class="flex-row items-center gap-1.5 rounded-full border px-2.5 py-1"
        style={{ backgroundColor: meta().bg, borderColor: meta().border }}
      >
        <StatusDot color={meta().color} pulse={meta().pulse} size={6} />
        <Text class="text-[11px] font-medium" style={{ color: meta().color }}>{meta().text}</Text>
      </View>
      <If when={contentWidth() >= 760}>
        <View class="w-[160px] items-end gap-0.5">
          <Text class="text-xs" style={{ color: p.host.group?.trim() ? theme().textSecondary : theme().textMuted, numberOfLines: 1 }}>
            {p.host.group?.trim() || "未分组"}
          </Text>
          <If when={hostTags(p.host).length > 0}>
            <Text class="max-w-full text-[11px]" style={{ color: theme().textMuted, numberOfLines: 1 }}>
              {hostTags(p.host).slice(0, 3).map(tag => "#" + tag).join(" ")}
            </Text>
          </If>
        </View>
      </If>
      <If when={!peer()}>
        <Action small quiet pill icon="more" label="" hint={"管理 " + p.host.name} id={"manage-" + p.host.id} onPress={() => showPanel("host", p.host.id)} />
      </If>
    </View>
    </HostContextMenu>
  </View>;
}

function FilterPill(p: { id?: string; label: string; count?: number; active: boolean; onPress: () => void }) {
  const hovered = signal(false);
  return <View
    role="button"
    testID={p.id}
    onMouseEnter={() => hovered.set(true)}
    onMouseLeave={() => hovered.set(false)}
    onPress={p.onPress}
    style={{
      backgroundColor: p.active ? theme().accentSoft : hovered() ? theme().bgSurfaceHover : theme().bgShell,
      borderColor: p.active ? theme().accentBorder : hovered() ? theme().border : theme().borderSubtle,
      borderWidth: 1,
      borderRadius: radii.pill,
      ...springTransition("snappy"),
    }}
    class="h-8 flex-row items-center gap-1.5 px-3 motion-safe:transition motion-safe:duration-150 motion-safe:active:scale-[0.95]"
  >
    <Text class="max-w-[160px] text-xs font-medium" style={{ color: p.active ? theme().accentLabel : theme().textSecondary, numberOfLines: 1 }}>{p.label}</Text>
    <If when={p.count !== undefined}>
      <Text class="text-[11px]" style={{ color: p.active ? theme().accentLabel : theme().textMuted }}>{p.count}</Text>
    </If>
  </View>;
}

function HostLibrary() {
  const search = signal("");
  const searchFocused = signal(false);
  cleanup(() => { libraryGroup.set(""); libraryTag.set(""); });
  const groups = computed(() => [...new Set(workspace().hosts.map(h => h.group?.trim()).filter((value): value is string => !!value))]);
  const tags = computed(() => [...new Set(workspace().hosts.flatMap(hostTags))]);
  const candidates = computed(() => {
    const q = search().trim().toLowerCase();
    const { active: live, handoff } = liveHosts();
    return workspace().hosts.filter(host => {
      if (libraryFilter() === "favorite" && !favorite(host.id)) return false;
      if (libraryFilter() === "recent" && !recent(host.id)) return false;
      if (libraryFilter() === "active" && !live.has(host.id)) return false;
      if (libraryFilter() === "handoff" && !handoff.has(host.id)) return false;
      if (libraryGroup() && host.group?.trim() !== libraryGroup()) return false;
      if (libraryTag() && !hostTags(host).includes(libraryTag())) return false;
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
    if (libraryTag()) return "这个标签暂无主机";
    if (peer()) return "暂无已授权的主机";
    return "添加第一台主机，或从其他 SSH 客户端导入。";
  };
  const enter = createMotion({ enter: springEnter({ opacity: [0, 1], translateY: [6, 0], scale: [0.992, 1] }, "gentle") });
  return <View class="min-w-0 flex-1 overflow-hidden" style={{ ...islandStyle(), ...enter.style }}>
    <Scroll class="min-h-0 flex-1" testID="host-library">
      <View class="gap-4 px-6 py-5">
        <View class="flex-row flex-wrap items-center gap-2.5">
          <View class="min-w-0 flex-1 flex-row items-center gap-2.5">
            <Text class="text-lg font-semibold" style={{ color: theme().textPrimary }}>主机库</Text>
            <View
              class="rounded-full border px-2.5 py-0.5"
              style={{ backgroundColor: theme().bgShell, borderColor: theme().borderSubtle }}
            >
              <Text class="text-[11px] font-medium" style={{ color: theme().textMuted }}>
                {candidates().length + " 台主机"}
              </Text>
            </View>
          </View>
          <View class="flex-row items-center gap-1.5">
            <If when={!peer() && !identity()?.demo}>
              <Action small quiet icon="plus" id="add-host" label="添加主机" disabled={!online() || busy()} onPress={addHost} />
            </If>
            <HostExchangeActions />
            <View
              class="flex-row items-center gap-0.5 rounded-full border p-1"
              style={{ backgroundColor: theme().bgShell, borderColor: theme().borderSubtle }}
            >
              <Action small quiet pill icon="grid" label="" hint="网格视图" selected={libraryView() === "grid"} onPress={() => libraryView.set("grid")} />
              <Action small quiet pill icon="list" label="" hint="列表视图" selected={libraryView() === "list"} onPress={() => libraryView.set("list")} />
            </View>
          </View>
        </View>

        <View class="flex-row items-center gap-2">
          <View
            class="h-11 min-w-0 flex-1 flex-row items-center gap-2.5 rounded-full border pl-4 pr-1.5 motion-safe:transition motion-safe:duration-150"
            style={{
              backgroundColor: theme().bgInput,
              borderColor: searchFocused() ? theme().accent : theme().border,
              boxShadow: searchFocused() ? [{ x: 0, y: 0, blur: 0, spread: 2, color: theme().accentSoft }] : undefined,
            }}
          >
            <Icon name="search" size={16} color={searchFocused() ? theme().accentLabel : theme().textMuted} />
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
              onFocus={() => searchFocused.set(true)}
              onBlur={() => searchFocused.set(false)}
              style={{ color: theme().textPrimary, placeholderColor: theme().textMuted }}
              class="min-w-0 flex-1 py-2 text-sm"
              pasteMaxSize={0}
              onChange={e => search.set(e.value)}
              onSubmit={quick}
              submitBehavior="submit"
            />
            <Action small label="连接" accent pill disabled={!online() || busy() || !search().trim()} onPress={quick} />
          </View>
          <Action small quiet pill icon="more" label="" hint="高级连接" onPress={() => connectSsh()} disabled={!online() || busy()} />
        </View>

        <View class="gap-3">
          <If when={!navigation() || groups().length > 0 || tags().length > 0}>
            <View class="flex-row flex-wrap items-center gap-2">
              <If when={!navigation()}>
                <Each of={hostFilters()} key={item => item.id}>{item =>
                  <FilterPill
                    id={"filter-" + item().id}
                    label={item().label}
                    count={item().count}
                    active={libraryFilter() === item().id && !libraryGroup() && !libraryTag()}
                    onPress={() => filterLibrary(item().id)}
                  />
                }</Each>
              </If>
              <Each of={groups()}>{name => {
                const active = () => libraryGroup() === name();
                return <FilterPill
                  id={"group-" + name()}
                  label={name()}
                  active={active()}
                  onPress={() => { libraryFilter.set("all"); libraryTag.set(""); libraryGroup.set(active() ? "" : name()); }}
                />;
              }}</Each>
              <Each of={tags()}>{name => {
                const active = () => libraryTag() === name();
                return <FilterPill
                  id={"tag-" + name()}
                  label={"#" + name()}
                  active={active()}
                  onPress={() => { libraryFilter.set("all"); libraryGroup.set(""); libraryTag.set(active() ? "" : name()); }}
                />;
              }}</Each>
            </View>
          </If>
          <If when={!!candidates().length && libraryView() === "grid"}>
            <View class="flex-row flex-wrap gap-3">
              <Each of={candidates()} key={host => host.id}>{host => <HostGridCard host={host()} />}</Each>
            </View>
          </If>
          <If when={!!candidates().length && libraryView() === "list"}>
            <View class="gap-2">
              <Each of={candidates()} key={host => host.id}>{host => <HostListRow host={host()} />}</Each>
            </View>
          </If>
          <If when={!candidates().length}>
            <View
              class="flex-row items-center gap-3 px-4 py-5"
              style={surfaceCardStyle()}
            >
              <View
                class="h-9 w-9 items-center justify-center rounded-full"
                style={{ backgroundColor: theme().accentSoft }}
              >
                <Icon name="host" size={16} color={theme().accentLabel} />
              </View>
              <Note text={emptyMessage()} />
            </View>
          </If>
        </View>
      </View>
    </Scroll>
  </View>;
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
    <If when={modal() === "monitor"}><MonitorDashboard /></If>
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
  const hovered = signal(false);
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
    onMouseEnter={() => hovered.set(true)}
    onMouseLeave={() => hovered.set(false)}
    class="shrink-0 items-center justify-center"
    style={{
      width: p.stacked ? "100%" : shellGap(),
      height: p.stacked ? shellGap() : "100%",
      cursor: p.stacked ? "row-resize" : "col-resize",
    }}
  >
    <View
      class="rounded-full motion-safe:transition motion-safe:duration-150"
      style={{
        width: p.stacked ? (dragging() || hovered() ? 60 : 36) : (dragging() || hovered() ? 3 : 2),
        height: p.stacked ? (dragging() || hovered() ? 3 : 2) : (dragging() || hovered() ? 60 : 36),
        opacity: dragging() || hovered() ? 1 : 0.4,
        backgroundColor: dragging() || hovered() ? theme().accent : theme().borderStrong,
        ...springTransition("snappy"),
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
  const matchedHosts = () => workspace().hosts.filter(h => match(h.name + " " + hostTarget(h) + " " + (h.tags ?? "") + " " + (h.group ?? "")));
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
  return <View
    testID={ready() ? "workspace-ready" : undefined}
    class="flex-1"
    style={{ backgroundColor: theme().bgCanvas, backgroundImage: theme().bgCanvasGlow }}
  >
    <TitleBar />
    <If when={!!error() && !modal()}>
      <Reveal class="flex-row items-center gap-2 pb-2" enter="fadeInDown" duration={160}>
        <View
          class="flex-1 flex-row items-center gap-2 border px-3.5 py-2"
          style={{
            marginHorizontal: shellGap(),
            backgroundColor: theme().dangerSoft,
            borderColor: theme().dangerBorder,
            borderRadius: radii.control,
            borderCurve: "continuous",
          }}
        >
          <Text class="flex-1 text-xs" style={{ color: theme().danger }}>{error()}</Text>
          <If when={canQuery()}><Action small label="查询回执" onPress={() => void queryResult()} /></If>
          <Action small quiet label="知道了" onPress={clearError} />
        </View>
      </Reveal>
    </If>
    <View
      class="min-h-0 flex-1 flex-row"
      style={{ paddingHorizontal: shellGap(), paddingBottom: shellGap() }}
    >
      <If when={navigation()}><Sidebar /></If>
      <View class="min-h-0 min-w-0 flex-1 flex-row" style={{ gap: shellGap() }}>
        <If when={isViewOpen()}><GlobalViews /></If>
        <If when={!isViewOpen()}>
          <If when={showingSession()}>
            <View class="min-h-0 min-w-0 flex-1" style={{ gap: Math.max(6, shellGap() - 2) }}>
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
            </View>
          </If>
          <If when={!showingSession()}><HostLibrary /></If>
          <If when={isDrawerOpen()}><SessionDrawers /></If>
          <If when={inspecting()}><Inspector /></If>
        </If>
      </View>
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
