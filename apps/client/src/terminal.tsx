import { Clipboard, Scroll, Text, View, cleanup, computed, createMotion, effect, keymap, signal } from "nsh";
import { ContextMenu, Input, Terminal, type TerminalRef } from "nsh/base";
import { sessionLabel } from "./model";
import { fontFamily, fontSize } from "./settings";
import { type SessionStream, oversized } from "./session-stream";
import {
  identity, modal, paneMaximized, panes, reconnectSession, report, selectSession, selected,
  session, sessionTitles, setSessionTitle, showPanel, split, togglePaneMaximize,
} from "./session-state";
import { palettes, popupCardStyle, radii, terminalPalette, theme } from "./theme";
import { springEnter, springTransition } from "./motion";
import { Action, Copy, Note, Reveal, StatusDot, copyText, fieldClass, fieldStyle } from "./ui";

const startPaste = "\x1b[200~";
const endPaste = "\x1b[201~";
export const palette = {
  foreground: palettes["night-cat"].termFg,
  background: palettes["night-cat"].termBg,
  ansi: palettes["night-cat"].termAnsi,
};

type Tools = { find(): void; copy(): void; paste(): void; compose(text?: string): void; escape(): boolean };
const tools = new Map<string, Tools>();
export function terminalTools() { return tools.get(selected() ?? ""); }

function TermPillButton(p: { label: string; selected?: boolean; disabled?: boolean; onPress: () => void }) {
  const hovered = signal(false);
  return <View
    role="button"
    accessibilityLabel={p.label}
    disabled={!!p.disabled}
    onMouseEnter={() => hovered.set(true)}
    onMouseLeave={() => hovered.set(false)}
    onPress={() => { if (!p.disabled) p.onPress(); }}
    style={{
      backgroundColor: p.selected ? theme().termPillActive : hovered() && !p.disabled ? theme().termPillHover : "transparent",
      borderRadius: radii.pill,
      ...(p.disabled ? {} : springTransition("snappy")),
    }}
    class={"h-7 shrink-0 items-center justify-center px-2.5 " + (p.disabled ? "opacity-40" : "motion-safe:transition motion-safe:duration-150 motion-safe:active:scale-[0.94]")}
  >
    <Text class="text-xs font-medium" style={{ color: p.selected ? "#E6DFFF" : hovered() && !p.disabled ? theme().termFg : theme().termMuted }}>
      {p.label}
    </Text>
  </View>;
}

// The snapshot stays local. Limit the rendered result to a few nearby lines,
// even if the native scrollback has ten thousand lines.
function Find(p: { lines: string[]; close: () => void }) {
  const query = signal("");
  const index = signal(0);
  const matches = computed(() => {
    const q = query().toLowerCase();
    return q ? p.lines.flatMap((line, i) => line.toLowerCase().includes(q) ? [i] : []) : [];
  });
  const line = computed(() => matches()[index()] ?? -1);
  const step = (delta: number) => {
    const n = matches().length;
    if (n) index.set((index() + n + delta) % n);
  };
  const enter = createMotion({ enter: springEnter({ opacity: [0, 1], translateY: [-8, 0], scale: [0.985, 1] }, "snappy") });
  return <View
    class="mx-3 mb-2 shrink-0 gap-2 border p-3"
    style={{
      borderColor: theme().border,
      backgroundColor: theme().bgElevated,
      borderRadius: radii.card,
      borderCurve: "continuous",
      boxShadow: theme().shadowCard,
      ...enter.style,
    }}
  >
    <View class="flex-row items-center gap-1.5">
      <Input autoFocus value={query()} class={fieldClass + " flex-1"} style={fieldStyle()} placeholder="查找终端历史"
        onChange={e => { index.set(0); query.set(e.value); }} onSubmit={() => step(1)} submitBehavior="submit" />
      <Text class="px-1.5 text-xs" style={{ color: theme().accentLabel }}>{matches().length ? (index() + 1) + " / " + matches().length : query() ? "未找到" : p.lines.length + " 行"}</Text>
      <Action small label="↑" hint="上一条" onPress={() => step(-1)} />
      <Action small label="↓" hint="下一条" onPress={() => step(1)} />
      <Action small quiet label="关闭查找" onPress={p.close} />
    </View>
    <If when={line() >= 0}>
      <View selectable class="gap-1">
        <Text class="text-xs" style={{ color: theme().textMuted }}>{p.lines[line() - 1] ?? ""}</Text>
        <Text class="text-sm" style={{ color: theme().amber }}>{p.lines[line()]}</Text>
        <Text class="text-xs" style={{ color: theme().textMuted }}>{p.lines[line() + 1] ?? ""}</Text>
      </View>
      <View class="flex-row"><Copy value={p.lines[line()]} label="复制匹配行" /></View>
    </If>
  </View>;
}

export function TerminalPane(p: { stream: SessionStream }) {
  const s = p.stream;
  const active = () => selected() === s.id;
  const ref = signal<TerminalRef | null>(null);
  const size = signal<{ cols: number; rows: number } | null>(null);
  const preview = signal<{ data: string; stamp: number } | null>(null);
  const history = signal<string[] | null>(null);
  const editing = signal(false);
  const draft = signal("");
  const selection = signal("");
  const message = signal("");
  const bellFlash = signal(false);
  const ctxOpen = signal(false);
  const writable = () => active() && !modal() && s.writable() && !history() && !preview();
  const direct = () => !editing() && (writable() || (active() && !modal() && !history() && !preview()
    && identity()?.owner && s.canFollow()));
  let bracketed = false;
  let disposed = false;
  let seq = -1;
  let lastSize = "";
  let composing = false;
  let searchTicket = 0;

  function clearTransient() {
    preview.set(null);
    draft.set("");
    editing.set(false);
    composing = false;
    message.set("");
    selection.set("");
    history.set(null);
    searchTicket++;
    ref()?.clearInput();
  }

  const forget = () => { if (!disposed) clearTransient(); };
  effect(() => {
    s.generation();
    queueMicrotask(forget);
  });
  effect(() => {
    const node = ref();
    if (!node) return;
    const f = s.frame();
    if (!f) { node.reset(); seq = -1; return; }
    if (!f.reset && f.seq === seq) return;
    if (f.reset) {
      node.reset();
      bracketed = false;
      queueMicrotask(() => { if (!disposed) selection.set(""); });
    }
    const ansi = f.ansi || (f.reset ? f.screen.replace(/\r?\n/g, "\r\n") : "");
    if (ansi) {
      const modes = ansi.match(/\x1b\[\?2004[hl]/g);
      if (modes) bracketed = modes[modes.length - 1].endsWith("h");
      node.write(ansi);
    }
    // Ask the local widget to mark every paste, even a single CR. Strip
    // markers again if the remote program did not enable bracketed paste.
    node.write("\x1b[?2004h");
    seq = f.seq;
  });
  const acceptingKeys = computed(direct);
  effect(() => { if (acceptingKeys()) ref()?.focus(); });
  effect(() => {
    const f = s.frame();
    const grid = size();
    const stamp = s.generation();
    if (!f || !grid || !s.writable() || modal() || history() || preview()) return;
    const key = [stamp, f.epoch, grid.cols, grid.rows].join("/");
    if (key === lastSize || (grid.cols === f.cols && grid.rows === f.rows)) return;
    const timer = setTimeout(() => {
      lastSize = key;
      s.resize(grid.cols, grid.rows, stamp);
    }, 100);
    return () => clearTimeout(timer);
  });

  function offer(data: string, paste = false) {
    if (!writable() || !data) return;
    message.set("");
    if (oversized(data)) { message.set("内容超过 64 KiB，请分段发送。"); return; }
    if ((paste || data.length > 1) && /[\r\n]/.test(data)) {
      preview.set({ data, stamp: s.generation() });
      return;
    }
    s.send(data);
  }
  function pasteText(text: string) {
    if (!text) return;
    const body = text.replace(/\r\n?|\n/g, "\r").replace(/\x1b\[20[01]~/g, "");
    if (/[\x00-\x08\x0b\x0c\x0e-\x1f\x7f-\x9f]/.test(body)) {
      message.set("粘贴含有不可见控制字符，已拦截。");
      return;
    }
    if (editing()) { draft.set(draft() + body.replace(/\r/g, "\n")); return; }
    offer(bracketed ? startPaste + body + endPaste : body, true);
  }
  function receive(data: string) {
    if (!direct()) return;
    if (!s.writable()) {
      if (data.startsWith(startPaste) || /[\x00-\x1f\x7f]/.test(data)) {
        message.set("请先接管，再粘贴或发送控制键。");
      } else void s.follow(data).catch(report);
      return;
    }
    if (data.startsWith(startPaste) && data.endsWith(endPaste)) pasteText(data.slice(startPaste.length, -endPaste.length));
    else offer(data);
  }
  function confirm() {
    const item = preview();
    if (!item) return;
    preview.set(null);
    if (writable() && s.send(item.data, item.stamp)) { editing.set(false); draft.set(""); }
  }
  function submit() {
    if (composing || !writable() || !draft()) return;
    const data = draft().replace(/\r\n?|\n/g, "\r") + "\r";
    if (oversized(data)) { message.set("内容超过 64 KiB，请分段发送。"); return; }
    if (data.slice(0, -1).includes("\r")) preview.set({ data, stamp: s.generation() });
    else if (s.send(data)) draft.set("");
  }
  const actions: Tools = {
    async find() {
      if (history()) { history.set(null); return; }
      const stamp = s.generation();
      const ticket = ++searchTicket;
      try {
        const text = await ref()?.text();
        if (!disposed && ticket === searchTicket && s.generation() === stamp && s.frame()) {
          history.set((text || s.frame()!.screen).trimEnd().split("\n"));
        }
      } catch (cause) { report(cause); }
    },
    async copy() {
      const value = selection() || s.frame()?.screen;
      if (value && await copyText(value)) {
        message.set(selection() ? "已复制选区" : "已复制画面");
        setTimeout(() => { if (!disposed && message().startsWith("已复制")) message.set(""); }, 1400);
      }
    },
    async paste() {
      if (!writable()) return;
      const stamp = s.generation();
      try {
        const text = await Clipboard.readText();
        if (!disposed && stamp === s.generation() && writable()) pasteText(text);
      } catch (cause) { report(cause); }
    },
    compose(text?: string) {
      if (!s.writable()) return;
      if (text !== undefined) draft.set(text);
      editing.set(text !== undefined || !editing());
    },
    escape() {
      if (preview()) preview.set(null);
      else if (history()) history.set(null);
      else if (editing()) editing.set(false);
      else return false;
      return true;
    },
  };
  // Leave bare Escape with the shell whenever the terminal has no transient UI.
  effect(() => {
    if (active() && !modal() && (editing() || history() || preview())) {
      return keymap.bind("escape", () => actions.escape(), { when: "always", overFocused: true });
    }
  });
  tools.set(s.id, actions);
  cleanup(() => { disposed = true; tools.delete(s.id); });

  const enter = createMotion({ enter: springEnter({ opacity: [0, 1], translateY: [6, 0], scale: [0.99, 1] }, "gentle") });
  const frameBorder = () => {
    const t = theme();
    const f = s.frame();
    if (bellFlash()) return t.amber;
    if (!active()) return t.termBorder;
    if (f?.status === "live" && f.recipient) return t.amberBorder;
    if (f?.status === "live" && !s.writable()) return t.accentBorder;
    return t.borderStrong;
  };
  const frameShadow = () => {
    const t = theme();
    const f = s.frame();
    if (bellFlash()) return t.shadowFocusAmber;
    if (!active()) return t.shadowIsland;
    if (f?.status === "live" && f.recipient) return t.shadowFocusAmber;
    if (f?.status === "live" && !s.writable()) return t.shadowFocusAccent;
    if (f?.status === "live" && s.writable()) return t.shadowFocusMint;
    return t.shadowIsland;
  };
  const stateBanner = () => {
    const f = s.frame();
    if (!f || f.status !== "live") return null;
    if (f.recipient) return { bg: theme().amberSoft, border: theme().amberBorder, fg: theme().amber, pulse: "alert" as const, text: f.note ? "等待交接 · " + f.note : "等待交接确认" };
    if (!s.writable()) return { bg: theme().accentSoft, border: theme().accentBorder, fg: theme().accentLabel, pulse: undefined, text: (s.canFollow() ? "其他设备正在控制，输入文字可接管" : f.controller ? f.controller + " 正在控制" : "只读旁观") + (f.note ? " · " + f.note : "") };
    return null;
  };
  const paneTitle = () => sessionTitles()[s.id] || s.frame()?.title || session(s.id)?.name;
  const triggerBell = () => {
    bellFlash.set(true);
    message.set("收到终端响铃");
    setTimeout(() => {
      if (!disposed) {
        bellFlash.set(false);
        if (message() === "收到终端响铃") message.set("");
      }
    }, 1200);
  };
  return <View
    testID={"pane-" + s.id}
    class="min-w-0 flex-1 overflow-hidden border motion-safe:transition motion-safe:duration-200"
    style={{
      backgroundColor: theme().termBg,
      borderColor: frameBorder(),
      borderRadius: radii.island,
      borderCurve: "continuous",
      boxShadow: frameShadow(),
      ...springTransition("gentle"),
      ...enter.style,
    }}
    onPressDown={() => { if (!modal()) selectSession(s.id); }}
  >
    <View class="h-10 shrink-0 flex-row items-center gap-1.5 px-3.5" style={{ backgroundColor: theme().termHeaderBg }}>
      <Text class="flex-1 text-xs font-medium" style={{ color: theme().termFg, numberOfLines: 1 }}>{paneTitle()}</Text>
      <If when={!!s.frame()?.cwd}>
        <View class="rounded-full px-2 py-0.5" style={{ backgroundColor: theme().termPillHover }}>
          <Text class="max-w-[140px] text-[11px]" style={{ color: theme().termMuted, numberOfLines: 1 }}>{s.frame()?.cwd}</Text>
        </View>
      </If>
      <If when={s.gap()}>
        <View class="rounded-full px-2 py-0.5" style={{ backgroundColor: theme().amberSoft }}>
          <Text class="text-[11px]" style={{ color: theme().amber }}>较早输出缺失</Text>
        </View>
      </If>
      <If when={s.frame()?.alt}>
        <View class="rounded-full px-2 py-0.5" style={{ backgroundColor: theme().termPillActive }}>
          <Text class="text-[11px]" style={{ color: "#E6DFFF" }}>全屏</Text>
        </View>
      </If>
      <TermPillButton label="查找" onPress={actions.find} disabled={!s.frame()} />
      <TermPillButton label={selection() ? "复制选区" : "复制画面"} onPress={actions.copy} disabled={!s.frame()} />
      <If when={active() && s.writable()}>
        <TermPillButton label="粘贴" onPress={actions.paste} disabled={!writable()} />
        <TermPillButton label="命令栏" selected={editing()} onPress={() => actions.compose()} disabled={!writable()} />
      </If>
      <If when={panes().length > 1}>
        <TermPillButton label={paneMaximized() === s.id ? "还原" : "最大化"} onPress={() => togglePaneMaximize(s.id)} />
      </If>
    </View>
    <If when={s.frame()?.status === "ended"}>
      <View
        class="mx-3 mb-1.5 h-9 shrink-0 flex-row items-center gap-2 border px-3"
        style={{
          backgroundColor: theme().amberSoft,
          borderColor: theme().amberBorder,
          borderRadius: radii.control,
          borderCurve: "continuous",
        }}
      >
        <Text class="flex-1 text-xs font-medium" style={{ color: theme().amber }}>SSH 连接已断开（不会重发未知输入）</Text>
        <If when={!!session(s.id)}>
          <Action small accent label="重新连接" onPress={() => reconnectSession(session(s.id)!)} />
        </If>
      </View>
    </If>
    <If when={!!stateBanner()}>
      <Reveal enter="fadeInDown">
        <View
          class="mx-3 mb-1.5 h-8 shrink-0 flex-row items-center gap-2 overflow-hidden border px-3 motion-safe:transition-colors motion-safe:duration-200"
          style={{
            backgroundColor: stateBanner()!.bg,
            borderColor: stateBanner()!.border,
            borderRadius: radii.control,
            borderCurve: "continuous",
          }}
        >
          <StatusDot color={stateBanner()!.fg} pulse={stateBanner()!.pulse} size={6} />
          <Text class="min-w-0 flex-1 text-xs font-medium" style={{ color: stateBanner()!.fg, numberOfLines: 1 }}>{stateBanner()!.text}</Text>
        </View>
      </Reveal>
    </If>
    <If when={s.unknown()}><Reveal class="mx-3 mb-1.5 gap-1" enter="fadeInDown" duration={160}>
      <View
        class="gap-1.5 border p-3"
        style={{
          backgroundColor: theme().dangerSoft,
          borderColor: theme().dangerBorder,
          borderRadius: radii.control,
          borderCurve: "continuous",
        }}
      >
        <Note warning text="写入结果不明，已暂停输入。请核对画面后重新接管。" />
        <View class="flex-row items-center gap-2">
          <Action label="查询结果" small onPress={() => void s.outcome()} />
          <Text class="text-xs" style={{ color: theme().amber }}>{s.unknown()?.status === "RECORDED" ? "后台已记录" : s.unknown()?.status}</Text>
        </View>
      </View>
    </Reveal></If>
    <If when={!!s.notice()}><Reveal class="mx-3 mb-1.5 flex-row items-center gap-2" enter="fadeInDown" duration={160}><Note warning text={s.notice()} />
      <Action small label="重新同步" onPress={() => void s.read(true)} /></Reveal></If>
    <If when={!!history()}><Find lines={history()!} close={() => history.set(null)} /></If>
    <ContextMenu
      open={ctxOpen()}
      onOpenChange={e => ctxOpen.set(e.open)}
      popupStyle={popupCardStyle(152)}
      trigger={
        <View class="min-h-0 flex-1 overflow-hidden px-3.5 pt-2" selectable onSelectionChange={e => selection.set(e.text)}>
          <Terminal ref={node => ref.set(node)} class="flex-1" testID={"tty-" + s.id} accessibilityLabel="终端"
            fontFamily={fontFamily()} fontSize={fontSize()} lineHeight={fontSize() + 5} palette={terminalPalette()} scrollback={10000}
            readOnly={!acceptingKeys()} sendComposing={false} onData={e => receive(e.data)} onResize={e => size.set(e)}
            onTitleChange={e => setSessionTitle(s.id, e.title)} onBell={triggerBell} />
        </View>
      }
    >
      <View class="gap-0.5">
        <Action small quiet label={selection() ? "复制选区" : "复制画面"} onPress={() => { ctxOpen.set(false); void actions.copy(); }} />
        <Action small quiet label="粘贴" disabled={!writable()} onPress={() => { ctxOpen.set(false); void actions.paste(); }} />
        <Action small quiet label="查找历史" onPress={() => { ctxOpen.set(false); void actions.find(); }} />
        <Action small quiet label="命令栏" disabled={!writable()} onPress={() => { ctxOpen.set(false); actions.compose(); }} />
        <Action small quiet label={panes().length > 1 ? "合并分屏" : "分屏"} onPress={() => { ctxOpen.set(false); split(); }} />
        <If when={s.frame()?.status === "live" && s.writable()}>
          <Action small danger label="断开 SSH" onPress={() => { ctxOpen.set(false); showPanel("disconnect"); }} />
        </If>
      </View>
    </ContextMenu>
    <If when={editing()}><Reveal class="mx-3 mb-2" enter="fadeInUp" duration={160}>
      <View
        class="flex-row items-center gap-2 border p-2"
        style={{
          backgroundColor: theme().bgElevated,
          borderColor: theme().border,
          borderRadius: radii.card,
          borderCurve: "continuous",
          boxShadow: theme().shadowCard,
        }}
      >
        <Input autoFocus autoCorrect={false} multiline value={draft()} class={fieldClass + " h-14 flex-1"} style={fieldStyle()}
          placeholder="输入命令，按 Enter 发送"
          onChange={e => draft.set(e.value)} onCompositionChange={e => { composing = e.composing; }}
          pasteMaxSize={0} onSubmit={submit} submitBehavior="submit" disabled={!writable()} />
        <Action label="发送" accent onPress={submit} disabled={!writable() || !draft()} />
      </View>
    </Reveal></If>
    <If when={preview()}><Reveal class="mx-3 mb-2" enter="fadeInUp" duration={160}>
      <View
        class="gap-2 border p-3.5"
        style={{
          backgroundColor: theme().bgElevated,
          borderColor: theme().amberBorder,
          borderRadius: radii.card,
          borderCurve: "continuous",
          boxShadow: theme().shadowCard,
        }}
      >
        <Note warning text="多行内容可能立即执行，请核对后再发送。" />
        <Scroll class="h-24"><View selectable><Text class="text-sm" style={{ color: theme().textPrimary }}>{preview()?.data.replace(/\x1b\[20[01]~/g, "").replace(/\r/g, "\n")}</Text></View></Scroll>
        <View class="flex-row justify-end gap-2">
          <Action small label="取消" onPress={() => preview.set(null)} />
          <Action small accent label="确认发送" onPress={confirm} />
        </View>
      </View>
    </Reveal></If>
    <View class="h-8 shrink-0 flex-row items-center gap-2 px-4" style={{ backgroundColor: theme().termBg }}>
      <Text class="flex-1 text-xs" style={{ color: theme().termMuted, numberOfLines: 1 }}>{message() || (s.ready() && s.frame() ? sessionLabel(s.frame()!, identity() ?? undefined) : "等待画面")}</Text>
      <Text class="text-xs" style={{ color: theme().termMuted }}>{s.frame() ? "序列 " + s.frame()!.seq : ""}</Text>
    </View>
  </View>;
}
