import { Buffer } from "buffer";
import { Picker, Text, View, signal } from "nsh";
import { call } from "./client";
import { LoginFields, loginFields } from "./login";
import { FormatButtons } from "./host-exchange";
import { encodeHosts, fileFormat, profile, type HostFormat } from "./host-formats";
import { hostReady, hostTarget, sessionLabel, type HostSummary } from "./model";
import { busy, dismiss, hostSessions, identity, initialTarget, modal, openHost, openTerminal, panelHost, peer, pendingChallenge, refresh, run, selectSession, showPanel, workspace } from "./session-state";
import { Action, Copy, Field, Icon, Note, Panel, Title } from "./ui";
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

async function saveProfile(submit: () => Promise<HostSummary>, connect: boolean) {
  let saved: HostSummary | undefined;
  const done = await run(async () => {
    saved = await submit();
    dismiss();
    await refresh(true);
  });
  if (done && saved && connect) openHost(saved, true);
}

export function Connect() {
  const adding = modal() === "add-host";
  const host = modal() === "unlock" ? currentHost() : undefined;
  if (modal() === "unlock" && !host) {
    return <Panel title="连接主机"><Note warning text="主机资料已变更，请重新选择主机。" /></Panel>;
  }
  const targetHint = host ?? initialTarget();
  const address = signal(targetHint?.host ?? "");
  const port = signal(String(targetHint?.port ?? 22));
  const username = signal(targetHint?.username ?? "");
  const name = signal(host?.name ?? "");
  const tags = signal("");
  const group = signal("");
  const route = signal([...(host?.jump ?? [])].reverse());
  const fp = signal(host?.fingerprint ?? "");
  const knownFps = signal<string[]>([]);
  const verified = signal(!!host?.fingerprint);
  const login = loginFields(host);
  const stored = !!host?.keychain || !!host?.protected;
  const connect = signal(!adding);
  const ephemeral = signal(modal() === "retry-quick");
  const validTarget = () => !!address().trim() && /^\d+$/.test(port()) && Number(port()) >= 1 && Number(port()) <= 65535;
  function target() {
    if (!validTarget()) throw new Error("请填写主机地址和有效端口。");
    return { host: address().trim(), port: Number(port()), jump: [...route()].reverse() };
  }
  const probe = () => run(async () => {
    const t = target();
    const result = await call<{ fingerprint: string }>("probe", t);
    if (!result.fingerprint) throw new Error("无法获取主机指纹。");
    fp.set(result.fingerprint);
    if (!peer() && identity()?.local && !identity()?.demo) {
      try {
        const known = await call<{ fingerprints: string[] }>("system_known_hosts", { host: t.host, port: t.port });
        knownFps.set(known.fingerprints ?? []);
      } catch { knownFps.set([]); }
    }
  });
  if (!adding && targetHint && !fp()) void probe();
  const canSave = () => (adding ? validTarget() : verified()) && !!username().trim() && !busy() &&
    (stored ? (!host?.protected || !!login.vault()) : login.ready(ephemeral()));
  const confirm = () => {
    if (!fp() || busy()) return;
    if (host?.unlocked && host.username) {
      return saveProfile(() => call<HostSummary>("edit_host", {
        host_id: host.id, fingerprint: fp(), probed_target: target(),
      }), true);
    }
    verified.set(true);
  };
  const save = () => {
    if (!canSave()) return;
    if (ephemeral()) {
      return run(async () => {
        const t = target();
        await openTerminal("quick_open", { host: t.host, port: t.port, username: username().trim(), fingerprint: fp(), auth: login.auth() });
      });
    }
    return saveProfile(() => {
      const record = host ? { host_id: host.id, probed_target: host.fingerprint ? undefined : target() } : {
        ...target(), name: name().trim() || address().trim(), tags: tags().trim(), group: group().trim() || null,
      };
      const credentials = stored ? { vault_passphrase: login.vault() || undefined } : login.fields();
      const bind = host && !stored && !host.ssh_key_id &&
        (!host.username || login.method() === "密钥库" || login.storage() !== "仅本次");
      const operation = !host ? "add_host" : bind ? "edit_host" : "unlock";
      return call<HostSummary>(operation, {
        ...record, username: username().trim(), fingerprint: adding ? undefined : fp(), ...credentials,
      });
    }, connect());
  };
  const title = () => {
    if (host) return (verified() ? "解锁 · " : "核对主机指纹 · ") + host.name;
    return adding ? "添加主机" : "新建 SSH 连接";
  };
  return <Panel title={title()} wide={adding}
    footer={adding ? <View class="flex-row items-center gap-2">
      <Action label="立即连接" selected={connect()} onPress={() => connect.set(!connect())} disabled={busy()} />
      <View class="flex-1"><Action label="保存主机" accent onPress={save} disabled={!canSave()} /></View>
    </View> : undefined}>
    <If when={!host}>
      <View class="flex-row gap-2">
        <View class="flex-1"><Field autoFocus value={address()} set={address.set} label="主机地址" readonly={!!fp() || busy()} max={253} /></View>
        <View class="w-24"><Field value={port()} set={port.set} label="端口" readonly={!!fp() || busy()} max={5} /></View>
      </View>
      <If when={!adding && !fp() && workspace().hosts.length > 0 && !ephemeral()}><Route value={route()} set={route.set} /></If>
    </If>
    <If when={!!host}><Note text={hostTarget(host!)} /></If>
    <If when={!adding && !fp()}>
      <Action accent label={busy() ? "正在读取指纹…" : "读取指纹"} onPress={probe} disabled={busy() || !validTarget()} />
    </If>
    <If when={!!fp()}>
      <If when={!verified()}><Note text="请通过可信渠道独立核对服务器指纹。" /></If>
      <View selectable><Text class="text-sm" style={{ color: theme().mint }}>{fp()}</Text></View>
      <If when={knownFps().includes(fp())}>
        <Note text="与本机 ~/.ssh/known_hosts 记录一致（只读比对）。" />
      </If>
      <If when={knownFps().length > 0 && !knownFps().includes(fp())}>
        <Note warning text="与本机 ~/.ssh/known_hosts 记录不一致，请谨慎核对！" />
      </If>
      <View class="flex-row gap-2"><Copy value={fp()} label="复制指纹" />
        <If when={!host}><Action label="更改地址" small disabled={busy()} onPress={() => { login.clear(); fp.set(""); knownFps.set([]); verified.set(false); }} /></If>
      </View>
      <If when={!verified()}><Action accent label="我已核对指纹" disabled={busy()} onPress={confirm} /></If>
    </If>
    <If when={adding || verified()}>
      <If when={!host}>
        <If when={!ephemeral()}>
          <Title text="常规信息" />
          <Field value={name()} set={name.set} label="显示名称" max={96} />
          <View class="flex-row gap-2">
            <View class="flex-1"><Field label="分组" value={group()} set={group.set} max={96} /></View>
            <View class="flex-1"><Field value={tags()} set={tags.set} label="标签，可用逗号分隔" max={500} /></View>
          </View>
        </If>
      </If>
      <If when={!host?.username}>
        <Title text="SSH 登录" />
        <Field value={username()} set={username.set} label="登录用户" max={128} />
      </If>
      <If when={!stored}><LoginFields login={login} temporary={ephemeral()} bound={host?.ssh_key_name} /></If>
      <If when={!!host?.protected}><Field secret value={login.vault()} set={login.vault.set} label="凭据保管口令" /></If>
      <If when={!!host?.keychain}><Note text="使用本机系统密钥库中的凭据解锁。" /></If>
      <If when={adding && workspace().hosts.length > 0}>
        <Title text="跳板主机" />
        <Route value={route()} set={route.set} />
      </If>
      <If when={ephemeral()}><Note text="临时连接只打开终端，主机资料和指纹仅用于本次登录。" /></If>
      <If when={!adding}>
        <View class="flex-row flex-wrap items-center justify-end gap-2">
          <If when={!host && !route().length}>
            <Action small label="临时连接（不保存）" selected={ephemeral()} disabled={busy()}
              onPress={() => { ephemeral.set(!ephemeral()); if (ephemeral()) connect.set(true); }} />
          </If>
          <If when={!ephemeral()}>
            <Action label="立即连接" selected={connect()} disabled={busy()} onPress={() => connect.set(!connect())} />
          </If>
          <Action label={host ? "解锁" : ephemeral() ? "立即连接" : "保存主机"} accent onPress={save} disabled={!canSave()} />
        </View>
      </If>
    </If>
  </Panel>;
}

export function AuthPromptDialog() {
  const challenge = pendingChallenge();
  if (!challenge) return <></>;
  const answers = signal<string[]>(challenge.prompts.map(() => ""));
  const submit = () => run(async () => {
    await openTerminal("auth_respond", { challenge_id: challenge.challenge_id, responses: answers() });
  });
  return <Panel mode="modal" title={challenge.name || "交互身份验证"} close={() => { pendingChallenge.set(null); dismiss(); }}>
    <If when={!!challenge.instructions}><Note text={challenge.instructions} /></If>
    <Each of={challenge.prompts}>{(item, i) => <Field
      autoFocus={i() === 0}
      secret={!item().echo}
      label={item().prompt || "请输入验证码"}
      value={answers()[i()] ?? ""}
      set={val => {
        const next = [...answers()];
        next[i()] = val;
        answers.set(next);
      }}
    />}</Each>
    <View class="flex-row justify-end gap-2">
      <Action label="取消" disabled={busy()} onPress={() => { pendingChallenge.set(null); dismiss(); }} />
      <Action accent label="提交验证" disabled={busy()} onPress={submit} />
    </View>
  </Panel>;
}

export function ManageHost(p: { host: HostSummary }) {
  const host = p.host;
  const name = signal(host.name);
  const addr = signal(host.host ?? "");
  const port = signal(String(host.port ?? 22));
  const user = signal(host.username ?? "");
  const tags = signal(host.tags ?? "");
  const group = signal(host.group ?? "");
  const route = signal([...(host.jump ?? [])].reverse());
  const removing = signal(false);
  const replacing = signal(false);
  const login = loginFields();
  const credential = () => p.host.ssh_key_name ? "密钥库 · " + p.host.ssh_key_name :
    p.host.keychain ? "系统密钥库" : p.host.protected ? "凭据保管口令" : p.host.unlocked ? "仅本次" : "连接时提供凭据";
  const changed = () => replacing() || name().trim() !== host.name || addr().trim() !== (host.host ?? "") ||
    port() !== String(host.port ?? 22) || user().trim() !== (host.username ?? "") ||
    tags().trim() !== (host.tags ?? "") || group().trim() !== (host.group ?? "") ||
    JSON.stringify([...route()].reverse()) !== JSON.stringify(host.jump ?? []);
  const ready = () => !busy() && !!name().trim() && !!addr().trim() && !!user().trim() &&
    (!replacing() || login.ready());
  const change = (op: string) => run(async () => {
    await call(op, { host_id: host.id });
    dismiss();
    await refresh();
  });
  const save = (connect: boolean) => {
    if (!changed()) {
      if (connect) openHost(p.host, true);
      return;
    }
    return saveProfile(() => {
      if (!/^\d+$/.test(port()) || Number(port()) < 1 || Number(port()) > 65535) throw new Error("请填写有效端口。");
      return call<HostSummary>("edit_host", {
        host_id: host.id, name: name().trim(), host: addr().trim(), port: Number(port()),
        username: user().trim(), tags: tags().trim(), group: group().trim() || null, jump: [...route()].reverse(),
        ...(replacing() ? { ...login.fields(), clear_saved_credential: true } : {}),
      });
    }, connect);
  };
  const surface = () => ({ backgroundColor: theme().bgSurface, borderColor: theme().borderSubtle });
  return <Panel title="主机详情" wide footer={<View class="flex-row gap-2">
    <Action label="保存修改" disabled={!ready() || !changed()} onPress={() => save(false)} />
    <View class="flex-1">
      <Action id="host-connect" accent icon="terminal" label={changed() ? "保存并连接" : "连接"}
        disabled={!ready()} onPress={() => save(true)} />
    </View>
  </View>}>
    <View class="gap-2.5 rounded-[10px] border p-3.5" style={surface()}>
      <View class="flex-row items-end gap-2">
        <View class="h-9 w-9 shrink-0 items-center justify-center rounded-[8px]" style={{ backgroundColor: theme().hostTiles[1] }}>
          <Icon name="host" size={19} color="#FFFFFF" />
        </View>
        <View class="min-w-0 flex-1"><Field label="主机地址" value={addr()} set={addr.set} max={253} /></View>
        <View class="w-[74px]"><Field label="端口" value={port()} set={port.set} max={5} /></View>
      </View>
      <If when={!!host.fingerprint}>
        <View selectable><Text class="text-xs" style={{ color: theme().textSecondary }}>{host.fingerprint}</Text></View>
        <If when={addr().trim() !== host.host || Number(port()) !== host.port}>
          <Note warning text="新地址的服务器指纹必须与上方记录一致。" />
        </If>
      </If>
    </View>
    <View class="gap-2.5 rounded-[10px] border p-3.5" style={surface()}>
      <Title text="常规信息" />
      <Field label="显示名称" value={name()} set={name.set} max={96} />
      <Field label="分组" value={group()} set={group.set} max={96} />
      <Field label="标签，可用逗号分隔" value={tags()} set={tags.set} max={500} />
    </View>
    <View class="gap-2.5 rounded-[10px] border p-3.5" style={surface()}>
      <Title text="SSH 登录" />
      <Field label="登录用户" value={user()} set={user.set} max={128} />
      <If when={!p.host.fingerprint}><Note text="首次连接时核对主机指纹。" /></If>
      <View class="flex-row items-center gap-2">
        <View class="min-w-0 flex-1"><Note text={credential()} /></View>
        <Action small icon="key" label={replacing() ? "保留原凭据" : "更换凭据"} disabled={busy()}
          onPress={() => { login.clear(); replacing.set(!replacing()); }} />
      </View>
      <If when={replacing()}>
        <LoginFields login={login} />
        <If when={!!host.keychain || !!host.protected || !!host.ssh_key_id}>
          <Note warning text="保存后，新凭据会替换这台主机原来的登录凭据。" />
        </If>
      </If>
      <If when={p.host.unlocked && !replacing()}>
        <Action small quiet label="锁定凭据" disabled={busy() || changed()} onPress={() => change("lock")} />
      </If>
    </View>
    <If when={workspace().hosts.length > 1 || route().length > 0}>
      <View class="gap-2.5 rounded-[10px] border p-3.5" style={surface()}>
        <Title text="跳板主机" />
        <Route id={host.id} value={route()} set={route.set} />
      </View>
    </If>
    <View class="flex-row flex-wrap gap-2">
      <If when={hostReady(p.host)}><Action small label="文件" onPress={() => showPanel("files", host.id)} /></If>
      <Action small label="记忆" onPress={() => showPanel("memory", host.id)} />
      <If when={hostReady(p.host)}><Action small label="资源" onPress={() => showPanel("resources", host.id)} /></If>
      <Action small label="端口转发" onPress={() => showPanel("tunnels", host.id)} />
      <Action small label="到期提醒" onPress={() => showPanel("reminders", host.id)} />
    </View>
    <If when={removing()}><Note warning text="将移除此主机、已存凭据和关联资料。密钥库里的密钥可继续用于其他主机。" /></If>
    <Action danger label={removing() ? "确认移除主机" : "移除主机"} disabled={busy()}
      onPress={() => removing() ? void change("forget_host") : removing.set(true)} />
  </Panel>;
}

type Entry = { hostname: string; port: number; user: string; label: string; exists: boolean; identity_files?: string[]; proxy_jump?: string; has_proxy_command?: boolean; known_fingerprints?: string[] };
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
  const scanSystem = () => run(async () => {
    const r = await call<{ entries: { alias: string; hostname: string; port: number; user: string; identity_files: string[]; proxy_jump?: string; has_proxy_command: boolean; known_fingerprints: string[] }[] }>("system_ssh_scan");
    const existing = new Set(workspace().hosts.map(h => `${h.username ?? ""}@${h.host ?? ""}:${h.port ?? 22}`));
    const list: Entry[] = r.entries.map(e => ({
      hostname: e.hostname,
      port: e.port,
      user: e.user,
      label: e.alias,
      exists: existing.has(`${e.user}@${e.hostname}:${e.port}`),
      identity_files: e.identity_files,
      proxy_jump: e.proxy_jump,
      has_proxy_command: e.has_proxy_command,
      known_fingerprints: e.known_fingerprints,
    }));
    preview(list);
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
          <If when={source() === "openssh" && !peer() && identity()?.local}>
            <Action quiet label="一键读取本机 ~/.ssh/config" disabled={busy()} onPress={scanSystem} />
          </If>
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
      <Each of={entries()}>{h => <View class="gap-1">
        <Action small label={h().label + " (" + (h().user ? h().user + "@" : "") + h().hostname + ":" + h().port + ")" + (h().exists ? "  已存在" : "")}
          disabled={h().exists || busy()} selected={selected().includes(h())} onPress={() => selected.set(selected().includes(h()) ? selected().filter(x => x !== h()) : [...selected(), h()])} />
        <If when={!!h().proxy_jump || !!h().has_proxy_command || (h().known_fingerprints?.length ?? 0) > 0}>
          <Note warning={!!h().has_proxy_command} text={[
            h().known_fingerprints?.length ? "已匹配 known_hosts" : "",
            h().proxy_jump ? "跳板: " + h().proxy_jump : "",
            h().has_proxy_command ? "含 ProxyCommand（已忽略不执行）" : "",
          ].filter(Boolean).join(" · ")} />
        </If>
      </View>}</Each>
      <If when={selected().length > 1000}><Note warning text="每次最多导入 1000 台主机，请分批选择。" /></If>
      <Action label="修改资料" disabled={busy()} onPress={() => entries.set(null)} />
      <Action accent label={"导入选中主机 · " + selected().length} disabled={busy() || !selected().length || selected().length > 1000} onPress={() => void run(async () => {
        await call("import_commit", { entries: selected().map(({ hostname, port, user, label }) => ({ hostname, port, user, label })) });
        dismiss(); await refresh();
      })} />
    </If>
  </Panel>;
}
