import { Canvas, Clipboard, Path2D, Scroll, Text, View, cleanup, createMotion, keymap, reduceMotion, signal, windowSize, type JSX, type ViewStyle } from "nsh";
import { Dialog, Input } from "nsh/base";
import { busy, dismiss, error, report } from "./session-state";
import { springEnter, springTransition, springs } from "./motion";
import { islandStyle, radii, surfaceCardStyle, theme } from "./theme";

export type IconName =
  | "star" | "home" | "hosts" | "host" | "active" | "handoff" | "users" | "snippets" | "inbox" | "access"
  | "activity" | "devices" | "terminal" | "plus" | "more" | "chevron" | "chevronLeft" | "minimize"
  | "maximize" | "close" | "search" | "settings" | "panelLeft" | "panelRight"
  | "refresh" | "moon" | "sun" | "monitor" | "folder" | "lock" | "unlock" | "check"
  | "split" | "grid" | "list" | "upload" | "download" | "shield" | "cpu" | "memory" | "sparkle" | "key" | "plug";

// Lucide-inspired 24x24 single-weight rounded stroke icons.
const iconPathData: Record<IconName, string> = {
  check: "M4 12l5 5L20 6",
  star: "M12 3l2.8 5.8 6.3.9-4.6 4.5 1.1 6.3-5.6-3-5.6 3 1.1-6.3-4.6-4.5 6.3-.9z",
  plug: "M14 3v5 M9 3v5 M5 8h14 M6.5 8v3a5.5 5.5 0 0 0 11 0V8 M12 16.5V21",
  key: "M14 13a5.5 5.5 0 1 0-3-3L3 18v3h4v-3h3v-2z M16.5 7.5h.01",
  home: "M3 10.5 12 3l9 7.5V20a1.5 1.5 0 0 1-1.5 1.5H15v-6a1 1 0 0 0-1-1h-4a1 1 0 0 0-1 1v6H4.5A1.5 1.5 0 0 1 3 20z",
  hosts: "M4 5.5A1.5 1.5 0 0 1 5.5 4h4A1.5 1.5 0 0 1 11 5.5v4A1.5 1.5 0 0 1 9.5 11h-4A1.5 1.5 0 0 1 4 9.5z M13 5.5A1.5 1.5 0 0 1 14.5 4h4A1.5 1.5 0 0 1 20 5.5v4a1.5 1.5 0 0 1-1.5 1.5h-4A1.5 1.5 0 0 1 13 9.5z M4 14.5A1.5 1.5 0 0 1 5.5 13h4a1.5 1.5 0 0 1 1.5 1.5v4A1.5 1.5 0 0 1 9.5 20h-4A1.5 1.5 0 0 1 4 18.5z M13 14.5a1.5 1.5 0 0 1 1.5-1.5h4a1.5 1.5 0 0 1 1.5 1.5v4a1.5 1.5 0 0 1-1.5 1.5h-4a1.5 1.5 0 0 1-1.5-1.5z",
  host: "M3 5.5A1.5 1.5 0 0 1 4.5 4h15A1.5 1.5 0 0 1 21 5.5v4a1.5 1.5 0 0 1-1.5 1.5h-15A1.5 1.5 0 0 1 3 9.5z M3 14.5A1.5 1.5 0 0 1 4.5 13h15a1.5 1.5 0 0 1 1.5 1.5v4a1.5 1.5 0 0 1-1.5 1.5h-15A1.5 1.5 0 0 1 3 18.5z M7 7.5h.01 M7 16.5h.01 M11 7.5h6 M11 16.5h6",
  active: "M2.5 12H6l2.5-6.5L13 18.5l2.5-6.5H21.5",
  handoff: "M4 8.5h15.5 M16 5l3.5 3.5L16 12 M20 15.5H4.5 M8 12l-3.5 3.5L8 19",
  users: "M12.5 8a3.5 3.5 0 1 1-7 0 3.5 3.5 0 1 1 7 0 M2.5 20v-1.5a4 4 0 0 1 4-4h5a4 4 0 0 1 4 4V20 M16 4.7a3.5 3.5 0 0 1 0 6.6 M18 14.6a4 4 0 0 1 3.5 4V20",
  snippets: "M8.5 7 3.5 12l5 5 M15.5 7l5 5-5 5 M13.5 4.5l-3 15",
  inbox: "M4 13h4.5l1.8 2.8h3.4L15.5 13H20 M4 13 6.2 5.4A2 2 0 0 1 8.1 4h7.8a2 2 0 0 1 1.9 1.4L20 13v5.5a1.5 1.5 0 0 1-1.5 1.5h-13A1.5 1.5 0 0 1 4 18.5z",
  access: "M12 3 19.5 6v5.8c0 4.6-3.1 7.7-7.5 9.2-4.4-1.5-7.5-4.6-7.5-9.2V6z M9 12l2.1 2.1L15.2 10",
  activity: "M12 20.5a8.5 8.5 0 1 0 0-17 8.5 8.5 0 0 0 0 17z M12 7.5v4.8l3.2 2",
  devices: "M3.5 5.5A1.5 1.5 0 0 1 5 4h9.5A1.5 1.5 0 0 1 16 5.5v8a1.5 1.5 0 0 1-1.5 1.5H5a1.5 1.5 0 0 1-1.5-1.5z M7.5 18.5h4.5 M9.75 15v3.5 M17.5 9.5A1.5 1.5 0 0 1 19 8h1a1.5 1.5 0 0 1 1.5 1.5v8A1.5 1.5 0 0 1 20 19h-1a1.5 1.5 0 0 1-1.5-1.5z M19.5 16.5h.01",
  terminal: "M4 5.5A1.5 1.5 0 0 1 5.5 4h13A1.5 1.5 0 0 1 20 5.5v13a1.5 1.5 0 0 1-1.5 1.5h-13A1.5 1.5 0 0 1 4 18.5z M7.5 9.5 10.5 12l-3 2.5 M12.5 15h4",
  plus: "M12 5v14 M5 12h14",
  more: "M6 12h.01 M12 12h.01 M18 12h.01",
  chevron: "M9.5 6 15.5 12l-6 6",
  chevronLeft: "M14.5 6 8.5 12l6 6",
  minimize: "M6 12h12",
  maximize: "M6.5 6.5h11v11h-11z",
  close: "M6.5 6.5l11 11 M17.5 6.5l-11 11",
  search: "M11 18a7 7 0 1 0 0-14 7 7 0 0 0 0 14z M20 20l-4-4",
  settings: "M12 15a3 3 0 1 0 0-6 3 3 0 0 0 0 6z M19.4 15a1.65 1.65 0 0 0 .33 1.82l.06.06a2 2 0 1 1-2.83 2.83l-.06-.06a1.65 1.65 0 0 0-1.82-.33 1.65 1.65 0 0 0-1 1.51V21a2 2 0 1 1-4 0v-.09a1.65 1.65 0 0 0-1-1.51 1.65 1.65 0 0 0-1.82.33l-.06.06a2 2 0 1 1-2.83-2.83l.06-.06a1.65 1.65 0 0 0 .33-1.82 1.65 1.65 0 0 0-1.51-1H3a2 2 0 1 1 0-4h.09a1.65 1.65 0 0 0 1.51-1 1.65 1.65 0 0 0-.33-1.82l-.06-.06a2 2 0 1 1 2.83-2.83l.06.06a1.65 1.65 0 0 0 1.82.33H9a1.65 1.65 0 0 0 1-1.51V3a2 2 0 1 1 4 0v.09a1.65 1.65 0 0 0 1 1.51 1.65 1.65 0 0 0 1.82-.33l.06-.06a2 2 0 1 1 2.83 2.83l-.06.06a1.65 1.65 0 0 0-.33 1.82V9c.26.6.85 1 1.51 1H21a2 2 0 1 1 0 4h-.09c-.66 0-1.25.4-1.51 1z",
  panelLeft: "M4 5.5A1.5 1.5 0 0 1 5.5 4h13A1.5 1.5 0 0 1 20 5.5v13a1.5 1.5 0 0 1-1.5 1.5h-13A1.5 1.5 0 0 1 4 18.5z M9.5 4v16",
  panelRight: "M4 5.5A1.5 1.5 0 0 1 5.5 4h13A1.5 1.5 0 0 1 20 5.5v13a1.5 1.5 0 0 1-1.5 1.5h-13A1.5 1.5 0 0 1 4 18.5z M14.5 4v16",
  refresh: "M20 11a8 8 0 1 0-2.3 5.7 M20 5v6h-6",
  moon: "M19.5 14.2A7.8 7.8 0 1 1 9.8 4.5a6.2 6.2 0 0 0 9.7 9.7z",
  sun: "M12 16a4 4 0 1 0 0-8 4 4 0 0 0 0 8z M12 3v2 M12 19v2 M4.9 4.9l1.4 1.4 M17.7 17.7l1.4 1.4 M3 12h2 M19 12h2 M4.9 19.1l1.4-1.4 M17.7 6.3l1.4-1.4",
  monitor: "M3 5.5A1.5 1.5 0 0 1 4.5 4h15A1.5 1.5 0 0 1 21 5.5v9a1.5 1.5 0 0 1-1.5 1.5h-15A1.5 1.5 0 0 1 3 14.5z M8 20h8 M12 16v4",
  folder: "M3.5 6.5A1.5 1.5 0 0 1 5 5h4.2l1.8 2H19a1.5 1.5 0 0 1 1.5 1.5v9A1.5 1.5 0 0 1 19 19H5a1.5 1.5 0 0 1-1.5-1.5z",
  lock: "M6 11h12a1.5 1.5 0 0 1 1.5 1.5v6A1.5 1.5 0 0 1 18 20H6a1.5 1.5 0 0 1-1.5-1.5v-6A1.5 1.5 0 0 1 6 11z M8 11V8a4 4 0 1 1 8 0v3",
  unlock: "M6 11h12a1.5 1.5 0 0 1 1.5 1.5v6A1.5 1.5 0 0 1 18 20H6a1.5 1.5 0 0 1-1.5-1.5v-6A1.5 1.5 0 0 1 6 11z M8 11V8a4 4 0 0 1 7.6-1.7",
  split: "M4 5.5A1.5 1.5 0 0 1 5.5 4h13A1.5 1.5 0 0 1 20 5.5v13a1.5 1.5 0 0 1-1.5 1.5h-13A1.5 1.5 0 0 1 4 18.5z M12 4v16",
  grid: "M4 4h6.5v6.5H4z M13.5 4H20v6.5h-6.5z M4 13.5h6.5V20H4z M13.5 13.5H20V20h-6.5z",
  list: "M8 6h12 M8 12h12 M8 18h12 M4 6h.01 M4 12h.01 M4 18h.01",
  upload: "M12 15V4 M7.5 8.5 12 4l4.5 4.5 M4 16.5v2A1.5 1.5 0 0 0 5.5 20h13a1.5 1.5 0 0 0 1.5-1.5v-2",
  download: "M12 4v11 M7.5 10.5 12 15l4.5-4.5 M4 16.5v2A1.5 1.5 0 0 0 5.5 20h13a1.5 1.5 0 0 0 1.5-1.5v-2",
  shield: "M12 3 19.5 6v5.8c0 4.6-3.1 7.7-7.5 9.2-4.4-1.5-7.5-4.6-7.5-9.2V6z",
  cpu: "M7 7h10v10H7z M10 10h4v4h-4z M9.5 4v3 M14.5 4v3 M9.5 17v3 M14.5 17v3 M4 9.5h3 M4 14.5h3 M17 9.5h3 M17 14.5h3",
  memory: "M5 5.5A1.5 1.5 0 0 1 6.5 4H19v16H6.5A1.5 1.5 0 0 1 5 18.5z M8.5 8.5h7 M8.5 12.5h5",
  sparkle: "M12 3.5l1.9 5.6 5.6 1.9-5.6 1.9L12 18.5l-1.9-5.6-5.6-1.9 5.6-1.9z",
};

const iconPaths = new Map<IconName, Path2D>();
function iconPath(name: IconName) {
  let path = iconPaths.get(name);
  if (!path) {
    path = new Path2D(iconPathData[name]);
    iconPaths.set(name, path);
  }
  return path;
}

export function Icon(p: { name: IconName; size?: number; color?: string; stroke?: number }) {
  const size = p.size ?? 16;
  const stroke = p.stroke ?? (p.name === "more" ? 2.25 : 1.75);
  return <Canvas style={{ width: size, height: size, pointerEvents: "none" }} draw={(cx, canvas) => {
    const scale = Math.min(canvas.width, canvas.height) / 24;
    cx.save();
    cx.scale(scale, scale);
    cx.strokeStyle = p.color ?? theme().textSecondary;
    cx.lineWidth = stroke;
    cx.lineCap = "round";
    cx.lineJoin = "round";
    cx.stroke(iconPath(p.name));
    cx.restore();
  }} />;
}

export function StatusDot(p: { color: string; size?: number; pulse?: "slow" | "alert" }) {
  const size = p.size ?? 7;
  const active = () => !!p.pulse && !reduceMotion();
  return <View style={{ width: size, height: size }} class="relative shrink-0 items-center justify-center">
    <If when={active()}>
      <View
        style={{
          width: size,
          height: size,
          borderRadius: size / 2,
          backgroundColor: p.color,
          opacity: p.pulse === "alert" ? 0.65 : 0.48,
          animationName: "ping",
          animationDuration: p.pulse === "alert" ? "1.6s" : "2.4s",
          animationTimingFunction: "ease-out",
          animationIterationCount: "infinite",
          animationFrameRate: 30,
        }}
        class="absolute inset-0"
      />
    </If>
    <View
      style={{
        width: size,
        height: size,
        borderRadius: size / 2,
        backgroundColor: p.color,
        boxShadow: p.pulse ? [{ x: 0, y: 0, blur: 8, spread: 1, color: p.color + "66" }] : undefined,
      }}
      class="shrink-0"
    />
  </View>;
}

export function Action(p: {
  label: string; icon?: IconName; onPress: () => void; disabled?: boolean; id?: string;
  accent?: boolean | { normal: string; hover: string };
  danger?: boolean; quiet?: boolean; small?: boolean; selected?: boolean; hint?: string; pressEffect?: boolean; pill?: boolean;
}) {
  const hovered = signal(false);
  const iconOnly = () => !!p.icon && !p.label;
  const customAccent = () => typeof p.accent === "object" ? p.accent : null;
  const isBrandAccent = () => p.accent === true && !p.disabled;
  const bg = () => {
    const t = theme();
    if (p.disabled && p.accent) return t.bgSurfaceActive;
    if (p.danger) return hovered() && !p.disabled ? t.dangerHover : t.dangerSoft;
    const custom = customAccent();
    if (custom) return hovered() && !p.disabled ? custom.hover : custom.normal;
    if (p.accent) return hovered() && !p.disabled ? t.accentHover : t.accent;
    if (p.selected) return t.accentSoft;
    if (p.quiet) return hovered() && !p.disabled ? t.bgSurfaceHover : "transparent";
    return hovered() && !p.disabled ? t.bgSurfaceHover : t.bgSurface;
  };
  const bgImage = () => {
    if (!isBrandAccent()) return undefined;
    const t = theme();
    return hovered() ? t.accentGradientHover : t.accentGradient;
  };
  const borderColor = () => {
    const t = theme();
    if (p.disabled && p.accent) return t.border;
    if (p.danger) return t.dangerBorder;
    if (p.accent) return "transparent";
    if (p.selected) return t.accentBorder;
    if (p.quiet) return "transparent";
    return hovered() && !p.disabled ? t.borderStrong : t.border;
  };
  const fg = () => {
    const t = theme();
    if (p.disabled && p.accent) return t.textMuted;
    if (p.danger) return t.danger;
    if (p.accent) return t.accentText;
    if (p.selected) return t.accentLabel;
    if (p.quiet) return hovered() && !p.disabled ? t.textPrimary : t.textSecondary;
    return t.textPrimary;
  };
  const radius = () => {
    if (p.pill) return radii.pill;
    if (iconOnly()) return p.small ? radii.mini : radii.control;
    if (p.accent || p.small) return radii.pill;
    return radii.control;
  };
  const shadow = () => {
    const t = theme();
    if (p.disabled || p.quiet) return undefined;
    if (p.accent) return t.shadowAccent;
    if (p.selected || p.danger) return undefined;
    return [{ x: 0, y: 1, blur: 0, spread: 0, color: t.rimHighlight, inset: true }];
  };
  return <View
    testID={p.id}
    role="button"
    accessibilityLabel={p.hint ?? p.label}
    disabled={!!p.disabled}
    onMouseEnter={() => hovered.set(true)}
    onMouseLeave={() => hovered.set(false)}
    onPress={() => { if (!p.disabled) p.onPress(); }}
    style={{
      backgroundColor: bg(),
      backgroundImage: bgImage(),
      borderColor: borderColor(),
      borderWidth: p.quiet || (p.accent && !p.disabled) ? 0 : 1,
      borderRadius: radius(),
      borderCurve: "continuous",
      boxShadow: shadow(),
      ...(p.disabled || p.pressEffect === false ? {} : springTransition("snappy")),
    }}
    class={
      "shrink-0 flex-row items-center justify-center " +
      (p.icon && p.label ? "gap-1.5 " : "") +
      (p.small ? (iconOnly() ? "h-7 w-7 " : "h-7 px-3 ") : (iconOnly() ? "h-9 w-9 " : "h-9 px-4 ")) +
      (p.disabled ? (p.accent ? "opacity-80 " : "opacity-45 ") : p.pressEffect === false ? "motion-safe:transition-colors motion-safe:duration-150 " : "motion-safe:transition motion-safe:duration-150 motion-safe:active:scale-[0.95] ")
    }>
    <If when={!!p.icon}><Icon name={p.icon!} size={p.small ? 14 : 16} color={fg()} /></If>
    <If when={!!p.label}>
      <Text class={(p.small ? "text-xs " : "text-sm ") + (p.accent || p.selected ? "font-semibold" : "font-medium")} style={{ color: fg() }}>
        {p.label}
      </Text>
    </If>
  </View>;
}

export const fieldClass = "rounded-[12px] border px-3.5 py-2 text-sm motion-safe:transition motion-safe:duration-150";
export function fieldStyle(focused = false): ViewStyle & { color: string; placeholderColor: string } {
  const t = theme();
  return {
    backgroundColor: t.bgInput,
    borderColor: focused ? t.accent : t.border,
    borderRadius: radii.control,
    borderCurve: "continuous",
    boxShadow: focused ? [{ x: 0, y: 0, blur: 0, spread: 2, color: t.accentSoft }] : undefined,
    color: t.textPrimary,
    placeholderColor: t.textMuted,
  };
}

export function Field(p: {
  value: string; set: (value: string) => void; label: string; multiline?: boolean;
  secret?: boolean; submit?: () => void; readonly?: boolean; autoFocus?: boolean; id?: string; max?: number;
  compact?: boolean; placeholder?: string;
}) {
  const focused = signal(false);
  return <View class="gap-1.5">
    <If when={!p.compact}>
      <Text class="text-xs font-medium" style={{ color: theme().textSecondary }}>{p.label}</Text>
    </If>
    <Input
      testID={p.id}
      value={p.value}
      placeholder={p.placeholder ?? p.label}
      accessibilityLabel={p.label}
      onChange={e => p.set(e.value)}
      autoCapitalize="none"
      autoCorrect={false}
      autoComplete="off"
      pasteMaxSize={0}
      readonly={p.readonly}
      masked={p.secret}
      multiline={p.multiline}
      autoFocus={p.autoFocus}
      maxLength={p.max}
      onSubmit={() => p.submit?.()}
      onFocus={() => focused.set(true)}
      onBlur={() => focused.set(false)}
      style={p.compact ? {
        ...fieldStyle(focused()), height: p.multiline ? 90 : 36, backgroundColor: theme().bgSurface,
        borderColor: focused() ? theme().accent : theme().border,
      } : fieldStyle(focused())}
      class={fieldClass + (p.multiline && !p.compact ? " h-28" : "")}
    />
  </View>;
}

export function SurfaceCard(p: { children?: JSX.Element; class?: string; style?: ViewStyle; active?: boolean }) {
  return <View class={"p-4 " + (p.class ?? "")} style={{ ...surfaceCardStyle({ active: p.active }), ...p.style }}>
    {p.children}
  </View>;
}

export function Note(p: { text: string; warning?: boolean }) {
  return <Text class="text-sm leading-5" style={{ color: p.warning ? theme().amber : theme().textMuted }}>{p.text}</Text>;
}

export function Title(p: { text: string }) {
  return <Text class="text-sm font-semibold" style={{ color: theme().textPrimary }}>{p.text}</Text>;
}

export type RevealEnter = "fadeIn" | "fadeInUp" | "fadeInDown" | "fadeInLeft" | "fadeInRight" | "zoomIn";
const revealKeyframes: Record<RevealEnter, Record<string, number[]>> = {
  fadeIn: { opacity: [0, 1], scale: [0.985, 1] },
  fadeInUp: { opacity: [0, 1], translateY: [8, 0], scale: [0.988, 1] },
  fadeInDown: { opacity: [0, 1], translateY: [-8, 0], scale: [0.988, 1] },
  fadeInLeft: { opacity: [0, 1], translateX: [-12, 0] },
  fadeInRight: { opacity: [0, 1], translateX: [12, 0] },
  zoomIn: { opacity: [0, 1], scale: [0.94, 1] },
};
export function Reveal(p: { class?: string; children?: JSX.Element; enter?: RevealEnter; duration?: number; delay?: number }) {
  const kind = p.enter ?? "fadeIn";
  const motion = createMotion({
    enter: springEnter(revealKeyframes[kind], kind === "zoomIn" ? "snappy" : "card", p.delay ?? 0),
  });
  return <View class={p.class} style={motion.style}>{p.children}</View>;
}

let requestClose: (() => void) | undefined;
export function closeCurrentPanel() { requestClose?.(); }

export type PanelMode = "modal" | "view" | "drawer";
let panelModeResolver: () => PanelMode = () => "modal";
export function registerPanelModeResolver(fn: () => PanelMode) { panelModeResolver = fn; }

export function Panel(p: { title: string; children?: JSX.Element; footer?: JSX.Element; wide?: boolean; close?: () => void; mode?: PanelMode }) {
  const close = () => { if (!busy()) (p.close ?? dismiss)(); };
  requestClose = close;
  cleanup(() => { if (requestClose === close) requestClose = undefined; });
  keymap.bind("escape", close, { when: "always", overFocused: true });
  const mode = p.mode ?? panelModeResolver();

  if (mode === "view") {
    const enter = createMotion({ enter: springEnter({ opacity: [0, 1], translateY: [8, 0], scale: [0.99, 1] }, "gentle") });
    return <View class="min-w-0 flex-1 overflow-hidden" style={{ ...islandStyle(), ...enter.style }}>
      <View class="h-[52px] shrink-0 flex-row items-center gap-3 px-5">
        <Action label="返回" icon="chevronLeft" quiet small pill disabled={busy()} onPress={close} />
        <Text class="flex-1 text-base font-semibold" style={{ color: theme().textPrimary, numberOfLines: 1 }}>{p.title}</Text>
        <Action label="" icon="close" hint="关闭" quiet small pill disabled={busy()} onPress={close} />
      </View>
      <If when={!!error()}>
        <View
          class="mx-5 mb-2 border px-3.5 py-2"
          style={{
            backgroundColor: theme().dangerSoft,
            borderColor: theme().dangerBorder,
            borderRadius: radii.control,
            borderCurve: "continuous",
          }}
        >
          <Text class="text-xs" style={{ color: theme().danger }}>{error()}</Text>
        </View>
      </If>
      <Scroll class="min-h-0 flex-1">
        <View class="gap-4 px-5 pb-6 pt-1" style={{ maxWidth: p.wide ? 1040 : 760, width: "100%" }}>
          {p.children}
        </View>
      </Scroll>
    </View>;
  }

  if (mode === "drawer") {
    const enter = createMotion({ enter: springEnter({ opacity: [0, 1], translateX: [20, 0], scale: [0.99, 1] }, "gentle") });
    const drawerWidth = () => Math.min(windowSize().width - 20, p.footer ? 440 : p.wide ? 520 : 360,
      Math.max(p.footer ? 350 : 280, Math.floor(windowSize().width * 0.42)));
    return <View
      class="shrink-0 overflow-hidden"
      style={{
        width: drawerWidth(),
        ...islandStyle({ backgroundColor: theme().bgSidebar }),
        ...enter.style,
      }}
    >
      <View class="h-12 shrink-0 flex-row items-center gap-2 px-4">
        <Text class="flex-1 text-sm font-semibold" style={{ color: theme().textPrimary, numberOfLines: 1 }}>{p.title}</Text>
        <Action label="" icon="close" hint="关闭" quiet small pill disabled={busy()} onPress={close} />
      </View>
      <If when={!!error()}>
        <View
          class="mx-3.5 mb-2 border px-3 py-2"
          style={{
            backgroundColor: theme().dangerSoft,
            borderColor: theme().dangerBorder,
            borderRadius: radii.control,
            borderCurve: "continuous",
          }}
        >
          <Text class="text-xs" style={{ color: theme().danger }}>{error()}</Text>
        </View>
      </If>
      <Scroll class="min-h-0 flex-1">
        <View class="gap-3.5 px-4 pb-4 pt-1">{p.children}</View>
      </Scroll>
      <If when={!!p.footer}>
        <View class="shrink-0 px-4 pb-4 pt-2" style={{ backgroundColor: theme().bgSidebar }}>{p.footer}</View>
      </If>
    </View>;
  }

  const enter = createMotion({ enter: springEnter({ opacity: [0, 1], translateY: [14, 0], scale: [0.95, 1] }, "snappy") });
  return <Dialog
    animation="fade"
    accessibilityLabel={p.title}
    closeOnEscape={false}
    closeOnBackdropPress={false}
    closeOnSwipe={false}
    onCancel={close}
    style={{ width: windowSize().width, height: windowSize().height, backgroundColor: theme().bgBackdrop }}
    class="items-center justify-center"
  >
    <View
      class="overflow-hidden border"
      style={{
        width: Math.min(windowSize().width - 36, p.wide ? 860 : 540),
        maxHeight: windowSize().height - 40,
        borderRadius: radii.modal,
        borderCurve: "continuous",
        borderColor: theme().border,
        backgroundColor: theme().bgElevated,
        boxShadow: theme().shadowModal,
        ...enter.style,
      }}
    >
      <View class="h-[54px] shrink-0 flex-row items-center px-6">
        <Text class="flex-1 text-base font-semibold" style={{ color: theme().textPrimary }}>{p.title}</Text>
        <Action label="" icon="close" hint="关闭" quiet small pill disabled={busy()} onPress={close} />
      </View>
      <If when={!!error()}>
        <View
          class="mx-6 mb-2 border px-3.5 py-2"
          style={{
            backgroundColor: theme().dangerSoft,
            borderColor: theme().dangerBorder,
            borderRadius: radii.control,
            borderCurve: "continuous",
          }}
        >
          <Text class="text-xs" style={{ color: theme().danger }}>{error()}</Text>
        </View>
      </If>
      <Scroll class="min-h-0 shrink"><View class="gap-3.5 px-6 pb-6 pt-1">{p.children}</View></Scroll>
    </View>
  </Dialog>;
}

export async function copyText(value: string) {
  if (!value) return false;
  try {
    if (await Clipboard.writeText(value) === "failed") throw new Error("系统未允许写入剪贴板。");
    return true;
  } catch (e) { report(e); return false; }
}

export function Copy(p: { value: string; label?: string }) {
  const copied = signal(false);
  const pop = createMotion();
  return <View style={pop.style}>
    <Action small label={copied() ? "已复制" : p.label ?? "复制"} selected={copied()} disabled={!p.value} onPress={async () => {
      if (await copyText(p.value)) {
        copied.set(true);
        void pop.play({ spring: springs.bouncy, keyframes: { scale: [0.88, 1] } });
        setTimeout(() => copied.set(false), 1600);
      }
    }} />
  </View>;
}
