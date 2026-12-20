import { Text, View, computed, signal } from "nsh";
import { localCall, peerRpc, type Transport } from "./client";
import { busy, refresh, run, switchDevice, workspace } from "./session-state";
import { Action, Copy, Field, Note, Panel, Title } from "./ui";
import { theme } from "./theme";

type Invite = { workspace: string; sync: string; rpc: string; device: string; device_key: string; proof: string };
type Receipt = { host_id: string; version: number; credential: boolean; sealed?: boolean };
type Info = { initialized: boolean; paired: boolean; invite?: Invite; host_id?: string; credential?: boolean;
  exclusive?: "local" | "peer"; exclusive_pending?: boolean; sync_addr?: string; rpc_addr?: string; peer_device?: string; last_sync?: { ok: true; data: Receipt } | { ok: false; code: string } };
const idPattern = /^[a-zA-Z0-9_.-]{1,96}$/;
export function parseInvitation(value: string) {
  try {
    const parsed = JSON.parse(value);
    const { workspace, sync, rpc, device, device_key, proof, host_id } = parsed.invite ?? parsed;
    if (typeof workspace !== "string" || !idPattern.test(workspace) || typeof device !== "string" || !/^[a-f0-9]{64}$/.test(device)) return;
    if (![sync, rpc, device_key, proof].every(v => typeof v === "string" && !!v && v.length <= 5500) || sync === rpc) return;
    const host = parsed.host_id ?? host_id;
    if (host != null && (typeof host !== "string" || !idPattern.test(host))) return;
    return { invite: { workspace, sync, rpc, device, device_key, proof } as Invite, host: host as string | undefined };
  } catch { return; }
}

export function Pairing() {
  const info = signal<Info | undefined>(undefined);
  const remote = signal("");
  const room = signal("");
  const host = signal("");
  const share = signal(false);
  const verified = signal(false);
  const revoke = signal(false);
  const tab = signal("接收资料");
  const bind = signal("127.0.0.1:0");
  const addr = signal("");
  const relay = signal(false);
  const route = signal("");
  const ticket = signal("");
  const token = signal("");
  const seal = signal(false);
  const vault = signal("");
  const holding = signal(false);
  const version = signal("1");
  const receipt = signal<Receipt | null>(null);
  const other = computed(() => parseInvitation(remote()));
  const local = computed(() => JSON.stringify({ invite: info()?.invite, host_id: host() || undefined }));
  const target = () => host().trim() || other()?.host || "";
  const load = async () => {
    const next = await localCall<Info>("peer_info");
    info.set(next);
    if (next.paired && next.last_sync) await refresh();
  };
  void run(load);
  const initialize = () => run(async () => {
    const workspace = other()?.invite.workspace ?? (room().trim() || "nyoru-" + crypto.randomUUID());
    info.set(await localCall<Info>("peer_init", { workspace }));
  });
  function clearConsent() { verified.set(false); share.set(false); }
  const pair = () => run(async () => {
    const parsed = other();
    if (!verified() || !parsed || !target() || (parsed.host && parsed.host !== target()) || parsed.invite.workspace !== info()?.invite?.workspace) {
      throw new Error("请核对工作区、设备和主机 ID。");
    }
    info.set(await localCall<Info>("peer_pair", { invite: parsed.invite, host_id: target(), credential: share() }));
    remote.set(""); clearConsent();
  });
  const isListen = () => ["接收资料", "开放终端"].includes(tab());
  const transport = (): Transport => {
    if (!addr().trim()) throw new Error("请填写连接地址与端口。");
    if (!relay()) return { addr: addr().trim() };
    if (!ticket().trim() || !route().trim()) throw new Error("请填写中继路由和票据。");
    return { relay_addr: addr().trim(), relay_route: route().trim(), relay_token: ticket().trim() };
  };
  const apply = () => run(async () => {
    if (tab() === "严格独占") {
      if (!holding()) { holding.set(true); return; }
      holding.set(false);
      await localCall("peer_exclusive", { ...transport(), host_id: info()!.host_id });
      ticket.set(""); await load(); return;
    }
    if (tab() === "连接终端") { await switchDevice(peerRpc(transport()), info()?.peer_device); return; }
    if (isListen()) {
      const rpc = tab() === "开放终端";
      if (rpc && !token().trim()) throw new Error("需要绑定此设备上签发的 Agent 令牌。");
      await localCall("peer_listen", { kind: rpc ? "rpc" : "sync", ...(relay() ? transport() : { bind: bind().trim() }),
        agent_token: rpc ? token().trim() : undefined });
      token.set(""); ticket.set(""); await load();
    } else {
      if (!Number.isSafeInteger(Number(version())) || Number(version()) < 1) throw new Error("请填写正整数版本号。");
      const credential = !!info()!.credential && share();
      const vault_passphrase = credential && seal() ? vault() : undefined;
      if (credential && seal() && Array.from(vault()).length < 8) throw new Error("密封需要至少 8 个字符的保管口令。");
      const destination = transport();
      vault.set(""); seal.set(false); share.set(false);
      const result = await localCall<Receipt>("peer_send", { ...destination, host_id: info()!.host_id,
        credential, vault_passphrase, version: Number(version()) });
      receipt.set(result); share.set(false); ticket.set(""); version.set(String(result.version + 1));
    }
  });
  return <Panel title="设备配对" wide>
    <If when={info() && !info()?.paired}>
      <Note text="两端各生成一份邀请，通过可信渠道互换并核对设备 ID。接收方可以先粘贴对方邀请，再生成本机邀请。" />
      <Field id="invitation" label="对端邀请 JSON" value={remote()} set={v => { remote.set(v); clearConsent(); }} multiline />
      <If when={remote().trim() && !other()}><Note warning text="邀请不完整，请复制包含设备身份的完整邀请。" /></If>
      <If when={!info()?.initialized}>
        <Field label="工作区 ID，留空自动创建" value={other()?.invite.workspace ?? room()} set={room.set} readonly={!!other()} />
        <Action label="生成本机邀请" accent onPress={initialize} disabled={busy() || (!!remote().trim() && !other())} />
      </If>
      <If when={!!info()?.invite}>
        <View selectable><Title text={"本机设备  " + info()!.invite!.device} /></View>
        <Note text={"工作区  " + info()?.invite?.workspace} />
        <Each of={workspace().hosts} key={h => h.id}>{h => <Action small label={h().name + " · " + h().id} selected={host() === h().id}
          onPress={() => { host.set(h().id); clearConsent(); }} />}</Each>
        <Field label="配对主机 ID" value={target()} set={v => { host.set(v); clearConsent(); }} />
        <Copy label="复制本机邀请" value={local()} />
        <If when={other()}>{peer => <View class="gap-2">
          <View selectable><Title text={"对端设备  " + peer().invite.device} /></View>
          <Note text={"对端工作区  " + peer().invite.workspace} />
          <Action label={verified() ? "已核对双方设备 ID" : "我已核对双方设备 ID"} selected={verified()} onPress={() => verified.set(!verified())} />
          <Action label={share() ? "允许同步指定凭据" : "仅同步资料，不含凭据"} selected={share()} onPress={() => share.set(!share())} />
          <Action label="确认配对" accent onPress={pair} disabled={busy() || !verified() || !idPattern.test(target())} />
        </View>}</If>
      </If>
    </If>
    <If when={!!info()?.paired}>
      <View selectable><Note text={"对端设备  " + info()?.peer_device} /><Note text={"主机  " + info()?.host_id} /></View>
      <View class="flex-row flex-wrap gap-2"><Each of={["接收资料", "发送资料", "开放终端", "连接终端", "严格独占"]}>{t =>
        <Action small label={t()} selected={tab() === t()} disabled={busy()} onPress={() => {
          tab.set(t()); vault.set(""); holding.set(false); seal.set(false); token.set(""); ticket.set(""); share.set(false); receipt.set(null); addr.set(""); revoke.set(false);
        }} />}
      </Each></View>
      <View class="flex-row gap-2">
        <Action small label="直连" selected={!relay()} onPress={() => { relay.set(false); addr.set(""); ticket.set(""); }} />
        <Action small label="中继" selected={relay()} onPress={() => { relay.set(true); addr.set(""); }} />
      </View>
      <If when={!relay() && isListen()}><Field label="本机监听地址和端口" value={bind()} set={bind.set} /></If>
      <If when={relay() || !isListen()}><Field label={relay() ? "中继地址和端口" : "对端地址和端口"} value={addr()} set={addr.set} /></If>
      <If when={relay()}>
        <Field label="中继路由" value={route()} set={route.set} />
        <Field secret label="中继票据" value={ticket()} set={ticket.set} />
      </If>
      <If when={tab() === "开放终端"}>
        <Note text="请在授权中签发仅可访问这台主机的 Agent 令牌。对端将使用该身份，撤销令牌后权限失效。" />
        <Field label="已授权的 Agent 令牌" secret value={token()} set={token.set} />
      </If>
      <If when={tab() === "发送资料"}>
        <Field label="递增版本号" value={version()} set={version.set} />
        <If when={info()?.credential}><Action selected={share()} label={share() ? "此次包含凭据" : "此次仅发送资料"} onPress={() => { share.set(!share()); seal.set(share()); vault.set(""); }} /></If>
        <If when={info()?.credential && share()}>
          <Action label={seal() ? "密封后发送" : "允许对端直接使用凭据"} selected={seal()} onPress={() => { seal.set(!seal()); vault.set(""); }} />
          <If when={seal()}><Field secret label="接收方解锁用保管口令" value={vault()} set={vault.set} /></If>
          <If when={!seal()}><Note warning text="对端收到后可以直接发起 SSH 连接。" /></If>
        </If>
      </If>
      <If when={tab() === "严格独占"}>
        <Note warning text="需对端在线确认。一旦取得独占，另一端在当前配对有效期间不能同时取得。请填写对端终端监听地址。" />
        <Title text={info()?.exclusive === "local" ? "本机持有" : info()?.exclusive === "peer" ? "对端持有" : info()?.exclusive_pending ? "确认中" : "当前未持有"} />
      </If>
      <Action label={tab() === "严格独占" ? (holding() ? "确认请求独占" : "请求独占") : "开始" + tab()} accent
        disabled={busy() || (tab() === "严格独占" && (!!info()?.exclusive || !!info()?.exclusive_pending))} onPress={apply} />
      <If when={!!info()?.sync_addr}><Title text={"资料接收  " + info()?.sync_addr} /><Copy value={info()!.sync_addr!} /></If>
      <If when={!!info()?.rpc_addr}><Title text={"终端监听  " + info()?.rpc_addr} /><Copy value={info()!.rpc_addr!} /></If>
      <If when={receipt()}>{r => <Note text={"对端已确认版本 " + r().version + (r().sealed ? "，含密封凭据" : r().credential ? "，含凭据" : "，仅资料")} />}</If>
      <If when={info()?.last_sync}>{r => <Text class="text-sm" style={{ color: theme().mint }}>{r().ok ? "已收到主机资料" : "接收失败，请检查两端授权和版本"}</Text>}</If>
    </If>
    <View class="flex-row justify-end gap-2">
      <Action label="刷新状态" small disabled={busy()} onPress={() => void run(load)} />
      <If when={info()?.initialized}><Action danger small disabled={busy()} label={revoke() ? "确认撤销配对并停止监听" : "撤销配对"} onPress={() => {
        if (!revoke()) { revoke.set(true); return; }
        void run(async () => { await localCall("peer_revoke"); revoke.set(false); remote.set(""); host.set(""); clearConsent(); await load(); await refresh(); });
      }} /></If>
    </View>
  </Panel>;
}
