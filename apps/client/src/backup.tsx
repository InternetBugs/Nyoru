import { View, signal } from "nsh";
import { localCall } from "./client";
import { busy, refresh, run, workspace } from "./session-state";
import { Action, Copy, Field, Note, Panel, Title } from "./ui";

type Config = { enabled: boolean; dir: string; interval_hours: number; keep: number;
  last_run?: number; last_result?: string; last_path?: string };
type Restored = { restored: string[]; rejected: { id: string; error: string }[] };
const absolute = (path: string) => /^(?:[A-Za-z]:[\\/]|\\\\|\/)/.test(path.trim());
const positive = (value: string, max: number) => /^\d+$/.test(value) && +value > 0 && +value <= max;

export function Backups() {
  const config = signal<Config | null>(null);
  const mode = signal("定时备份");
  const dir = signal("");
  const hours = signal("");
  const keep = signal("");
  const enabled = signal(false);
  const path = signal("");
  const selected = signal<string[]>([]);
  const pass = signal("");
  const repeat = signal("");
  const vault = signal("");
  const confirm = signal(false);
  const result = signal("");
  const reset = () => { confirm.set(false); result.set(""); };
  const forget = () => { pass.set(""); repeat.set(""); vault.set(""); confirm.set(false); };
  const apply = (c: Config) => {
    config.set(c); dir.set(c.dir); keep.set(String(c.keep)); hours.set(String(c.interval_hours)); enabled.set(c.enabled);
  };
  void run(async () => apply(await localCall<Config>("backup_config_get")));
  const schedule = () => mode() === "定时备份";
  const exporting = () => mode() === "手动导出";
  const needsVault = () => workspace().hosts.some(h => !h.unlocked && selected().includes(h.id));
  const valid = () => {
    if (!config()) return false;
    if (schedule()) return (!enabled() || absolute(dir())) && positive(hours(), 8760) && positive(keep(), 1000);
    if (Array.from(pass()).length < 8 || (vault() && Array.from(vault()).length < 8)) return false;
    return exporting() ? selected().length > 0 && pass() === repeat() && absolute(dir()) && positive(keep(), 1000) &&
      (!needsVault() || !!vault()) : absolute(path());
  };
  const submit = () => {
    if (!valid()) return;
    if (!confirm()) { confirm.set(true); return; }
    void run(async () => {
      const credentials = { passphrase: pass(), vault_passphrase: vault() || undefined };
      forget();
      if (schedule()) {
        apply(await localCall<Config>("backup_config_set", { dir: dir().trim(), enabled: enabled(), interval_hours: +hours(), keep: +keep() }));
        result.set("定时备份设置已保存。");
      } else if (exporting()) {
        const response = await localCall<{ path: string; count: number }>("backup_export", {
          ...credentials, dir: dir().trim(), ids: selected(), keep: +keep(),
        });
        result.set("已加密导出 " + response.count + " 台主机。文件位于 " + response.path);
        selected.set([]);
      } else {
        const r = await localCall<Restored>("backup_restore", { ...credentials, path: path().trim() });
        result.set("已恢复 " + r.restored.length + " 台，跳过 " + r.rejected.length + " 台。" + r.rejected.map(h => h.id + " · " + h.error).join("，"));
        await refresh();
      }
    });
  };
  return <Panel title="加密备份与恢复">
    <View class="flex-row gap-2"><Each of={["定时备份", "手动导出", "从文件恢复"]}>{v =>
      <Action small label={v()} selected={mode() === v()} disabled={busy()} onPress={() => {
        mode.set(v()); forget(); reset(); selected.set([]); if (config()) apply(config()!);
      }} />}
    </Each></View>
    <If when={config()}>{cfg => <View class="gap-3">
      <If when={schedule()}>
        <Note text="由本机后台定时执行，需要近期解锁过保管口令。定时备份使用保管口令加密，只包含后台能够取到凭据的主机。" />
        <If when={workspace().hosts.some(h => !!h.ssh_key_id)}>
          <Note text="密钥库中的私钥需要手动备份。请先解锁关联主机，再到「手动导出」中勾选该主机。" />
        </If>
        <Action label={enabled() ? "定时备份已开启" : "定时备份已关闭"} selected={enabled()} onPress={() => { enabled.set(!enabled()); reset(); }} />
        <Field label="间隔小时数，1 到 8760" value={hours()} set={v => { hours.set(v); reset(); }} />
        <Note text={cfg().last_run ? "上次运行 " + new Date(cfg().last_run! * 1000).toLocaleString() + " · " + cfg().last_result : "尚未运行定时备份。"} />
        <If when={!!cfg().last_path}><Copy label="复制上次备份路径" value={cfg().last_path!} /></If>
      </If>
      <If when={schedule() || exporting()}>
        <Field label="备份目录绝对路径" value={dir()} set={v => { dir.set(v); reset(); }} max={4096} />
        <Field label="保留份数，1 到 1000" value={keep()} set={v => { keep.set(v); reset(); }} />
        <Note warning text="建议使用独立目录。写入后会清理该目录中超过保留份数的旧备份。" />
      </If>
      <If when={exporting()}>
        <Title text="选择要导出的主机和凭据" />
        <Each of={workspace().hosts} key={h => h.id}>{h => <Action small label={h().name + (h().unlocked ? "" : h().protected ? " · 需要保管口令" : " · 请先解锁")}
          selected={selected().includes(h().id)} disabled={!h().unlocked && !h().protected} onPress={() => {
            const id = h().id;
            selected.set(selected().includes(id) ? selected().filter(i => i !== id) : [...selected(), id]); reset();
          }} />}</Each>
      </If>
      <If when={!schedule() && !exporting()}>
        <Field label="备份文件绝对路径" value={path()} set={v => { path.set(v); reset(); }} max={4096} />
        <Note warning text="将导入文件中的主机和凭据，跳过冲突项。留空保管口令时，恢复的凭据只在当前后台运行期间可用。" />
      </If>
      <If when={!schedule()}>
        <Field secret label="备份口令，至少 8 个字符" value={pass()} set={v => { pass.set(v); reset(); }} />
        <If when={exporting()}><Field secret label="再次输入备份口令" value={repeat()} set={v => { repeat.set(v); reset(); }} /></If>
        <If when={!exporting() || needsVault()}><Field secret label={exporting() ? "解锁所选凭据的保管口令" : "重新保护凭据的保管口令，可选"} value={vault()} set={v => { vault.set(v); reset(); }} /></If>
      </If>
      <If when={!!result()}><View selectable><Note text={result()} /></View></If>
      <Action accent label={(confirm() ? "确认" : "") + (schedule() ? "保存设置" : exporting() ? "加密导出" : "恢复主机")} disabled={busy() || !valid()} onPress={submit} />
    </View>}</If>
  </Panel>;
}
