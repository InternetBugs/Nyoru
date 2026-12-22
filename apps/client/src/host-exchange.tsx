import { Buffer } from "buffer";
import { Scroll, Text, View, computed, signal } from "nsh";
import { pickSavePath } from "nsh/desktop";
import { Nyoru } from "nyoru-native";
import { encodeHosts, hostFormats, type HostFormat } from "./host-formats";
import { hostTarget } from "./model";
import { busy, identity, online, peer, run, showPanel, workspace } from "./session-state";
import { radii, theme } from "./theme";
import { Action, Copy, Field, Note, Panel } from "./ui";

export function canExchangeHosts() {
  const me = identity();
  return !peer() && !!me?.owner && (me.local || !!me.demo);
}

export function HostExchangeActions() {
  return <If when={canExchangeHosts()}>
    <Action small quiet icon="upload" id="import-hosts" label="导入" disabled={!online() || busy()} onPress={() => showPanel("import")} />
    <Action small quiet icon="download" id="export-hosts" label="导出" disabled={busy() || !workspace().hosts.length} onPress={() => showPanel("export")} />
  </If>;
}

export function FormatButtons(p: { value: HostFormat; set: (format: HostFormat) => void }) {
  return <View class="flex-row items-center gap-1">
    <Each of={Object.keys(hostFormats) as HostFormat[]}>{format =>
      <Action small quiet label={hostFormats[format()]} selected={p.value === format()}
        disabled={busy()} onPress={() => p.set(format())} />}
    </Each>
  </View>;
}

// Use the native temporary file and publish only when all UTF-8 bytes arrived.
export async function saveHostFile(path: string, content: string) {
  const id = crypto.randomUUID();
  const data = Buffer.from(content, "utf8");
  const chunkSize = 512 * 1024;
  await Nyoru.beginDownload(id, path, data.length);
  try {
    for (let offset = 0; offset < data.length; offset += chunkSize) {
      const chunk = data.subarray(offset, offset + chunkSize);
      await Nyoru.appendDownload(id, offset, Buffer.from(chunk).toString("base64"));
    }
    await Nyoru.endDownload(id, true);
  } catch (cause) {
    await Nyoru.endDownload(id, false);
    throw cause;
  }
}

export function ExportHosts() {
  const format = signal<HostFormat>("openssh");
  const hosts = workspace().hosts;
  const selected = signal(new Set(hosts.map(h => h.id)));
  const chosen = computed(() => hosts.filter(h => selected().has(h.id)));
  const saved = signal("");
  const output = computed(() => {
    if (!chosen().length) return { text: "", error: "" };
    try {
      return { text: encodeHosts(format(), chosen()), error: "" };
    } catch (e) {
      return { text: "", error: e instanceof Error ? e.message : String(e) };
    }
  });
  function select(ids: Set<string>) {
    saved.set("");
    selected.set(ids);
  }
  function toggle(id: string) {
    const ids = new Set(selected());
    if (ids.has(id)) ids.delete(id);
    else ids.add(id);
    select(ids);
  }
  const save = () => run(async () => {
    if (!canExchangeHosts() || identity()?.demo || !output().text) return;
    const content = output().text;
    const ext = format() === "openssh" ? "conf" : format();
    const path = await pickSavePath({
      title: "导出主机到新文件", fileName: "nyoru-hosts." + ext,
      filters: [{ name: hostFormats[format()], extensions: [ext] }],
    });
    if (!path) return;
    await saveHostFile(path, content);
    saved.set(path);
  });
  return <Panel title="导出主机">
    <FormatButtons value={format()} set={value => { format.set(value); saved.set(""); }} />
    <Note text="只导出名称、地址、端口和用户名。密码和私钥请使用加密备份。" />
    <View class="flex-row items-center justify-between">
      <Text class="text-xs font-medium" style={{ color: theme().textSecondary }}>已选 {chosen().length} / {hosts.length} 台主机</Text>
      <Action small quiet label={selected().size === hosts.length ? "取消全选" : "全选"} disabled={busy()}
        onPress={() => select(selected().size === hosts.length ? new Set() : new Set(hosts.map(h => h.id)))} />
    </View>
    <Scroll style={{ maxHeight: 152 }}>
      <View class="gap-1">
        <Each of={hosts} key={host => host.id}>{h =>
          <View role="checkbox" testID={"export-host-" + h().id} accessibilityLabel={h().name}
            accessibilityState={{ checked: selected().has(h().id) }}
            disabled={busy()} onPress={() => toggle(h().id)}
            class="h-9 flex-row items-center gap-2 border px-3 motion-safe:transition-colors motion-safe:duration-150"
            style={{
              backgroundColor: selected().has(h().id) ? theme().accentSoft : theme().bgSurface,
              borderColor: selected().has(h().id) ? theme().accentBorder : theme().borderSubtle,
              borderRadius: radii.control,
              borderCurve: "continuous",
            }}>
            <Text class="w-4 font-semibold" style={{ color: theme().accentLabel }}>{selected().has(h().id) ? "✓" : ""}</Text>
            <Text class="min-w-0 flex-1 text-xs" style={{ color: theme().textPrimary, numberOfLines: 1 }}>{h().name}</Text>
            <Text class="min-w-0 flex-1 text-xs" style={{ color: theme().textSecondary, numberOfLines: 1 }}>{hostTarget(h())}</Text>
          </View>}
        </Each>
      </View>
    </Scroll>
    <If when={chosen().some(h => !!h.jump?.length)}><Note warning text="所选主机包含跳板链，迁移后需在目标客户端重新设置。" /></If>
    <If when={!!output().error}><Note warning text={output().error} /></If>
    <If when={!!output().text}>
      <Field readonly multiline id="export-preview" label="导出预览" value={output().text} set={() => {}} />
      <If when={!!saved()}><Note text={"已保存到 " + saved()} /></If>
      <View class="flex-row items-center justify-end gap-2">
        <Copy label="复制配置" value={output().text} />
        <If when={!identity()?.demo}>
          <Action accent label="另存为文件" disabled={busy()} onPress={() => void save()} />
        </If>
      </View>
    </If>
  </Panel>;
}
