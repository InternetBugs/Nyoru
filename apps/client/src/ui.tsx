import { Clipboard, Scroll, Text, View, cleanup, keymap, signal, windowSize, type JSX } from "nsh";
import { Dialog, Input } from "nsh/base";
import { busy, dismiss, error, report } from "./session-state";

export function Action(p: { label: string; onPress: () => void; disabled?: boolean; id?: string;
  accent?: boolean; danger?: boolean; quiet?: boolean; small?: boolean; selected?: boolean; hint?: string }) {
  return <View testID={p.id} role="button" accessibilityLabel={p.hint ?? p.label}
    disabled={!!p.disabled} onPress={() => { if (!p.disabled) p.onPress(); }}
    class={"shrink-0 flex-row items-center justify-center rounded-md focus-visible:ring-2 focus-visible:ring-[#c1b2ff] " +
      (p.small ? "h-7 px-2 " : "h-9 px-3 ") + (p.disabled ? "opacity-40 " : "cursor-pointer ") +
      (p.danger ? "bg-[#482838] hover:bg-[#603146]" : p.accent ? "bg-[#c1b2ff] hover:bg-[#d1c5ff]" :
       p.selected ? "bg-[#40385f]" : p.quiet ? "hover:bg-[#2b304c]" : "bg-[#282d49] hover:bg-[#353a58]")}>
    <Text class={(p.small ? "text-xs " : "text-sm ") + (p.danger ? "text-[#ffb5c6]" : p.accent ? "font-semibold text-[#19152c]" : p.selected ? "text-[#dcd2ff]" : "text-[#d7dbee]")}>{p.label}</Text>
  </View>;
}

export const fieldClass = "rounded-md border border-[#414865] bg-[#101327] px-3 py-2 text-sm text-[#f2f3ff] focus:border-[#c1b2ff]";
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

let requestClose: (() => void) | undefined;
export function closeCurrentPanel() { requestClose?.(); }

export function Panel(p: { title: string; children?: JSX.Element; wide?: boolean; close?: () => void }) {
  const close = () => { if (!busy()) (p.close ?? dismiss)(); };
  requestClose = close;
  cleanup(() => { if (requestClose === close) requestClose = undefined; });
  keymap.bind("escape", close, { when: "always", overFocused: true });
  return <Dialog animation="none" accessibilityLabel={p.title} closeOnEscape={false} closeOnBackdropPress={false}
    closeOnSwipe={false} onCancel={close} backdropClass="bg-[#050716bb]" class="items-center justify-center"
    style={{ width: windowSize().width, height: windowSize().height }}>
    <View class="overflow-hidden rounded-xl border border-[#383f60] bg-[#191d35]" style={{ width: Math.min(windowSize().width - 36, p.wide ? 860 : 540), maxHeight: windowSize().height - 40 }}>
      <View class="h-14 shrink-0 flex-row items-center border-b border-[#303650] px-5">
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
