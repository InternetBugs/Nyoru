import { Canvas, CanvasRenderingContext2D, Text, View, signal } from "nsh";
import { Button, Input } from "nsh/base";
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
  const draw = (cx: CanvasRenderingContext2D, size: { width: number; height: number }) => {
    const current = activeFrame();
    cx.fillStyle = "#090d13";
    cx.fillRect(0, 0, size.width, size.height);
    cx.font = "14px Cascadia Code";
    cx.textBaseline = "top";
    cx.fillStyle = "#d8e0ef";
    if (!current) {
      cx.fillStyle = "#78869a";
      cx.fillText("等待终端画面…", 18, 18);
      return;
    }
    const lines = current.screen.replace(/\r/g, "").split("\n");
    const maxRows = Math.max(1, Math.floor(size.height / canvasHeight));
    for (let index = 0; index < Math.min(lines.length, maxRows); index += 1) {
      cx.fillText(lines[index], 16, 10 + index * canvasHeight);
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

