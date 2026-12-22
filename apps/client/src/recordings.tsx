import { Buffer } from "buffer";
import { Text, View, cleanup, signal, windowSize } from "nsh";
import { Terminal, type TerminalRef } from "nsh/base";
import { describeError, localCall } from "./client";
import type { SessionSummary } from "./model";
import { activeSession, busy, refresh, run, updateSession } from "./session-state";
import { fontFamily, fontSize } from "./settings";
import { Action, Note, Panel, Title } from "./ui";
import { radii, surfaceCardStyle, terminalPalette, theme } from "./theme";

type Meta = { session_id: string; host_label: string; started: number; ended_reason: string; frames: number; truncated: boolean };
type Frame = { seq: number; t_ms: number; data_b64: string };
type Page = { meta: Meta; frames: Frame[]; last_seq: number };

// Bound the replay to the frame count seen when it was opened. Pull one page
// at a time and keep the decoder alive across UTF-8 and page boundaries.
function Replay(p: { meta: Meta; back: () => void }) {
  const { session_id, frames } = p.meta;
  const playing = signal(true);
  const speed = signal(1);
  const count = signal(0);
  const elapsed = signal(0);
  const problem = signal("");
  let decoder = new TextDecoder();
  let terminal: TerminalRef;
  let page: Frame[] = [];
  let index = 0;
  let last = 0;
  let clock = 0;
  let prev = Date.now();
  let loading = false;
  let generation = 0;
  async function more() {
    const ticket = generation;
    loading = true;
    try {
      const next = await localCall<Page>("recording_read", { session_id, after_seq: last });
      if (ticket !== generation) return;
      if (next.meta.session_id !== session_id || !next.frames.length || next.frames[0].seq <= last) {
        throw new Error("录像帧不完整，请刷新列表后重试。");
      }
      page = next.frames;
      index = 0;
    } catch (e) {
      if (ticket === generation) { playing.set(false); problem.set(describeError(e)); }
    } finally {
      if (ticket === generation) { loading = false; prev = Date.now(); }
    }
  }
  function restart() {
    generation++; loading = false; last = index = clock = 0; page = [];
    decoder = new TextDecoder(); terminal.reset(); problem.set("");
    count.set(0); elapsed.set(0); playing.set(true); prev = Date.now();
  }
  const timer = setInterval(() => {
    const now = Date.now();
    const delta = Math.max(0, now - prev);
    prev = now;
    if (!playing() || loading || !terminal) return;
    if (index >= page.length) { void more(); return; }
    clock += delta * speed();
    let data = "";
    while (index < page.length && page[index].t_ms <= clock && count() < frames && data.length < 65536) {
      const frame = page[index++];
      data += decoder.decode(Buffer.from(frame.data_b64, "base64"), { stream: true });
      last = frame.seq;
      count.set(count() + 1);
    }
    if (count() >= frames) { data += decoder.decode(); playing.set(false); }
    if (data) terminal.write(data);
    elapsed.set(Math.floor(clock / 1000));
  }, 35);
  cleanup(() => { generation++; clearInterval(timer); });
  return <View class="gap-3">
    <Title text={p.meta.host_label + " · 只读回放"} />
    <View
      selectable
      class="border p-3"
      style={{
        backgroundColor: theme().termBg,
        borderColor: theme().termBorder,
        borderRadius: radii.card,
        borderCurve: "continuous",
        boxShadow: theme().shadowCard,
        height: Math.max(180, Math.min(windowSize().height - 300, 490)),
      }}
    >
      <Terminal testID="replay-terminal" ref={node => terminal = node} class="flex-1" readOnly palette={terminalPalette()}
        fontFamily={fontFamily()} fontSize={fontSize()} lineHeight={fontSize() + 5} scrollback={10000} />
    </View>
    <View class="h-1.5 overflow-hidden rounded-full" style={{ backgroundColor: theme().bgSurfaceActive }}><View class="h-1.5 rounded-full" style={{ backgroundColor: theme().accent, width: `${count() / frames * 100}%` }} /></View>
    <View class="flex-row flex-wrap items-center gap-2">
      <Action small label="返回录像" onPress={p.back} />
      <Action small label="从头播放" onPress={restart} />
      <Action small label={playing() ? "暂停" : "播放"} disabled={!!problem()} onPress={() => count() >= frames ? restart() : playing.set(!playing())} />
      <Action small label={speed() + "×"} onPress={() => speed.set(speed() === 4 ? 1 : speed() * 2)} />
      <Action small label="快进 10 秒" disabled={count() >= frames} onPress={() => { clock += 10000; playing.set(true); }} />
      <Text class="text-xs" style={{ color: theme().accentLabel }}>{elapsed() + " 秒 · " + count() + " / " + frames + " 帧"}</Text>
    </View>
    <If when={!!problem()}><Note warning text={problem()} /></If>
  </View>;
}

export function Recordings() {
  const list = signal<Meta[]>([]);
  const ready = signal(false);
  const replay = signal<Meta | null>(null);
  const confirm = signal("");
  const load = async () => {
    list.set((await localCall<{ recordings: Meta[] }>("recording_list")).recordings);
    ready.set(true);
  };
  void run(load);
  const current = activeSession();
  const canStart = () => ready() && current?.session_id === activeSession()?.session_id && current?.status === "live" &&
    !current.private && !activeSession()?.private && !list().some(r => r.session_id === current.session_id);
  function start() {
    if (!canStart() || !current) return;
    if (confirm() !== "start") { confirm.set("start"); return; }
    void run(async () => {
      updateSession(await localCall<SessionSummary>("recording_start", { session_id: current.session_id }));
      confirm.set(""); await load();
    });
  }
  function remove(id: string) {
    if (confirm() !== id) { confirm.set(id); return; }
    void run(async () => {
      await localCall("recording_delete", { session_id: id });
      confirm.set(""); await load(); await refresh();
    });
  }
  return <Panel title="会话录像" wide>
    <If when={replay()}>{m => <Replay meta={m()} back={() => replay.set(null)} />}</If>
    <If when={!replay()}>
      <Note text="录像仅保存开启后的输出，可能包含命令回显和敏感内容。会话结束或转为私密时停录。" />
      <View class="flex-row flex-wrap gap-2">
        <If when={canStart()}><Action accent label={confirm() === "start" ? "确认录制当前会话" : "录制当前会话"} disabled={busy()} onPress={start} /></If>
        <Action label="刷新录像" disabled={busy()} onPress={() => void run(load)} />
      </View>
      <If when={ready() && !list().length}><Note text="还没有录像。" /></If>
      <Each of={list()} key={m => m.session_id}>{m => <View class="gap-2 p-4" style={surfaceCardStyle()}>
        <Title text={m().host_label + " · " + new Date(m().started * 1000).toLocaleString()} />
        <Note text={m().session_id + " · " + m().frames + " 帧" + (m().ended_reason === "live" ? " · 正在录制" : "") + (m().truncated ? " · 录像不完整" : "")} />
        <View class="flex-row gap-2">
          <Action small label="回放" disabled={busy() || !m().frames} onPress={() => { confirm.set(""); replay.set(m()); }} />
          <Action small danger label={confirm() === m().session_id ? "确认永久删除录像" : m().ended_reason === "live" ? "停录并删除" : "删除录像"}
            disabled={busy()} onPress={() => remove(m().session_id)} />
        </View>
      </View>}</Each>
    </If>
  </Panel>;
}
