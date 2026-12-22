import { Buffer } from "buffer";
import { Canvas, Picker, Text, View, cleanup, computed, signal } from "nsh";
import { Input } from "nsh/base";
import { Nyoru } from "nyoru-native";
import { basename } from "path";
import { fileURLToPath } from "url";
import { localCall } from "./client";
import { busy, clearError, identity, peer, refresh, run, showPanel, workspace } from "./session-state";
import { hostTileIndex, radii, surfaceCardStyle, theme } from "./theme";
import { hoverLift } from "./motion";
import { Action, Copy, Field, Icon, Note, Panel, Title, fieldClass, fieldStyle } from "./ui";

type SshKey = {
  id: string;
  name: string;
  algorithm: string;
  fingerprint: string;
  public_key: string;
  host_count: number;
};

export function canManageKeys() {
  const me = identity();
  return !!me?.local && me.owner && !me.demo && !peer();
}

function algorithm(key: SshKey) {
  return key.algorithm.replace(/^ssh-/, "").toUpperCase();
}

const limit = 128 * 1024;
export async function pickPrivateKey() {
  const [item] = await Picker.pickFiles({ maxSize: limit });
  if (!item) return;
  if (!item.file) throw new Error("请选择 128 KiB 以内的私钥文件。");
  return { name: item.name, pem: await item.file.text() };
}

function KeyFileDrop(p: { load: (pem: string, name: string) => void }) {
  const dragging = signal(false);
  const pick = () => run(async () => {
    const picked = await pickPrivateKey();
    if (picked) p.load(picked.pem, picked.name);
  });
  return <View class="gap-4 p-4" style={surfaceCardStyle()}>
    <View testID="key-file-drop" role="button" accessibilityLabel="拖放私钥文件" disabled={busy()}
      onPress={pick}
      onFileDragEnter={() => dragging.set(!busy())} onFileDragLeave={() => dragging.set(false)}
      onFileDrop={e => {
        dragging.set(false);
        void run(async () => {
          if (e.uris.length !== 1 || e.links.length || !e.uris[0].startsWith("file:///")) {
            throw new Error("请一次拖入一个本机私钥文件。");
          }
          const path = fileURLToPath(e.uris[0]);
          p.load(await Nyoru.readPrivateKey(path), basename(path));
        });
      }}
      class="h-28 items-center justify-center gap-2.5 border"
      style={{
        borderStyle: "dashed",
        borderRadius: radii.control,
        borderCurve: "continuous",
        borderColor: dragging() ? theme().accent : theme().borderStrong,
        backgroundColor: dragging() ? theme().accentSoft : theme().bgInput,
      }}>
      <Canvas style={{ width: 40, height: 50, pointerEvents: "none" }} draw={cx => {
        cx.strokeStyle = theme().textMuted;
        cx.lineCap = "round";
        cx.lineJoin = "round";
        cx.setLineDash([1.5, 2.5]);
        cx.beginPath();
        cx.roundRect(15, 1, 21, 25, 3);
        cx.stroke();
        cx.setLineDash([]);
        cx.lineWidth = 1.8;
        cx.beginPath();
        cx.moveTo(21.5, 13);
        cx.lineTo(29.5, 13);
        cx.moveTo(25.5, 9);
        cx.lineTo(25.5, 17);
        cx.stroke();
        cx.beginPath();
        cx.roundRect(3, 23, 21, 26, 3);
        cx.fillStyle = dragging() ? theme().accentSoft : theme().bgSurface;
        cx.fill();
        cx.stroke();
        cx.strokeStyle = theme().importAccent?.normal ?? theme().accent;
        cx.beginPath();
        cx.moveTo(27, 35);
        cx.lineTo(18, 35);
        cx.lineTo(18, 44);
        cx.moveTo(18, 35);
        cx.lineTo(28, 45);
        cx.stroke();
      }} />
      <Text class="text-sm" style={{ color: dragging() ? theme().accentLabel : theme().textSecondary }}>
        {dragging() ? "松开以载入私钥" : "将私钥文件拖放到这里"}
      </Text>
    </View>
    <Action accent={theme().importAccent ?? true} label="从密钥文件导入" hint="选择私钥文件" disabled={busy()} onPress={pick} />
  </View>;
}

function privateKeyError(text: string) {
  if (Buffer.byteLength(text, "utf8") > limit) return "私钥不能超过 128 KiB。";
  if (!text.includes("PRIVATE KEY-----")) return "请填写完整的 SSH 私钥，公钥请填在下方。";
  return "";
}

function KeyForm(p: { importing: boolean; close: () => void; added: (key: SshKey) => void }) {
  const name = signal("");
  const file = signal("");
  const pem = signal("");
  const publicKey = signal("");
  const certificate = signal("");
  const original = signal("");
  const pass = signal("");
  const repeat = signal("");
  const problem = computed(() => pem() ? privateKeyError(pem()) : "");
  const ready = () => !!pem() && !problem();
  function clearPassphrases() {
    original.set("");
    pass.set("");
    repeat.set("");
  }
  function fileLabel(filename: string) {
    const label = Array.from(filename).slice(0, 64).join("");
    return Buffer.byteLength(label, "utf8") <= 128 ? label : "";
  }
  function changeKey(text: string, filename = "") {
    if (filename || file()) {
      if (!name().trim() || name() === fileLabel(file())) name.set(fileLabel(filename));
    }
    file.set(filename);
    pem.set(text);
    clearPassphrases();
  }
  cleanup(() => { pem.set(""); clearPassphrases(); });
  const valid = () => (p.importing ? ready() : !!name().trim()) &&
    !!pass().trim() && Array.from(pass()).length >= 8 && pass() === repeat();
  const save = () => run(async () => {
    if (!valid()) return;
    if (Buffer.byteLength(name().trim(), "utf8") > 128) throw new Error("密钥名称过长，请缩短后重试。");
    if (Buffer.byteLength(publicKey(), "utf8") > limit || Buffer.byteLength(certificate(), "utf8") > limit) {
      throw new Error("公钥和证书各自不能超过 128 KiB。");
    }
    const key = await localCall<SshKey>(p.importing ? "ssh_key_import" : "ssh_key_generate", {
      name: name().trim() || undefined, key_passphrase: pass(),
      ...(p.importing ? {
        pem: pem(), passphrase: original() || undefined,
        public_key: publicKey().trim() || undefined, certificate: certificate().trim() || undefined,
      } : {}),
    });
    p.added(key);
  });
  return <View class={p.importing ? "w-full self-center gap-3.5" : "gap-3 p-5"}
    style={p.importing ? { maxWidth: 344 } : { maxWidth: 540, ...surfaceCardStyle() }}>
    <If when={!p.importing}>
      <Title text="生成 Ed25519 密钥" />
      <Field autoFocus label="密钥名称" value={name()} set={name.set} max={64} readonly={busy()} />
    </If>
    <If when={p.importing}>
      <View class="h-[52px] flex-row items-center gap-2.5 px-4" style={surfaceCardStyle()}>
        <Icon name="lock" size={18} />
        <Text class="flex-1 text-sm font-medium" style={{ color: theme().textSecondary }}>个人密钥库</Text>
        <Action small quiet pill label="" hint="取消导入" icon="close" disabled={busy()} onPress={p.close} />
      </View>
      <View class="gap-2.5 p-4" style={surfaceCardStyle()}>
        <Field compact label="密钥名称" value={name()} set={name.set} max={64} readonly={busy()} />
        <If when={!file()}>
          <Field compact secret multiline label="私钥" placeholder="私钥 *" value={pem()} set={changeKey} max={limit + 1} readonly={busy()} />
          <If when={!!problem()}><Note warning text={problem()} /></If>
        </If>
        <If when={!!file()}>
          <View
            class="flex-row items-center gap-2 border p-2.5"
            style={{ borderColor: theme().border, borderRadius: radii.control, borderCurve: "continuous", backgroundColor: theme().bgInput }}
          >
            <Icon name="key" color={theme().mint} />
            <Text class="min-w-0 flex-1 text-sm" style={{ color: theme().textPrimary, numberOfLines: 1 }}>{file()}</Text>
            <Action small quiet label="移除" disabled={busy()} onPress={() => changeKey("")} />
          </View>
        </If>
        <Field compact multiline label="公钥" value={publicKey()} set={publicKey.set} max={limit + 1} readonly={busy()} />
        <Field compact multiline label="证书" value={certificate()} set={certificate.set} max={limit + 1} readonly={busy()} />
      </View>
      <If when={!ready()}>
        <KeyFileDrop load={(text, filename) => {
          const message = privateKeyError(text);
          if (message) throw new Error(message);
          changeKey(text, filename);
        }} />
      </If>
    </If>
    <If when={!p.importing || ready()}>
      <View class={p.importing ? "gap-2.5 p-4" : "gap-3"} style={p.importing ? surfaceCardStyle() : undefined}>
        <If when={p.importing}>
          <Field compact secret label="原私钥口令，未加密可留空" value={original()} set={original.set} readonly={busy()} />
        </If>
        <Field compact={p.importing} secret label="密钥保管口令，至少 8 个字符" value={pass()} set={pass.set} readonly={busy()} />
        <Field compact={p.importing} secret label="再次输入密钥保管口令" value={repeat()} set={repeat.set} readonly={busy()} submit={save} />
        <If when={!!repeat() && repeat() !== pass()}><Note warning text="两次输入的口令不同。" /></If>
        <If when={!p.importing}><Note text="私钥在本机加密保存。锁定主机或重启后台后，需用保管口令解锁。" /></If>
        <View class="flex-row justify-end gap-2">
          <Action label="取消" disabled={busy()} onPress={p.close} />
          <Action accent={p.importing ? theme().importAccent ?? true : true}
            label={p.importing ? "确认导入" : "生成密钥"} disabled={busy() || !valid()} onPress={save} />
        </View>
      </View>
    </If>
  </View>;
}

function KeyTile(p: { item: SshKey; active: boolean; compact?: boolean; press: () => void }) {
  const hovered = signal(false);
  const idx = hostTileIndex(p.item.id);
  return <View role="button" testID={"key-" + p.item.id} accessibilityLabel={p.item.name}
    onMouseEnter={() => hovered.set(true)} onMouseLeave={() => hovered.set(false)}
    onPress={() => { if (!busy()) p.press(); }}
    class={"flex-row items-center gap-3 motion-safe:active:scale-[0.985] " + (p.compact ? "p-2.5" : "p-3.5")}
    style={{
      ...surfaceCardStyle({ hovered: hovered(), active: p.active, radius: p.compact ? radii.control : radii.card }),
      ...(p.compact ? {} : hoverLift(hovered(), -2)),
    }}>
    <View
      class={"shrink-0 items-center justify-center " + (p.compact ? "h-8 w-8" : "h-10 w-10")}
      style={{
        backgroundColor: theme().hostTiles[idx],
        backgroundImage: theme().hostTileGradients[idx],
        borderRadius: p.compact ? radii.mini : radii.control,
        borderCurve: "continuous",
      }}
    >
      <Icon name="key" size={p.compact ? 16 : 20} color="#FFFFFF" />
    </View>
    <View class="min-w-0 flex-1 gap-1">
      <Text class="text-sm font-semibold" style={{ color: theme().textPrimary, numberOfLines: 1 }}>{p.item.name}</Text>
      <Text class="text-xs" style={{ color: theme().textSecondary, numberOfLines: 1 }}>
        {algorithm(p.item) + "  ·  " + (p.compact ? p.item.fingerprint.slice(0, 18) + "…" : p.item.host_count + " 台主机")}
      </Text>
    </View>
  </View>;
}

function KeyDetails(p: { item: SshKey; changed: (keys: SshKey[]) => void }) {
  const name = signal(p.item.name);
  const renaming = signal(false);
  const deleting = signal(false);
  const hosts = () => workspace().hosts.filter(h => h.ssh_key_id === p.item.id);
  const change = (op: string) => run(async () => {
    await localCall(op, { key_id: p.item.id, name: op === "ssh_key_rename" ? name().trim() : undefined });
    renaming.set(false);
    deleting.set(false);
    p.changed(await localCall<SshKey[]>("ssh_key_list"));
    await refresh();
  });
  return <View class="gap-3 p-4" style={surfaceCardStyle()}>
    <View class="flex-row flex-wrap items-center gap-2">
      <Text class="min-w-0 flex-1 text-base font-semibold" style={{ color: theme().textPrimary, numberOfLines: 1 }}>{p.item.name}</Text>
      <Action small label="重命名" disabled={busy()} onPress={() => { deleting.set(false); name.set(p.item.name); renaming.set(true); }} />
      <Action small danger label="删除密钥" disabled={busy() || !!p.item.host_count} onPress={() => { renaming.set(false); deleting.set(true); }} />
    </View>
    <If when={renaming()}>
      <Field label="新密钥名称" value={name()} set={name.set} max={64} />
      <View class="flex-row gap-2">
        <Action small label="取消" disabled={busy()} onPress={() => renaming.set(false)} />
        <Action small accent label="保存名称" disabled={busy() || !name().trim()} onPress={() => change("ssh_key_rename")} />
      </View>
    </If>
    <If when={deleting()}>
      <Note warning text="删除后无法从密钥库恢复私钥。服务器上的公钥需要单独移除。" />
      <View class="flex-row gap-2">
        <Action small label="取消" disabled={busy()} onPress={() => deleting.set(false)} />
        <Action small danger label="确认删除密钥" disabled={busy()} onPress={() => change("ssh_key_delete")} />
      </View>
    </If>
    <View selectable class="gap-1.5">
      <Text class="text-sm" style={{ color: theme().mint }}>{p.item.fingerprint}</Text>
      <Text class="text-xs" style={{ color: theme().textSecondary, numberOfLines: 3 }}>{p.item.public_key}</Text>
    </View>
    <View class="flex-row flex-wrap gap-2">
      <Copy value={p.item.public_key} label="复制公钥" />
      <Copy value={p.item.fingerprint} label="复制指纹" />
    </View>
    <Note text="将公钥添加到服务器目标用户的 ~/.ssh/authorized_keys，每把公钥占一行。" />
    <If when={!!p.item.host_count}>
      <Title text="使用此密钥的主机" />
      <View class="flex-row flex-wrap gap-2">
        <Each of={hosts()} key={h => h.id}>{h => <Action small icon="host" label={h().name} onPress={() => showPanel("host", h().id)} />}</Each>
      </View>
      <Note text="删除密钥前，请先更换这些主机的登录凭据。" />
    </If>
  </View>;
}

export function KeyLibrary(p: { width: number }) {
  const list = signal<SshKey[]>([]);
  const query = signal("");
  const selected = signal("");
  const form = signal("");
  const grid = signal(true);
  const load = () => run(async () => list.set(await localCall<SshKey[]>("ssh_key_list")));
  void load();
  const filtered = () => list().filter(k =>
    [k.name, k.algorithm, k.fingerprint].join(" ").toLowerCase().includes(query().trim().toLowerCase()));
  const columns = () => !grid() || p.width < 570 ? "100%" : p.width < 860 ? "48%" : "32%";
  const cancel = () => { form.set(""); clearError(); };
  return <Panel title={form() === "import" ? "导入 SSH 私钥" : "SSH 密钥"} wide>
    <If when={!form()}>
      <View class="flex-row flex-wrap items-center gap-2">
        <Action icon="plus" label="新建密钥" accent disabled={busy()} onPress={() => form.set("new")} />
        <Action icon="upload" label="导入私钥" disabled={busy()} onPress={() => form.set("import")} />
        <Input class={"min-w-[150px] flex-1 " + fieldClass} value={query()} style={fieldStyle()}
          placeholder="搜索名称、类型或指纹" accessibilityLabel="搜索密钥" onChange={e => query.set(e.value)} />
        <Action small quiet label="" icon={grid() ? "list" : "grid"} hint={grid() ? "列表视图" : "网格视图"} onPress={() => grid.set(!grid())} />
        <Action small quiet label="" icon="refresh" hint="刷新密钥" disabled={busy()} onPress={load} />
      </View>
      <If when={!filtered().length && !busy()}>
        <Note text={list().length ? "没有匹配的密钥。" : "生成一把新密钥，或导入已有私钥。连接主机时可按名称选择。"} />
      </If>
      <View class="flex-row flex-wrap gap-3">
        <Each of={filtered()} key={k => k.id}>{item => <View style={{ width: columns() }}>
          <KeyTile item={item()} active={item().id === selected()} press={() => selected.set(item().id === selected() ? "" : item().id)} />
        </View>}</Each>
      </View>
      <Each of={filtered().filter(k => k.id === selected())} key={k => k.id}>{item =>
        <KeyDetails item={item()} changed={list.set} />}</Each>
    </If>
    <If when={!!form()}>
      <KeyForm importing={form() === "import"} close={cancel} added={item => {
        list.set([item, ...list()]); query.set(""); selected.set(item.id); form.set("");
      }} />
    </If>
  </Panel>;
}

export function KeyPicker(p: { id: string; select: (id: string) => void }) {
  const list = signal<SshKey[]>([]);
  const query = signal("");
  const adding = signal(false);
  void run(async () => list.set(await localCall<SshKey[]>("ssh_key_list")));
  return <View class="gap-2">
    <If when={!adding()}>
      <If when={list().length > 4}>
        <Field label="搜索密钥" value={query()} set={query.set} />
      </If>
      <Each of={list().filter(k => k.name.toLowerCase().includes(query().trim().toLowerCase()))} key={k => k.id}>{item =>
        <KeyTile item={item()} compact active={item().id === p.id} press={() => p.select(item().id)} />}</Each>
      <Action small quiet icon="plus" label="导入私钥到密钥库" disabled={busy()} onPress={() => { p.select(""); adding.set(true); }} />
    </If>
    <If when={adding()}>
      <View class="rounded-[10px] p-2.5" style={{ backgroundColor: theme().bgCanvas }}>
        <KeyForm importing close={() => { clearError(); adding.set(false); }} added={item => {
          list.set([item, ...list()]); query.set(""); p.select(item.id); adding.set(false);
        }} />
      </View>
    </If>
  </View>;
}
