import { Canvas, Clipboard, Path2D, Scroll, Text, View, cleanup, createMotion, keymap, signal, windowSize, type JSX } from "nsh";
import { Dialog, Input } from "nsh/base";
import { busy, dismiss, error, report } from "./session-state";

export type IconName = "hosts" | "host" | "active" | "handoff" | "snippets" | "inbox" | "access" | "activity" | "devices" | "terminal" | "plus" | "more" | "chevron" | "minimize" | "maximize" | "close";

const iconPathData: Record<IconName, string> = {
  hosts: "M4 4h6v6H4z M14 4h6v6h-6z M4 14h6v6H4z M14 14h6v6h-6z",
  host: "M4 4h16v7H4z M4 13h16v7H4z M7 7.5h.01 M7 16.5h.01 M11 7.5h6 M11 16.5h6",
  active: "M3 12h4l2-6 5 12 2-6h5",
  handoff: "M4 8h14 M15 5l3 3-3 3 M20 16H6 M9 13l-3 3 3 3",
  snippets: "M8 6l-6 6 6 6 M16 6l6 6-6 6 M14 4l-4 16",
  inbox: "M4 13l3-9h10l3 9v7H4z M4 13h5l2 3h2l2-3h5",
  access: "M12 3l8 3v6c0 4.5-3 7.5-8 9-5-1.5-8-4.5-8-9V6z M8 12l2.5 2.5L16 9",
  activity: "M21 12a9 9 0 1 1-18 0 9 9 0 0 1 18 0 M12 7v5l3 2",
  devices: "M3 4h13v11H3z M7 19h5 M9.5 15v4 M17 8h4v12h-4z M18.5 17h.01",
  terminal: "M4 4h16v16H4z M7 9l3 3-3 3 M12 15h5",
  plus: "M12 5v14 M5 12h14",
  more: "M5 12h.01 M12 12h.01 M19 12h.01",
  chevron: "M9 5l7 7-7 7",
  minimize: "M5 12h14",
  maximize: "M6 6h12v12H6z",
  close: "M6 6l12 12 M18 6L6 18",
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

export function Icon(p: { name: IconName; size?: number; color?: string }) {
  const size = p.size ?? 18;
  const color = p.color ?? "#aeb8d6";
  return <Canvas style={{ width: size, height: size, pointerEvents: "none" }} draw={(cx, canvas) => {
    const scale = Math.min(canvas.width, canvas.height) / 24;
    cx.save();
    cx.scale(scale, scale);
    cx.strokeStyle = color;
    cx.lineWidth = 2;
    cx.lineCap = "round";
    cx.lineJoin = "round";
    cx.stroke(iconPath(p.name));
    cx.restore();
  }} />;
}

export function Action(p: { label: string; icon?: IconName; onPress: () => void; disabled?: boolean; id?: string;
  accent?: boolean; danger?: boolean; quiet?: boolean; small?: boolean; selected?: boolean; hint?: string }) {
  const iconColor = p.danger ? "#ffb5c6" : p.accent ? "#19152c" : p.selected ? "#dcd2ff" : p.quiet ? "#aeb8d6" : "#d7dbee";
  return <View testID={p.id} role="button" accessibilityLabel={p.hint ?? p.label}
    disabled={!!p.disabled} onPress={() => { if (!p.disabled) p.onPress(); }}
    class={"shrink-0 flex-row items-center justify-center rounded-md focus-visible:ring-2 focus-visible:ring-[#c1b2ff] " +
      (p.icon && p.label ? "gap-1.5 " : "") + (p.small ? "h-7 px-2 " : "h-9 px-3 ") +
      (p.disabled ? "opacity-40 " : "motion-safe:transition motion-safe:duration-150 motion-safe:ease-out motion-safe:active:scale-95 ") +
      (p.danger ? "bg-[#482838] hover:bg-[#603146]" : p.accent ? "bg-[#c1b2ff] hover:bg-[#d1c5ff]" :
       p.selected ? "bg-[#40385f]" : p.quiet ? "hover:bg-[#2b304c]" : "bg-[#282d49] hover:bg-[#353a58]")}>
    <If when={!!p.icon}><Icon name={p.icon!} size={p.small ? 14 : 16} color={iconColor} /></If>
    <If when={!!p.label}><Text class={(p.small ? "text-xs " : "text-sm ") + (p.danger ? "text-[#ffb5c6]" : p.accent ? "font-semibold text-[#19152c]" : p.selected ? "text-[#dcd2ff]" : "text-[#d7dbee]")}>{p.label}</Text></If>
  </View>;
}

export const fieldClass = "rounded-md border border-[#414865] bg-[#101327] px-3 py-2 text-sm text-[#f2f3ff] focus:border-[#c1b2ff] motion-safe:transition-colors motion-safe:duration-150";
export function Field(p: { value: string; set: (value: string) => void; label: string; multiline?: boolean;
  secret?: boolean; submit?: () => void; readonly?: boolean; autoFocus?: boolean; id?: string; max?: number }) {
  return <View class="gap-1">
    <Text class="text-xs text-[#abb2ce]">{p.label}</Text>
    <Input testID={p.id} value={p.value} placeholder={p.label} accessibilityLabel={p.label}
      onChange={e => p.set(e.value)} autoCapitalize="none" autoCorrect={false} autoComplete="off"
      pasteMaxSize={0} readonly={p.readonly} masked={p.secret} multiline={p.multiline} autoFocus={p.autoFocus}
      maxLength={p.max} onSubmit={() => p.submit?.()} class={fieldClass + (p.multiline ? " h-28" : "")} />
  </View>;
}

export function Note(p: { text: string; warning?: boolean }) {
  return <Text class={p.warning ? "text-sm leading-5 text-[#ffd295]" : "text-sm leading-5 text-[#aab1ce]"}>{p.text}</Text>;
}

export function Title(p: { text: string }) {
  return <Text class="text-sm font-semibold text-[#e5e7fd]">{p.text}</Text>;
}

export type RevealEnter = "fadeIn" | "fadeInUp" | "fadeInDown" | "fadeInLeft" | "fadeInRight" | "zoomIn";
export function Reveal(p: { class?: string; children?: JSX.Element; enter?: RevealEnter; duration?: number; delay?: number }) {
  const motion = createMotion({ enter: p.enter ?? "fadeIn", duration: p.duration ?? 180, delay: p.delay ?? 0 });
  return <View class={p.class} style={motion.style}>{p.children}</View>;
}

let requestClose: (() => void) | undefined;
export function closeCurrentPanel() { requestClose?.(); }

export function Panel(p: { title: string; children?: JSX.Element; wide?: boolean; close?: () => void }) {
  const close = () => { if (!busy()) (p.close ?? dismiss)(); };
  requestClose = close;
  cleanup(() => { if (requestClose === close) requestClose = undefined; });
  keymap.bind("escape", close, { when: "always", overFocused: true });
  const enter = createMotion({ enter: { duration: 180, easing: "easeOut", keyframes: { opacity: [0, 1], translateY: [10, 0], scale: [0.98, 1] } } });
  return <Dialog animation="fade" accessibilityLabel={p.title} closeOnEscape={false} closeOnBackdropPress={false}
    closeOnSwipe={false} onCancel={close} backdropClass="bg-[#050716bb]" class="items-center justify-center"
    style={{ width: windowSize().width, height: windowSize().height }}>
    <View class="overflow-hidden rounded-lg border border-[#383f60] bg-[#191d35]" style={{ width: Math.min(windowSize().width - 36, p.wide ? 860 : 540), maxHeight: windowSize().height - 40, ...enter.style }}>
      <View class="h-12 shrink-0 flex-row items-center border-b border-[#303650] px-5">
        <Text class="flex-1 text-base font-semibold text-[#f2f3ff]">{p.title}</Text>
        <Action label="关闭" quiet small disabled={busy()} onPress={close} />
      </View>
      <If when={!!error()}><Text class="px-5 pt-3 text-sm text-[#ffb6c1]">{error()}</Text></If>
      <Scroll class="min-h-0 shrink"><View class="gap-3 p-5">{p.children}</View></Scroll>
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
  return <Action small label={copied() ? "已复制" : p.label ?? "复制"} disabled={!p.value} onPress={async () => {
    if (await copyText(p.value)) { copied.set(true); setTimeout(() => copied.set(false), 1600); }
  }} />;
}
