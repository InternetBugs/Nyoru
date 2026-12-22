import { Buffer } from "buffer";
import { Picker, Text, View, signal } from "nsh";
import { pickSavePath } from "nsh/desktop";
import { ContextMenu, Editor, Input } from "nsh/base";
import { call, RpcError } from "./client";
import { currentHost } from "./hosts";
import { fontFamily, fontSize } from "./settings";
import { activeFrame, busy, dismiss, run } from "./session-state";
import { Transfer, joinRemote, maxFileSize } from "./transfer";
import { Action, Copy, Field, Note, Panel, Title, fieldClass, fieldStyle } from "./ui";
import { popupCardStyle, radii, surfaceCardStyle, theme } from "./theme";

type Entry = { name: string; size: number; is_dir: boolean; is_symlink?: boolean; permissions?: number; mtime?: number };
type Document = { path: string; text: string; version: string };
type Change = { op: "mkdir" | "rename" | "delete"; from?: string };
const sizeLabel = (n: number) => n < 1024 ? n + " B" : n < 1048576 ? (n / 1024).toFixed(1) + " KiB" : (n / 1048576).toFixed(1) + " MiB";
const permLabel = (p?: number) => p === undefined ? "" : (p & 0o777).toString(8).padStart(3, "0");
const timeLabel = (t?: number) => t ? new Date(t * 1000).toISOString().slice(0, 16).replace("T", " ") : "";
const parentOf = (dir: string) => {
  if (dir === "." || dir === "/") return dir;
  const parts = dir.split("/").filter(Boolean);
  if (dir.startsWith("/")) return parts.length <= 1 ? "/" : "/" + parts.slice(0, -1).join("/");
  return parts.slice(0, -1).join("/") || ".";
};

async function read(host_id: string, path: string): Promise<Document> {
  const r = await call<{ data: string; version: string }>("file_read", { host_id, path });
  const raw = Buffer.from(r.data, "base64");
  const text = raw.toString("utf8");
  if (!r.version || text.includes("\0") || Buffer.from(text, "utf8").toString("base64") !== r.data) {
    throw new Error("仅支持带版本号的 UTF-8 文本。其他文件请下载后查看。");
  }
  return { path, text, version: r.version };
}

export function Files() {
  const host = currentHost()!;
  const host_id = host.id;
  const startDir = activeFrame()?.host_id === host_id && activeFrame()?.cwd ? activeFrame()!.cwd! : ".";
  const dir = signal(startDir);
  const address = signal(startDir);
  const entries = signal<Entry[]>([]);
  const change = signal<Change | null>(null);
  const name = signal("");
  const draft = signal<Document | null>(null);
  const remote = signal<Document | null>(null);
  const text = signal("");
  const discard = signal(false);
  const message = signal("");
  const task = signal<Transfer | null>(null);
  const upload = signal<File | null>(null);
  const dirty = () => !!draft() && draft()?.text !== text();
  const close = () => {
    if (task()) { message.set("请先完成或取消传输。"); return; }
    if (dirty()) { discard.set(true); return; }
    dismiss();
  };
  async function list(path = dir()) {
    if (!path || path.includes("\0") || path.includes("\\") || path.split("/").includes("..") || /^[a-z]:/i.test(path)) throw new Error("无效路径，不支持 .. 或反斜杠。");
    const isAbs = path.startsWith("/");
    const parts = path.split("/").filter(part => part && part !== ".");
    const value = isAbs ? ("/" + parts.join("/")) : (parts.join("/") || ".");
    const result = await call<{ entries: Entry[] }>("file_list", { host_id, path: value });
    entries.set(result.entries.filter(e => e.name !== "." && e.name !== "..").sort((a,b) => Number(b.is_dir) - Number(a.is_dir) || a.name.localeCompare(b.name)));
    dir.set(value); address.set(value); change.set(null);
  }
  void run(() => list());
  function edit(doc: Document | null) {
    text.set(doc?.text ?? ""); draft.set(doc); remote.set(null); discard.set(false); message.set("");
  }
  const save = () => run(async () => {
    const d = draft()!;
    const data = Buffer.from(text(), "utf8");
    if (data.length > 1048576) throw new Error("编辑内容超过 1 MiB，请使用分块上传。");
    try {
      await call("file_write", { host_id, path: d.path, data: data.toString("base64"), overwrite: true, expected_version: d.version });
    } catch (cause) {
      if (!(cause instanceof RpcError) || cause.code !== "SFTP_CONFLICT") throw cause;
      remote.set(await read(host_id, d.path));
      return;
    }
    const fresh = await read(host_id, d.path);
    if (fresh.text !== text()) { remote.set(fresh); return; }
    edit(fresh); message.set("已保存并复查");
  });
  const apply = () => run(async () => {
    const c = change()!;
    const path = joinRemote(dir(), c.from ?? name());
    await call("file_" + c.op, { host_id, path, ...(c.op === "rename" ? { to: joinRemote(dir(), name()) } : {}) });
    change.set(null); await list();
  });
  async function transfer(job: Transfer) {
    task.set(job); message.set("");
    await job.run();
    if (job.state() === "done") {
      task.set(null); message.set("文件已传输，SHA-256 校验通过。"); await list();
    }
  }
  function choose() {
    void run(async () => {
      const [item] = await Picker.pickFiles({ maxSize: maxFileSize });
      if (!item) return;
      if (!item.file) throw new Error("文件上限为 512 MiB。");
      joinRemote(dir(), item.name);
      upload.set(item.file);
    });
  }
  function download(item: Entry) {
    void run(async () => {
      const path = joinRemote(dir(), item.name);
      const destination = await pickSavePath({ fileName: item.name.replace(/[<>:"|?*]/g, "_"), title: "另存为新文件" });
      if (destination) await transfer(new Transfer(host_id, path, { destination, size: item.size }));
    });
  }
  function open(item: Entry) {
    void run(async () => {
      const path = joinRemote(dir(), item.name);
      if (item.is_dir) await list(path);
      else edit(await read(host_id, path));
    });
  }
  function prompt(op: Change["op"], from?: string) {
    change.set({ op, from }); name.set(from ?? ""); message.set("");
  }
  return <Panel wide title={"文件 · " + host.name} close={close}>
    <If when={!!message()}><Note text={message()} /></If>
    <If when={!!draft()}>
      <Title text={draft()!.path} />
      <View
        class="h-64 overflow-hidden border"
        style={{ borderColor: theme().termBorder, backgroundColor: theme().termBg, borderRadius: radii.card, borderCurve: "continuous" }}
      >
        <Editor
          testID="file-editor"
          value={text()}
          language={draft()!.path.split("/").pop() ?? "txt"}
          readOnly={busy()}
          lineNumbers
          fontFamily={fontFamily()}
          fontSize={Math.max(12, fontSize() - 1)}
          accessibilityLabel="文件内容"
          placeholder="文件内容"
          class="flex-1"
          onChange={e => { text.set(e.value); message.set(""); }}
        />
      </View>
      <If when={!!remote()}>
        <Note warning text="远端版本已变化。你的内容还在上方，请对照最新内容后处理。" />
        <Input readonly multiline value={remote()!.text} class={fieldClass + " h-28"} />
        <View class="flex-row gap-2">
          <Action label="载入远端版本" onPress={() => edit(remote())} />
          <Action label="保留草稿，以最新版本为基准" onPress={() => { draft.set(remote()); remote.set(null); }} />
        </View>
      </If>
      <View class="flex-row items-center gap-2">
        <Action label="返回目录" disabled={busy()} onPress={() => dirty() ? discard.set(true) : edit(null)} />
        <Copy value={text()} label="复制草稿" />
        <View class="flex-1" />
        <Action label="保存并复查" accent onPress={save} disabled={!dirty() || busy() || !!remote()} />
      </View>
      <If when={discard()}><View class="flex-row gap-2">
        <Action danger label="放弃修改" onPress={() => edit(null)} /><Action label="继续编辑" onPress={() => discard.set(false)} />
      </View></If>
    </If>
    <If when={task()}>{job => <View class="gap-2">
      <Title text={job().path} />
      <Note text={sizeLabel(job().offset()) + " / " + sizeLabel(job().size)} />
      <View class="h-1.5 overflow-hidden rounded-full" style={{ backgroundColor: theme().bgSurfaceActive }}><View class="h-1.5 rounded-full" style={{ backgroundColor: theme().mint, width: `${job().offset() * 100 / Math.max(1, job().size)}%` }} /></View>
      <If when={job().state() === "running"}><Action label="暂停" onPress={() => job().pause()} /></If>
      <If when={job().state() === "paused"}><Action label="查询进度并继续" disabled={busy()} onPress={() => void run(() => transfer(job()))} /></If>
      <If when={job().state() !== "running"}>
        <Action label={job().state() === "unknown" ? "关闭并保留未知结果" : "取消传输"} disabled={busy()} onPress={() => void run(async () => { await job().cancel(); task.set(null); })} />
      </If>
    </View>}</If>
    <If when={upload()}>{file => <View class="gap-2">
      <Title text={file().name + " · " + sizeLabel(file().size)} />
      <Note text={"目标目录  " + dir()} />
      <View class="flex-row gap-2">
        <Action label="取消" onPress={() => upload.set(null)} />
        <Action accent label="确认上传" disabled={busy()} onPress={() => void run(async () => {
          const job = new Transfer(host_id, joinRemote(dir(), file().name), { file: file(), overwrite: false });
          upload.set(null); await transfer(job);
        })} />
      </View>
    </View>}</If>
    <If when={!!change()}>
      <If when={change()?.op !== "delete"}><Field label="名称" value={name()} set={name.set} /></If>
      <If when={change()?.op === "delete"}><Note warning text={"将永久删除当前目录下的 “" + name() + "”。"} /></If>
      <View class="flex-row gap-2"><Action label="取消" onPress={() => change.set(null)} disabled={busy()} />
        <Action label={change()?.op === "delete" ? "确认删除" : "保存名称"} danger={change()?.op === "delete"} onPress={apply} disabled={busy() || !name().trim()} />
      </View>
    </If>
    <If when={!draft() && !task() && !change() && !upload()}>
      <View class="flex-row flex-wrap items-center gap-1.5">
        <Action small label="上级" disabled={busy() || dir() === "." || dir() === "/"} onPress={() => void run(() => list(parentOf(dir())))} />
        <Input class={fieldClass + " min-w-[120px] flex-1"} style={fieldStyle()} value={address()} onChange={e => address.set(e.value)} placeholder="远程路径，支持 / 绝对路径" onSubmit={() => void run(() => list(address()))} />
        <Action small label="前往" onPress={() => void run(() => list(address()))} disabled={busy()} />
        <Action small label="新建目录" onPress={() => prompt("mkdir")} disabled={busy()} />
        <Action small label="上传" accent onPress={choose} disabled={busy()} />
      </View>
      <If when={!entries().length}><Note text={busy() ? "正在读取目录…" : "目录为空"} /></If>
      <Each of={entries()}>{item => <ContextMenu
        popupStyle={popupCardStyle(148)}
        trigger={<View class="flex-row items-center gap-2 px-3 py-2" style={surfaceCardStyle({ radius: radii.control })}>
          <View role="button" class="flex-1 py-0.5 motion-safe:transition-colors motion-safe:duration-150" disabled={busy()} onPress={() => open(item())}>
            <Text class="text-sm" style={{ color: item().is_dir ? theme().accentLabel : item().is_symlink ? theme().mint : theme().textPrimary }}>
              {item().name + (item().is_dir ? "/" : item().is_symlink ? " →" : "")}
            </Text>
            <If when={item().permissions !== undefined || !!item().mtime}>
              <Text class="text-[11px]" style={{ color: theme().textMuted }}>
                {[permLabel(item().permissions), timeLabel(item().mtime)].filter(Boolean).join(" · ")}
              </Text>
            </If>
          </View>
          <If when={!item().is_dir}><Note text={sizeLabel(item().size)} /><Action small label="下载" disabled={busy()} onPress={() => download(item())} /></If>
          <Action small label="重命名" disabled={busy()} onPress={() => prompt("rename", item().name)} />
          <Action small quiet label="删除" disabled={busy()} onPress={() => prompt("delete", item().name)} />
        </View>}
      >
        <View class="gap-0.5">
          <Action small quiet label={item().is_dir ? "打开目录" : "编辑文件"} onPress={() => open(item())} />
          <If when={!item().is_dir}><Action small quiet label="下载到本地" onPress={() => download(item())} /></If>
          <Action small quiet label="重命名" onPress={() => prompt("rename", item().name)} />
          <Action small danger label="删除" onPress={() => prompt("delete", item().name)} />
        </View>
      </ContextMenu>}</Each>
    </If>
  </Panel>;
}
