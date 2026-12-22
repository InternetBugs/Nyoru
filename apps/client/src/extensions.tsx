import { Text, View, signal } from "nsh";
import { localCall } from "./client";
import { busy, run } from "./session-state";
import { Action, Copy, Field, Note, Panel, Title } from "./ui";
import { surfaceCardStyle, theme } from "./theme";

type Extension = { id: string; name: string; enabled: boolean; allowed_ops: string[] };
const groups = [
  { name: "查询", ops: ["whoami", "status", "prepare", "hosts", "sessions", "tasks", "session", "operation", "events", "memory", "resources"] },
  { name: "会话", ops: ["open", "exec", "input", "resize", "takeover", "claim", "observe", "tail", "search", "wait", "accept", "heartbeat", "close", "handoff", "share", "unshare", "private", "branch", "remember"] },
  { name: "文件", ops: ["file_list", "file_read", "file_write", "file_mkdir", "file_rename", "file_delete", "file_upload", "file_download"] },
  { name: "主机", ops: ["probe", "add_host", "unlock", "lock", "set_host_group", "set_host_tags", "set_host_jump", "forget_host", "import_scan", "import_commit"] },
];
export function Extensions() {
  const list = signal<Extension[]>([]);
  const name = signal("");
  const ops = signal<string[]>([]);
  const adding = signal(false);
  const confirm = signal("");
  const issued = signal<{ id: string; token: string } | null>(null);
  const load = async () => list.set((await localCall<{ items: Extension[] }>("extension_list")).items);
  void run(load);
  function toggle(op: string) {
    confirm.set("");
    ops.set(ops().includes(op) ? ops().filter(x => x !== op) : [...ops(), op]);
  }
  const add = () => {
    if (confirm() !== "+") { confirm.set("+"); return; }
    void run(async () => {
      const fresh = await localCall<{ id: string; token: string }>("extension_add", { name: name().trim(), allowed_ops: ops() });
      adding.set(false); name.set(""); ops.set([]); confirm.set(""); issued.set(fresh);
    });
  };
  return <Panel title="扩展管理" wide>
    <Note text="只勾选扩展实际需要的操作。Worker 会另外检查主机和会话权限。新扩展没有主机授权。" />
    <If when={issued()}>{item => <View class="gap-2">
      <Title text={"已签发给 " + item().id} />
      <Note warning text="长期令牌仅显示一次。妥善保存，注意剪贴板历史。" />
      <View selectable><Text class="text-sm" style={{ color: theme().mint }}>{item().token}</Text></View>
      <Copy value={item().token} label="复制扩展令牌" />
      <Action label="完成" onPress={() => { issued.set(null); void run(load); }} />
    </View>}</If>
    <If when={!issued() && !adding()}>
      <Action accent label="新建扩展" disabled={busy()} onPress={() => { confirm.set(""); adding.set(true); }} />
      <Each of={list()} key={e => e.id}>{e => <View class="gap-2 p-4" style={surfaceCardStyle()}>
        <Title text={e().name + (e().enabled ? " · 已启用" : " · 已停用")} />
        <Note text={e().id} /><Note text={e().allowed_ops.join("、")} />
        <View class="flex-row gap-2">
          <Action small label={e().enabled ? "停用" : "启用"} disabled={busy()} onPress={() => void run(async () => {
            confirm.set(""); await localCall("extension_enable", { id: e().id, enabled: !e().enabled }); await load();
          })} />
          <Action small danger label={confirm() === e().id ? "确认删除扩展" : "删除扩展"} disabled={busy()} onPress={() => {
            if (confirm() !== e().id) { confirm.set(e().id); return; }
            void run(async () => { await localCall("extension_remove", { id: e().id }); confirm.set(""); await load(); });
          }} />
        </View>
      </View>}</Each>
    </If>
    <If when={adding()}>
      <Field label="扩展名称" value={name()} set={v => { name.set(v); confirm.set(""); }} max={80} />
      <Each of={groups}>{section => <View class="gap-1">
        <Title text={section().name} />
        <View class="flex-row flex-wrap gap-1"><Each of={section().ops}>{op =>
          <Action small label={op()} selected={ops().includes(op())} disabled={busy()} onPress={() => toggle(op())} />}
        </Each></View>
      </View>}</Each>
      <Note warning text={ops().length ? "即将允许 " + ops().join("、") : "尚未选择任何操作。"} />
      <Action accent label={confirm() === "+" ? "确认签发长期令牌" : "创建扩展"} disabled={busy() || !name().trim() || !ops().length} onPress={add} />
    </If>
  </Panel>;
}
