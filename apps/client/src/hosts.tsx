import { Buffer } from "buffer";
import { Picker, Text, View, signal } from "nsh";
import { call } from "./client";
import { FormatButtons } from "./host-exchange";
import { encodeHosts, fileFormat, profile, type HostFormat } from "./host-formats";
import { hostTarget, sessionLabel, type HostSummary } from "./model";
import { busy, dismiss, hostSessions, identity, initialTarget, modal, openHost, openTerminal, panelHost, peer, refresh, run, selectSession, showPanel, workspace } from "./session-state";
import { Action, Copy, Field, Note, Panel, Title } from "./ui";
import { theme } from "./theme";

export function currentHost() { return workspace().hosts.find(h => h.id === panelHost()); }

export function HostSessions() {
  const sessions = () => hostSessions(panelHost());
  const choose = (id: string) => {
    if (busy() || !sessions().some(s => s.session_id === id)) return;
    dismiss();
    selectSession(id);
  };
  return <Panel title="选择 SSH 会话">
    <Title text={currentHost()?.name ?? "主机资料已变更"} />
    <Note text={sessions().length ? "查看原会话不会抢走控制权，也不会重新登录。" : "此主机已没有运行中的会话。"} />
    <Each of={sessions()} key={s => s.session_id}>{s => <View class="flex-row items-center gap-3 rounded-[8px] border p-3" style={{ backgroundColor: theme().bgSurface, borderColor: theme().border }}>
      <View class="min-w-0 flex-1 gap-1">
        <Text class="text-sm font-semibold" style={{ color: theme().textPrimary, numberOfLines: 1 }}>{s().name}</Text>
        <Note text={sessionLabel(s(), identity() ?? undefined) + " · " + s().session_id.slice(-8)} />
        <If when={!!s().note}><Text class="text-xs" style={{ color: theme().amber, numberOfLines: 2 }}>{s().note}</Text></If>
      </View>
      <Action id={"view-" + s().session_id} label={s().can_write ? "继续" : "查看会话"} accent disabled={busy()} onPress={() => choose(s().session_id)} />
    </View>}</Each>
    <If when={!!currentHost() && (!peer() || (identity()?.role !== "observe" && !!currentHost()?.unlocked))}>
      <View class="flex-row justify-end"><Action id="separate-ssh" label="另开 SSH 连接" disabled={busy()} onPress={() => {
        const host = currentHost();
        if (host) openHost(host, true);
      }} /></View>
    </If>
  </Panel>;
}

function Route(p: { id?: string; value: string[]; set: (value: string[]) => void }) {
  const name = (id: string) => workspace().hosts.find(h => h.id === id)?.name ?? id;
  return <View class="gap-2">
    <Note text={p.value.length ? "经由 " + p.value.map(name).join(" → ") : "直接连接，可按顺序添加跳板"} />
    <View class="flex-row flex-wrap gap-1">
      <Each of={workspace().hosts.filter(h => h.id !== p.id)} key={h => h.id}>{h =>
        <Action small selected={p.value.includes(h().id)} label={h().name} disabled={busy()}
          onPress={() => p.set(p.value.includes(h().id) ? p.value.filter(id => id !== h().id) : [...p.value, h().id])} />}
      </Each>
    </View>
  </View>;
}

export function Connect() {
  const host = modal() === "unlock" ? currentHost() : undefined;
  const targetHint = host ?? initialTarget();
  const address = signal(targetHint?.host ?? "");
  const port = signal(String(targetHint?.port ?? 22));
  const username = signal(targetHint?.username ?? "");
  const name = signal(host?.name ?? "");
  const tags = signal("");
  const route = signal([...(host?.jump ?? [])].reverse());
  const fp = signal(host?.fingerprint ?? "");
  const verified = signal(!!host?.fingerprint);
  const method = signal("密码");
  const storage = signal(host?.keychain ? "系统密钥库" : host?.protected ? "保管口令" : "仅本次");
  const stored = !!host?.keychain || !!host?.protected;
  const secret = signal("");
  const key = signal("");
  const pass = signal("");
  const vault = signal("");
  const connect = signal(true);
  function clear() { secret.set(""); key.set(""); pass.set(""); vault.set(""); }
  function target() {
    if (!address().trim() || !/^\d+$/.test(port()) || Number(port()) < 1 || Number(port()) > 65535) throw new Error("请填写主机地址和有效端口。");
    return { host: address().trim(), port: Number(port()), jump: [...route()].reverse() };
  }
  const probe = () => run(async () => {
    const result = await call<{ fingerprint: string }>("probe", target());
    if (!result.fingerprint) throw new Error("无法获取主机指纹。");
    fp.set(result.fingerprint);
  });
  if (!host && initialTarget()) void probe();
  const save = () => run(async () => {
    if (!fp() || !verified()) throw new Error("请先核对主机指纹。");
    const record = host ? { host_id: host.id } : { ...target(), username: username().trim(), name: name().trim() || address().trim(), tags: tags().trim() };
    const auth = stored ? undefined : method() === "私钥" ? { kind: "key", pem: key(), passphrase: pass() || undefined } : { kind: "password", secret: secret() };
    const next = await call<HostSummary>(host ? "unlock" : "add_host", { ...record, fingerprint: fp(), auth,
      system_keychain: storage() === "系统密钥库", vault_passphrase: storage() === "保管口令" ? vault() : undefined });
    clear();
    dismiss();
    await refresh();
    if (connect()) await openTerminal("open", { host_id: next.id });
  });
  return <Panel title={host ? "解锁 · " + host.name : "新建 SSH 连接"} close={() => { clear(); dismiss(); }}>
    <If when={!host}>
      <View class="flex-row gap-2">
        <View class="flex-1"><Field autoFocus value={address()} set={address.set} label="主机地址" readonly={!!fp() || busy()} max={253} /></View>
        <View class="w-24"><Field value={port()} set={port.set} label="端口" readonly={!!fp() || busy()} max={5} /></View>
      </View>
      <If when={!fp() && workspace().hosts.length > 0}><Route value={route()} set={route.set} /></If>
    </If>
    <If when={!!host}><Note text={hostTarget(host!)} /></If>
    <If when={!fp()}>
      <Note text="先获取主机公钥，请通过可信渠道独立核对指纹。" />
      <Action accent label="读取指纹" onPress={probe} disabled={busy() || !address().trim()} />
    </If>
    <If when={!!fp()}>
      <View selectable><Text class="text-sm" style={{ color: theme().mint }}>{fp()}</Text></View>
      <View class="flex-row gap-2"><Copy value={fp()} label="复制指纹" />
        <If when={!host}><Action label="更改地址" small disabled={busy()} onPress={() => { clear(); fp.set(""); verified.set(false); }} /></If>
      </View>
      <If when={!verified()}><Action label="我已核对指纹" disabled={busy()} onPress={() => verified.set(true)} /></If>
    </If>
    <If when={verified()}>
      <If when={!host}>
        <View class="flex-row gap-2">
          <View class="flex-1"><Field value={username()} set={username.set} label="登录用户" /></View>
          <View class="flex-1"><Field value={name()} set={name.set} label="显示名称" /></View>
        </View>
        <Field value={tags()} set={tags.set} label="标签，可用逗号分隔" />
      </If>
      <If when={!stored}>
        <View class="flex-row gap-2"><Each of={["密码", "私钥"]}>{m =>
          <Action small label={m()} selected={method() === m()} onPress={() => { clear(); method.set(m()); }} />}
        </Each></View>
        <If when={method() === "密码"}><Field secret value={secret()} set={secret.set} label="登录密码" /></If>
        <If when={method() === "私钥"}>
          <Action label={key() ? "重新选择私钥文件" : "选择私钥文件"} onPress={() => void run(async () => {
            const [picked] = await Picker.pickFiles({ maxSize: 131072 });
            if (!picked) return;
            if (!picked.file) throw new Error("请选择 128 KiB 以内的私钥文件。");
            key.set(await picked.file.text());
          })} />
          <Field secret value={pass()} set={pass.set} label="私钥口令，可选" />
        </If>
        <If when={!host}><View class="flex-row gap-2"><Each of={["仅本次", "保管口令", "系统密钥库"]}>{m =>
          <Action small label={m()} selected={storage() === m()} onPress={() => { vault.set(""); storage.set(m()); }} />}
        </Each></View></If>
      </If>
      <If when={storage() === "保管口令"}><Field secret value={vault()} set={vault.set} label="凭据保管口令" /></If>
      <Note text={storage() === "系统密钥库" ? "系统密钥库允许后台重启后自动解锁。" : storage() === "保管口令" ? "凭据加密保存，重启后需要口令。" : "保留主机资料，凭据仅保留到手动锁定或后台退出。"} />
      <View class="flex-row items-center justify-end gap-2">
        <Action label="立即连接" selected={connect()} onPress={() => connect.set(!connect())} />
        <Action label={host ? "解锁" : "保存主机"} accent onPress={save} disabled={busy() || !username().trim() ||
          (!stored && !(method() === "密码" ? secret() : key())) || (storage() === "保管口令" && !vault())} />
      </View>
    </If>
  </Panel>;
}

export function ManageHost() {
  const host = currentHost()!;
  const group = signal(host.group ?? "");
  const route = signal([...(host.jump ?? [])].reverse());
  const removing = signal(false);
  const change = (op: string, args = {}) => run(async () => {
    await call(op, { host_id: host.id, ...args });
    dismiss();
    await refresh();
  });
  return <Panel title={host.name}>
    <Title text={hostTarget(host)} />
    <View selectable><Note text={host.fingerprint || "尚未绑定主机指纹"} /></View>
    <Note text={host.tags || "无标签"} />
    <View class="flex-row flex-wrap gap-2">
      <Action accent label={host.unlocked ? "新建终端" : "解锁凭据"} disabled={busy()} onPress={() => openHost(host, true)} />
      <If when={host.unlocked}><Action label="锁定凭据" disabled={busy()} onPress={() => void change("lock")} /></If>
      <If when={host.unlocked}><Action label="文件" onPress={() => showPanel("files", host.id)} /></If>
      <Action label="记忆" onPress={() => showPanel("memory", host.id)} />
      <If when={host.unlocked}><Action label="资源" onPress={() => showPanel("resources", host.id)} /></If>
      <Action label="端口转发" onPress={() => showPanel("tunnels", host.id)} />
      <Action label="到期提醒" onPress={() => showPanel("reminders", host.id)} />
    </View>
    <Field label="分组 ID，留空清除" value={group()} set={group.set} />
    <Action label="更新分组" disabled={busy() || group() === (host.group ?? "")} onPress={() => void change("set_host_group", { group: group().trim() || null })} />
    <If when={workspace().hosts.length > 1 || route().length > 0}>
      <Route id={host.id} value={route()} set={route.set} />
      <Action label="保存跳板链" disabled={busy()} onPress={() => void change("set_host_jump", { jump: [...route()].reverse() })} />
    </If>
    <If when={removing()}><Note warning text="将移除此主机、已存凭据和关联资料。请确认没有需要保留的内容。" /></If>
    <Action danger label={removing() ? "确认移除主机" : "移除主机"} disabled={busy()} onPress={() => removing() ? void change("forget_host") : removing.set(true)} />
  </Panel>;
}

type Entry = { hostname: string; port: number; user: string; label: string; exists: boolean };
export function ImportHosts() {
  const source = signal<HostFormat>("openssh");
  const content = signal("");
  const entries = signal<Entry[] | null>(null);
  const selected = signal<Entry[]>([]);
  const demo = !!identity()?.demo;
  const sample = { id: "example", name: "Sandbox", host: "sandbox.example.test", port: 2222, username: "demo" };
  const limit = 1_000_000;
  const available = () => entries()?.filter(h => !h.exists) ?? [];
  function preview(list: Entry[]) {
    const seen = new Set<string>();
    const unique = list.filter(h => {
      const key = JSON.stringify([h.hostname, h.port, h.user]);
      if (seen.has(key)) return false;
      seen.add(key);
      return true;
    });
    entries.set(unique);
    selected.set(available());
  }
  async function scan(text: string) {
    const data = text.replace(/^\uFEFF/, "");
    if (!data.trim()) throw new Error("请选择包含主机资料的文件。");
    if (Buffer.byteLength(data, "utf8") > limit) throw new Error("主机资料超过 1 MB，请分批导入。");
    const r = await call<{ entries: Entry[] }>("import_scan", { source: source(), content: data });
    preview(r.entries);
  }
  const chooseFile = () => run(async () => {
    const [item] = await Picker.pickFiles({ maxSize: limit });
    if (!item) return;
    if (!item.file) throw new Error("请选择 1 MB 以内的主机配置文件。");
    source.set(fileFormat(item.name, source()));
    await scan(await item.file.text());
  });
  return <Panel title="导入主机">
    <If when={!entries()}>
      <FormatButtons value={source()} set={source.set} />
      <If when={demo}>
        <Note text="演示使用虚构主机，导入结果仅在本次演示中有效。" />
        <Field readonly multiline label="示例配置" value={encodeHosts(source(), [sample])} set={() => {}} />
        <Action accent label="预览导入" onPress={() => preview([{ ...profile(sample), exists: workspace().hosts.some(h => h.host === sample.host) }])} />
      </If>
      <If when={!demo}>
        <Note text="从其他 SSH 客户端导出配置文件后，在此选择文件或粘贴内容。" />
        <View class="flex-row flex-wrap items-center gap-2">
          <Action icon="folder" label="选择文件" disabled={busy()} onPress={() => void chooseFile()} />
        </View>
        <Field label="粘贴主机资料" value={content()} set={content.set} multiline />
        <Note text={source() === "openssh" ? "只读解析 Host 配置，跳过命令和条件块。" :
          source() === "csv" ? "首行请包含表头，例如 host,port,user,label" : "使用主机数组，每项可包含 hostname、port、user 和 label。"} />
        <Action accent label="预览导入" disabled={busy() || !content().trim()} onPress={() => void run(() => scan(content()))} />
      </If>
    </If>
    <If when={!!entries()}>
      <If when={!entries()?.length}><Note text="未发现可导入的主机条目。" /></If>
      <If when={!!entries()?.length}>
        <View class="flex-row items-center justify-between">
          <Title text={"已选 " + selected().length + " / " + available().length + " 台新主机"} />
          <Action small quiet label={selected().length === available().length ? "取消全选" : "全选"} disabled={busy() || !available().length}
            onPress={() => selected.set(selected().length === available().length ? [] : available())} />
        </View>
        <If when={!demo}><Note text="仅导入连接资料。首次连接时请核对主机指纹并登录。" /></If>
      </If>
      <Each of={entries()}>{h => <Action small label={h().user + "@" + h().hostname + " · " + h().port + (h().exists ? "  已存在" : "")}
        disabled={h().exists || busy()} selected={selected().includes(h())} onPress={() => selected.set(selected().includes(h()) ? selected().filter(x => x !== h()) : [...selected(), h()])} />}</Each>
      <If when={selected().length > 1000}><Note warning text="每次最多导入 1000 台主机，请分批选择。" /></If>
      <Action label="修改资料" disabled={busy()} onPress={() => entries.set(null)} />
      <Action accent label={"导入选中主机 · " + selected().length} disabled={busy() || !selected().length || selected().length > 1000} onPress={() => void run(async () => {
        await call("import_commit", { entries: selected().map(({ hostname, port, user, label }) => ({ hostname, port, user, label })) });
        dismiss(); await refresh();
      })} />
    </If>
  </Panel>;
}
