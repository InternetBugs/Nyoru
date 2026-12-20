import { Canvas, CanvasRenderingContext2D, Text, View, signal } from "nsh";
import { Button, Input } from "nsh/base";
import { AnsiTerminal } from "./ansi-terminal";
import type { Frame, SessionSummary } from "./model";
import { activeFrame, activeSession } from "./session-state";

type TerminalProps = {
  busy: boolean;
  onCommand: (command: string) => void;
  onResize: (cols: number, rows: number) => void;
};

const command = signal("");
const canvasWidth = 8.4;
const canvasHeight = 17;

function TerminalCanvas(props: { onResize: (cols: number, rows: number) => void }) {
  let lastResize = "";
  let appliedSeq = -1;
  const terminal = new AnsiTerminal(80, 24);
  const draw = (cx: CanvasRenderingContext2D, size: { width: number; height: number }) => {
    const current = activeFrame();
    cx.fillStyle = "#090d13";
    cx.fillRect(0, 0, size.width, size.height);
    cx.font = "14px Cascadia Code";
    cx.textBaseline = "top";
    if (!current) {
      cx.fillStyle = "#78869a";
      cx.fillText("等待终端画面…", 18, 18);
      return;
    }
    if (current.seq !== appliedSeq || current.reset || current.cols !== terminal.cols || current.rows !== terminal.rows) {
      terminal.apply(current.ansi, current.reset, current.cols, current.rows, current.screen);
      appliedSeq = current.seq;
    }
    const maxRows = Math.min(terminal.rows, Math.max(1, Math.floor(size.height / canvasHeight)));
    const maxCols = Math.min(terminal.cols, Math.max(1, Math.floor((size.width - 16) / canvasWidth)));
    for (let row = 0; row < maxRows; row += 1) {
      for (let col = 0; col < maxCols; col += 1) {
        const cell = terminal.cell(col, row);
        const x = 16 + col * canvasWidth;
        const y = 10 + row * canvasHeight;
        if (cell.bg !== "#090d13") {
          cx.fillStyle = cell.bg;
          cx.fillRect(x, y, canvasWidth, canvasHeight);
        }
        if (cell.char) {
          cx.fillStyle = cell.dim ? "#8791a5" : cell.fg;
          cx.fillText(cell.char, x, y);
          if (cell.underline) {
            cx.fillRect(x, y + canvasHeight - 2, Math.max(canvasWidth, cell.char.length * canvasWidth), 1);
          }
        }
      }
    }
    if (terminal.cursorVisible && terminal.cursorY < maxRows && terminal.cursorX < maxCols) {
      cx.fillStyle = "#c1b2ff99";
      cx.fillRect(16 + terminal.cursorX * canvasWidth, 10 + terminal.cursorY * canvasHeight, 2, canvasHeight);
    }
    const cols = Math.max(20, Math.floor((size.width - 16) / canvasWidth));
    const rows = Math.max(4, Math.floor((size.height - 10) / canvasHeight));
    const resizeKey = `${cols}x${rows}`;
    if ((cols !== current.cols || rows !== current.rows) && resizeKey !== lastResize) {
      lastResize = resizeKey;
      queueMicrotask(() => props.onResize(cols, rows));
    }
  };
  return <Canvas class="flex-1" draw={draw} />;
}

export function TerminalPane(props: TerminalProps) {
  const current = activeSession();
  const submit = () => {
    const next = command().trimEnd();
    if (!next) return;
    props.onCommand(`${next}\n`);
    command.set("");
  };
  return (
    <View class="flex-1 bg-[#090d13]" accessibilityDescription={activeSession()?.session_id ?? "empty-terminal"}>
      <If when={!!activeSession()}>
        <View class="flex-1 bg-[#090d13]">
          <View class="h-10 flex-row items-center border-b border-[#27303b] bg-[#101720] px-4">
            <Text class="text-sm font-semibold text-[#edf2ff]">{activeSession()!.name}</Text>
            <View class="flex-1" />
            <If when={activeFrame()?.gap}><Text class="mr-3 text-xs text-[#f1cf87]">较早输出缺失</Text></If>
            <If when={activeFrame()?.alt}><Text class="mr-3 text-xs text-[#c1b2ff]">全屏</Text></If>
            <Text class="text-xs text-[#8290a4]">{activeFrame() ? `序列 ${activeFrame()!.seq}` : "未连接"}</Text>
          </View>
          <View class="flex-1 p-3">
            <TerminalCanvas onResize={props.onResize} />
          </View>
          <View class="border-t border-[#27303b] bg-[#101720] p-3">
            <View class="flex-row items-center gap-2">
              <Text class="text-sm text-[#77869b]">›</Text>
              <Input
                value={command()}
                onChange={(event: { value: string }) => command.set(event.value)}
                onSubmit={submit}
                submitBehavior="submit"
                class="flex-1 rounded border border-[#394555] bg-[#0c121a] px-3 py-2 text-sm text-[#edf2ff]"
                placeholder="输入命令，按 Enter 发送"
                disabled={!activeSession()!.can_write || props.busy}
              />
              <Button onPress={submit} disabled={!activeSession()!.can_write || props.busy || !command().trim()}>
                <Text>发送</Text>
              </Button>
            </View>
            <If when={!activeSession()!.can_write}><Text class="mt-2 text-xs text-[#8290a4]">当前是旁观模式，领取并确认接手后才能输入。</Text></If>
          </View>
        </View>
      </If>
      <If when={!activeSession()}><View class="flex-1 items-center justify-center bg-[#0d131b] p-8">
        <Text class="text-2xl font-semibold text-[#edf2ff]">选择一个终端</Text>
        <Text class="mt-3 text-center text-sm leading-6 text-[#8d9bad]">从左侧打开本地 PowerShell 或选择一台已解锁的主机。终端画面和会话控制都在这个原生窗口内完成。</Text>
      </View></If>
    </View>
  );
}

