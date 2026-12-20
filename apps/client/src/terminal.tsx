import { Clipboard, Scroll, Text, View, cleanup, computed, createMotion, effect, keymap, signal } from "nsh";
import { Input, Terminal, type TerminalRef } from "nsh/base";
import { sessionLabel } from "./model";
import { fontFamily, fontSize } from "./settings";
import { type SessionStream, oversized } from "./session-stream";
import { identity, modal, report, selectSession, selected, session } from "./session-state";
import { Action, Copy, Note, Reveal, copyText, fieldClass } from "./ui";

const startPaste = "\x1b[200~";
const endPaste = "\x1b[201~";
export const palette = {
  foreground: "#e0e4fa", background: "#0d1020",
  ansi: ["#26293f", "#ff91a2", "#85e5cb", "#f1cf87", "#91adff", "#c1b2ff", "#8cdbe5", "#d8e0ef",
    "#9096b1", "#ffb6c1", "#a8f0d9", "#ffe1a6", "#b8caff", "#d9caff", "#bceff5", "#edf0ff"],
};

type Tools = { find(): void; copy(): void; paste(): void; compose(text?: string): void; escape(): boolean };
const tools = new Map<string, Tools>();
export function terminalTools() { return tools.get(selected() ?? ""); }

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
  const enter = createMotion({ enter: "fadeInDown", duration: 180 });
  return <View class="shrink-0 gap-2 border-b border-[#303650] bg-[#181c32] p-3" style={enter.style}>
    <View class="flex-row items-center gap-1">
      <Input autoFocus value={query()} class={fieldClass + " flex-1"} placeholder="查找终端历史"
        onChange={e => { index.set(0); query.set(e.value); }} onSubmit={() => step(1)} submitBehavior="submit" />
      <Text class="px-1 text-xs text-[#c1b2ff]">{matches().length ? (index() + 1) + " / " + matches().length : query() ? "未找到" : p.lines.length + " 行"}</Text>
      <Action small label="↑" hint="上一条" onPress={() => step(-1)} />
      <Action small label="↓" hint="下一条" onPress={() => step(1)} />
      <Action small quiet label="关闭查找" onPress={p.close} />
    </View>
    <If when={line() >= 0}>
      <View selectable class="gap-1">
        <Text class="text-xs text-[#939cb9]">{p.lines[line() - 1] ?? ""}</Text>
        <Text class="text-sm text-[#ffe1a6]">{p.lines[line()]}</Text>
        <Text class="text-xs text-[#939cb9]">{p.lines[line() + 1] ?? ""}</Text>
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
  const writable = () => active() && !modal() && s.writable() && !history() && !preview();
  const direct = () => writable() && !editing();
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

  const enter = createMotion({ enter: "fadeIn", duration: 160 });
  return <View testID={"pane-" + s.id} class={"min-w-0 flex-1 overflow-hidden rounded-lg border bg-[#0d1020] motion-safe:transition-colors motion-safe:duration-200 " + (active() ? "border-[#615783]" : "border-[#2e3551]")}
    style={enter.style} onPressDown={() => { if (!modal()) selectSession(s.id); }}>
    <View class="h-10 shrink-0 flex-row items-center gap-1 px-2">
      <Text class="flex-1 text-xs text-[#bfc5dd]" style={{ numberOfLines: 1 }}>{session(s.id)?.name}</Text>
      <If when={s.gap()}><Text class="text-xs text-[#f1cf87]">较早输出缺失</Text></If>
      <If when={s.frame()?.alt}><Text class="text-xs text-[#c1b2ff]">全屏</Text></If>
      <Action small quiet label="查找" onPress={actions.find} disabled={!s.frame()} />
      <Action small quiet label={selection() ? "复制选区" : "复制画面"} onPress={actions.copy} disabled={!s.frame()} />
      <If when={active() && s.writable()}>
        <Action small quiet label="粘贴" onPress={actions.paste} disabled={!writable()} />
        <Action small quiet label="命令栏" selected={editing()} onPress={() => actions.compose()} disabled={!writable()} />
      </If>
    </View>
    <If when={s.unknown()}><Reveal class="gap-1 bg-[#412736] p-2" enter="fadeInDown" duration={160}>
      <Note warning text="写入结果不明，已暂停输入。请核对画面后重新接管。" />
      <View class="flex-row items-center gap-2">
        <Action label="查询结果" small onPress={() => void s.outcome()} />
        <Text class="text-xs text-[#f1cf87]">{s.unknown()?.status === "RECORDED" ? "后台已记录" : s.unknown()?.status}</Text>
      </View>
    </Reveal></If>
    <If when={!!s.notice()}><Reveal class="flex-row items-center gap-2 p-2" enter="fadeInDown" duration={160}><Note warning text={s.notice()} />
      <Action small label="重新同步" onPress={() => void s.read(true)} /></Reveal></If>
    <If when={!!history()}><Find lines={history()!} close={() => history.set(null)} /></If>
    <View class="min-h-0 flex-1 px-2" selectable onSelectionChange={e => selection.set(e.text)}>
      <Terminal ref={node => ref.set(node)} class="flex-1" testID={"tty-" + s.id} accessibilityLabel="终端"
        fontFamily={fontFamily()} fontSize={fontSize()} lineHeight={fontSize() + 5} palette={palette} scrollback={10000}
        readOnly={!acceptingKeys()} sendComposing={false} onData={e => receive(e.data)} onResize={e => size.set(e)} />
    </View>
    <If when={editing()}><Reveal class="flex-row items-center gap-2 bg-[#151930] p-2" enter="fadeInUp" duration={160}>
      <Input autoFocus autoCorrect={false} multiline value={draft()} class={fieldClass + " h-14 flex-1"}
        placeholder="输入命令，按 Enter 发送" onChange={e => draft.set(e.value)} onCompositionChange={e => { composing = e.composing; }}
        pasteMaxSize={0} onSubmit={submit} submitBehavior="submit" disabled={!writable()} />
      <Action label="发送" accent onPress={submit} disabled={!writable() || !draft()} />
    </Reveal></If>
    <If when={preview()}><Reveal class="gap-2 bg-[#25233c] p-3" enter="fadeInUp" duration={160}>
      <Note warning text="多行内容可能立即执行，请核对后再发送。" />
      <Scroll class="h-24"><View selectable><Text class="text-sm text-[#f2f3ff]">{preview()?.data.replace(/\x1b\[20[01]~/g, "").replace(/\r/g, "\n")}</Text></View></Scroll>
      <View class="flex-row justify-end gap-2">
        <Action small label="取消" onPress={() => preview.set(null)} />
        <Action small accent label="确认发送" onPress={confirm} />
      </View>
    </Reveal></If>
    <View class="h-7 shrink-0 flex-row items-center gap-2 px-3">
      <Text class="flex-1 text-xs text-[#a7aec8]" style={{ numberOfLines: 1 }}>{message() || (s.ready() && s.frame() ? sessionLabel(s.frame()!, identity() ?? undefined) : "等待画面")}</Text>
      <Text class="text-xs text-[#828ba9]">{s.frame() ? "序列 " + s.frame()!.seq : ""}</Text>
    </View>
  </View>;
}
