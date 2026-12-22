import { Text, View, cleanup, effect, signal } from "nsh";
import { Nyoru } from "nyoru-native";
import { Tray, Window } from "nsh/desktop";
import icon from "../nyoru.png";
import { autoReconnect, collabMode, defaultFont, fontFamily, fontSize, saveAutoReconnect, saveCollabMode, saveSettings, trayEnabled, trayReady } from "./settings";
import { busy, dismiss, modal, peer, report, run, showPanel } from "./session-state";
import { radii, theme, themeChoice, themeOptions, type ThemeChoice } from "./theme";
import { Action, Field, Note, Panel, Title } from "./ui";
import { localCall } from "./client";

export function setupTray() {
  const focus = () => Window.get("main")?.focus();
  let active = true;
  const remove = () => { if (trayReady()) { Tray.set(null); trayReady.set(false); } };
  function update() {
    if (!active) return;
    if (!trayEnabled()) { remove(); return; }
    try {
      Tray.set({ icon, tooltip: "Nyoru", onClick: focus, menu: [
        { label: "打开 Nyoru", onSelect: focus },
        { label: "设备圈上线", onSelect: () => { void localCall("circle_settings", { mode: "online" }).catch(report); } },
        { label: "暂停资料同步", onSelect: () => { void localCall("circle_settings", { mode: "paused" }).catch(report); } },
        { label: "设备圈离线", onSelect: () => { void localCall("circle_settings", { mode: "offline" }).catch(report); } },
        { label: "查看收件箱", onSelect: () => { focus(); if (!peer() && !modal()) showPanel("inbox"); } },
        { type: "separator" },
        { label: "退出界面并停止后台", onSelect: () => {
          if (busy()) { focus(); return; }
          void run(async () => {
            try { await localCall("shutdown"); }
            catch (error) { focus(); throw error; }
            remove();
            Window.get("main")?.close();
          });
        } },
        { label: "退出窗口，保留后台会话", onSelect: () => {
          if (modal() || busy()) { focus(); return; }
          remove(); Window.get("main")?.close();
        } },
      ] });
      trayReady.set(true);
    } catch {
      trayReady.set(false);
      report(new Error("此环境无法使用系统托盘，关闭窗口仍会正常退出界面。"));
    }
  }
  effect(() => { trayEnabled(); queueMicrotask(update); });
  cleanup(() => { active = false; remove(); });
}

export function Preferences() {
  const desktop = signal<{ available?: boolean; autostart?: boolean; links?: boolean }>({});
  const configure = async (action: string) => {
    desktop.set(JSON.parse(await Nyoru.desktopSettings(action)));
  };
  void configure("status").catch(report);
  const font = signal(fontFamily());
  const size = signal(fontSize());
  const tray = signal(trayEnabled());
  const selectedTheme = signal<ThemeChoice>(themeChoice());
  const save = () => run(async () => {
    await saveSettings(font(), size(), tray(), selectedTheme());
    dismiss();
  });
  return <Panel title="桌面设置">
    <Title text="外观主题" />
    <View class="flex-row flex-wrap gap-2"><Each of={themeOptions}>{opt =>
      <Action small label={opt().label} selected={selectedTheme() === opt().id} onPress={() => selectedTheme.set(opt().id)} />}
    </Each></View>
    <Note text="可选择暮光夜猫、晨间浅色，或跟随系统明暗。" />
    <Title text="终端字体" />
    <View class="flex-row flex-wrap gap-2"><Each of={[defaultFont, "Consolas", "CaskaydiaCove Nerd Font Mono"]}>{name =>
      <Action small label={name()} selected={font() === name()} onPress={() => font.set(name())} />}
    </Each></View>
    <Field label="已安装的等宽字体名称" value={font()} max={96} set={font.set} />
    <View class="flex-row items-center gap-3">
      <Action small label="减小字号" disabled={size() <= 10} onPress={() => size.set(size() - 1)} />
      <Title text={size() + " pt"} />
      <Action small label="增大字号" disabled={size() >= 26} onPress={() => size.set(size() + 1)} />
      <Action small quiet label="恢复默认字体" onPress={() => { size.set(14); font.set(defaultFont); }} />
    </View>
    <View
      class="border p-4"
      style={{
        backgroundColor: theme().termBg,
        borderColor: theme().termBorder,
        borderRadius: radii.card,
        borderCurve: "continuous",
        boxShadow: theme().shadowCard,
      }}
    >
      <Text style={{ fontFamily: font() || defaultFont, fontSize: size(), color: theme().mint }}>dev@host ~ $ echo 0123456789</Text>
      <Text style={{ fontFamily: font() || defaultFont, fontSize: size(), color: theme().termFg }}>中文  AaBb  →  λ  0O1lI</Text>
    </View>
    <Title text="界面模式" />
    <View class="flex-row gap-2">
      <Action small label="清爽 SSH 模式" selected={!collabMode()} onPress={() => saveCollabMode(false)} />
      <Action small label="完整协作模式" selected={collabMode()} onPress={() => saveCollabMode(true)} />
    </View>
    <Note text="清爽模式默认隐藏 Agent 协作入口，仅在存在待接手或他人控制时显示状态条。" />
    <Title text="断线重连" />
    <View class="flex-row gap-2">
      <Action small label="手动重连" selected={!autoReconnect()} onPress={() => saveAutoReconnect(false)} />
      <Action small label="允许自动重连" selected={autoReconnect()} onPress={() => saveAutoReconnect(true)} />
    </View>
    <Note text="重连会建立新连接，绝不自动重发结果不明的输入。" />
    <Title text="关闭窗口时" />
    <View class="flex-row gap-2">
      <Action small label="退出界面" selected={!tray()} onPress={() => tray.set(false)} />
      <Action small label="收起到系统托盘" selected={tray()} onPress={() => tray.set(true)} />
    </View>
    <Note text="两种方式都会保留后台会话。收起后，点击托盘图标可恢复窗口。" />
    <If when={desktop().available}>
      <Title text="Windows 启动设置" />
      <View class="flex-row flex-wrap gap-2">
        <Action small selected={desktop().autostart} label={desktop().autostart ? "关闭登录时启动" : "登录时启动 Nyoru"}
          onPress={() => void run(() => configure(desktop().autostart ? "manual" : "autostart"))} />
        <Action small selected={desktop().links} label={desktop().links ? "取消邀请链接关联" : "用 Nyoru 打开邀请链接"}
          onPress={() => void run(() => configure(desktop().links ? "unregister" : "register"))} />
      </View>
    </If>
    <Title text="快捷键" />
    <Note text="Ctrl + K 命令面板　Ctrl + Shift + T 新建 SSH 连接　Ctrl + Shift + W 关闭标签　Ctrl + Tab 切换标签　Ctrl + Shift + D 分屏或合并" />
    <Note text="Ctrl + F 查找　Ctrl + Shift + C / V 复制或粘贴　Ctrl + 加号 / 减号 临时调整字号　Ctrl + 0 恢复默认字号" />
    <Action accent label="保存桌面设置" disabled={busy()} onPress={save} />
  </Panel>;
}
