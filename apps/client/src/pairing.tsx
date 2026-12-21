import { Nyoru } from "nyoru-native";
import { Canvas, Clipboard, Text, View, cleanup, computed, signal } from "nsh";
import { localCall, peerRpc } from "./client";
import { busy, incomingInvitation, panelHost, preferredExecutors, report, run, showPanel, switchDevice, useExecutor, workspace } from "./session-state";
import { Action, Copy, Field, Icon, Note, Panel, StatusDot, Title } from "./ui";
import { syncAppearance, syncLayout, syncOptions } from "./settings";
import { theme } from "./theme";

export type Device = {
  id: string; name: string; system: string; local: boolean; online: boolean; admin: boolean;
  relay: boolean; via?: string; addresses: string[];
  stats?: { last_seen: number; latency_ms: number; bytes: number; synced?: number; error?: string };
};
type Archived = { item: string; digest: string; name: string; reason: string; created: number; preview: string };
type Invitation = { device: Device; expires: number; link?: string };
type Pending = Invitation & { code: string; attempt: string; approving: boolean; first: boolean; confirmed: boolean };
export type Circle = {
  id: string; joined: boolean; admin: boolean; devices: Device[]; manual: string[];
  auto_unlock: boolean; automatic: boolean; mode: string; port: number; candidates: string[];
  invite?: Invitation; pending?: Pending; error?: string; removed: Record<string, string>;
  recovery: string[]; required: number; approvals: Record<string, string[]>;
};
const modes = [{ id: "online", label: "在线" }, { id: "paused", label: "暂停同步" }, { id: "offline", label: "离线" }];
const time = (value: number) => new Date(value * 1000).toLocaleString();
const addresses = (raw: string) => raw.split(/[\s,，]+/).filter(Boolean);
const toggle = (list: string[], item: string) => list.includes(item) ? list.filter(v => v !== item) : [...list, item];

function RouteLine(p: { online: boolean }) {
  return <Canvas style={{ width: 78, height: 14 }} draw={ctx => {
    ctx.fillStyle = p.online ? theme().mint : theme().textMuted;
    if (p.online) ctx.fillRect(4, 6, 70, 2);
    else for (let i = 4; i < 72; i += 8) ctx.fillRect(i, 6, 4, 2);
    for (const x of [4, 74]) {
      ctx.beginPath();
      ctx.arc(x, 7, 4, 0, Math.PI * 2);
      ctx.fill();
    }
  }} />;
}

export function Executor() {
  const host = workspace().hosts.find(h => h.id === panelHost());
  if (!host) return <Panel title="选择执行设备"><Note warning text="此主机已移除。" /></Panel>;
  const devices = signal<Device[]>([]);
  const choice = signal(preferredExecutors()[host.id] || "");
  const remember = signal(false);
  void localCall<Circle>("circle_info").then(v => devices.set(v.devices)).catch(report);
  return <Panel title={"连接到 " + host.name}>
    <Title text="选择执行设备" />
    <Each of={devices()} key={d => d.id}>{d =>
      <Action icon="monitor" label={d().name + (d().local ? "（本机）" : d().online ? "" : " · 离线")}
        selected={choice() === (d().local ? "" : d().id)} disabled={!d().local && !d().online}
        onPress={() => choice.set(d().local ? "" : d().id)} />}
    </Each>
    <Action small quiet label="记住此主机的选择" selected={remember()} onPress={() => remember.set(!remember())} />
    <Action accent label="连接" disabled={busy() || (!!choice() && !devices().some(d => d.id === choice() && d.online))}
      onPress={() => void run(() => useExecutor(host, choice(), remember()))} />
  </Panel>;
}

function DeviceName(p: { device: Device }) {
  return <View class="min-w-0 flex-1 flex-row items-center gap-3">
    <View class="h-10 w-10 items-center justify-center rounded-[8px]" style={{ backgroundColor: theme().accentSoft }}>
      <Icon name={p.device.system.includes("linux") ? "host" : "monitor"} size={22} color={theme().accentLabel} />
    </View>
    <View class="min-w-0 flex-1 gap-1">
      <Text class="text-sm font-semibold" style={{ numberOfLines: 1, color: theme().textPrimary }}>
        {p.device.name + (p.device.local ? "（本机）" : "")}
      </Text>
      <Text class="text-xs" style={{ color: theme().textMuted }}>{p.device.system + (p.device.admin ? " · 管理员" : "")}</Text>
    </View>
  </View>;
}

function Verify(p: { request: Pending; perform: (op: string, args?: Record<string, unknown>) => void }) {
  const admin = signal(false);
  const here = signal(true);
  return <View class="gap-4 rounded-[10px] border p-5" style={{ backgroundColor: theme().bgShell, borderColor: theme().accentBorder }}>
    <DeviceName device={p.request.device} />
    <View class="items-center gap-2 py-3">
      <Title text="请核对两台设备上的安全码" />
      <Text class="text-3xl font-semibold" style={{ color: theme().accentLabel }}>
        {p.request.code.slice(0, 3) + "   " + p.request.code.slice(3)}
      </Text>
    </View>
    <Note warning text="加入后，圈内设备会双向同步全部主机、密码和可迁移私钥。" />
    <If when={p.request.approving && !p.request.confirmed}>
      <View class="flex-row flex-wrap gap-2">
        <If when={p.request.first}>
          <Action small selected={here()} label="本机管理" onPress={() => here.set(true)} />
          <Action small selected={!here()} label="由对方管理" onPress={() => here.set(false)} />
        </If>
        <Action small selected={admin()} label={p.request.first ? "两台都可管理" : "授予管理权限"} onPress={() => admin.set(!admin())} />
      </View>
    </If>
    <View class="flex-row items-center justify-end gap-2">
      <Action quiet label="取消配对" onPress={() => p.perform("circle_cancel")} />
      <Action accent label={p.request.confirmed ? "等待对方确认" : "安全码一致，确认加入"} disabled={busy() || p.request.confirmed}
        onPress={() => p.perform("circle_confirm", { attempt: p.request.attempt, code: p.request.code, admin: admin(), manage_here: here() })} />
    </View>
  </View>;
}

function AddressPicker(p: {
  initial: Circle;
  invite: boolean;
  cancel: () => void;
  perform: (op: string, args: Record<string, unknown>) => void;
}) {
  const { candidates, manual, automatic, port, devices } = p.initial;
  const name = signal(devices.find(d => d.local)?.name ?? "");
  const selected = signal(candidates.filter(addr => automatic || manual.includes(addr)));
  const custom = signal(manual.filter(addr => !candidates.includes(addr)).join(", "));
  const expanded = signal(!!custom());
  const regions = [{ id: "domestic", label: "国内" }, { id: "overseas", label: "海外" }];
  const families = candidates.some(addr => addr.startsWith("[")) ? [false, true] : [false];
  const replies = signal<Record<string, string>>({});
  const pending = () => Object.keys(replies()).length < regions.length * families.length;
  const endpoints = computed(() => [...new Set(Object.values(replies()).filter(Boolean))]);
  const sources = (addr: string) => regions.filter(region =>
    families.some(ipv6 => replies()[region.id + ipv6] === addr)).map(region => region.label).join(" / ");
  const checked = (addr: string) => selected().includes(addr) || addresses(custom()).includes(addr);

  let disposed = false;
  cleanup(() => { disposed = true; });
  function probe() {
    replies.set({});
    for (const region of regions) {
      for (const ipv6 of families) {
        void Nyoru.stunIp(region.id, ipv6).catch(() => "").then(ip => {
          if (disposed) return;
          const addr = ip ? (ip.includes(":") ? "[" + ip + "]" : ip) + ":" + port : "";
          replies.set({ ...replies(), [region.id + ipv6]: addr });
        });
      }
    }
  }
  probe();

  function choose(addr: string) {
    const extra = addresses(custom());
    if (extra.includes(addr)) {
      custom.set(extra.filter(value => value !== addr).join(", "));
      selected.set(selected().filter(value => value !== addr));
    } else selected.set(toggle(selected(), addr));
  }
  function save() {
    const available = selected().filter(addr => candidates.includes(addr) || endpoints().includes(addr));
    const chosen = [...new Set([...available, ...addresses(custom())])];
    if (p.invite) return p.perform("circle_invite", { addresses: chosen });
    const all = candidates.length ? candidates.every(checked) : automatic;
    p.perform("circle_settings", {
      name: name(), automatic: all,
      addresses: all ? chosen.filter(addr => !candidates.includes(addr)) : chosen,
    });
  }

  return <View class="gap-3 rounded-[10px] border p-4" style={{ borderColor: theme().border, backgroundColor: theme().bgShell }}>
    <If when={!p.invite}><Field label="设备名称" value={name()} set={name.set} max={32} /></If>
    <View class="flex-row items-center gap-2">
      <Title text={p.invite ? "选择邀请中包含的地址" : "连接地址"} />
      <View class="flex-1" />
      <Note text={"TCP 端口 " + port} />
    </View>
    <Note text="网卡 IP" />
    <View class="flex-row flex-wrap gap-2">
      <Each of={candidates}>{addr => <Action small label={addr()} selected={checked(addr())}
        icon={checked(addr()) ? "check" : undefined} onPress={() => choose(addr())} />}</Each>
      <If when={!candidates.length}><Note text="未发现可用网卡地址" /></If>
    </View>
    <View class="flex-row items-center gap-2">
      <Note text="STUN IP" />
      <View class="flex-1" />
      <If when={pending()}><Note text="正在探测国内和海外节点…" /></If>
      <If when={!pending()}>
        <Action small quiet icon="refresh" label="重新探测" onPress={probe} />
      </If>
    </View>
    <View class="flex-row flex-wrap items-center gap-3">
      <Each of={endpoints()} key={addr => addr}>{addr =>
        <View class="flex-row items-center gap-2">
          <If when={!candidates.includes(addr())}>
            <Action small label={addr()} selected={checked(addr())} icon={checked(addr()) ? "check" : undefined}
              onPress={() => choose(addr())} />
          </If>
          <Note text={sources(addr()) + (candidates.includes(addr()) ? " · 与网卡 IP 相同" : "")} />
        </View>}
      </Each>
      <If when={!pending() && !endpoints().length}><Note text="国内和海外节点均未响应，可使用网卡或自定义地址。" /></If>
    </View>
    <If when={endpoints().some(addr => !candidates.includes(addr))}>
      <Note text="STUN 显示出口 IP。若外部 TCP 端口不同，请填写自定义地址。" />
    </If>
    <If when={expanded()}>
      <Field label="自定义地址和端口，多个用逗号分隔" id="circle-custom" value={custom()} set={custom.set} />
    </If>
    <View class="flex-row flex-wrap items-center gap-2">
      <If when={!expanded()}><Action small quiet icon="plus" label="自定义地址" onPress={() => expanded.set(true)} /></If>
      <View class="flex-1" />
      <Action quiet label="取消" onPress={p.cancel} />
      <Action accent label={p.invite ? "创建一次性邀请" : "保存设置"} disabled={busy()} onPress={save} />
    </View>
  </View>;
}

export function Pairing() {
  const info = signal<Circle | null>(null);
  const mode = signal("list");
  const archived = signal<Archived[]>([]);
  const rates = signal<Record<string, number>>({});
  let sample = Date.now();
  const link = signal("");
  const preview = signal<Invitation | null>(null);
  const expanded = signal("");
  const confirm = signal("");
  const now = signal(Math.floor(Date.now() / 1000));
  const local = computed(() => info()?.devices.find(d => d.local));
  const findName = (id: string) => info()?.devices.find(d => d.id === id)?.name || id.slice(0, 8);
  const permitted = () => (!info()?.joined || info()?.admin) && info()?.mode !== "offline";
  const updateLink = (value: string) => { link.set(value.trim()); preview.set(null); };
  let revision = 0;
  let disposed = false;
  let polling = false;
  async function reload() {
    const ticket = ++revision;
    const fresh = await localCall<Circle>("circle_info");
    if (ticket !== revision || disposed) return;
    if (info()?.pending && !fresh.pending) { mode.set("list"); updateLink(""); }
    const elapsed = Date.now() - sample;
    if (elapsed > 500) {
      const next: Record<string, number> = {};
      for (const device of fresh.devices) {
        const old = info()?.devices.find(d => d.id === device.id)?.stats;
        if (old && device.stats) next[device.id] = Math.max(0, (device.stats.bytes - old.bytes) * 1000 / elapsed / 1024);
      }
      rates.set(next);
      sample = Date.now();
    }
    info.set(fresh);
  }
  const incoming = incomingInvitation();
  incomingInvitation.set("");
  if (incoming) {
    mode.set("join");
    updateLink(incoming);
    void reload().then(async () => {
      const card = await localCall<Invitation>("circle_prepare", { link: incoming });
      if (!disposed && link() === incoming) preview.set(card);
    }).catch(report);
  } else void run(reload);
  const timer = setInterval(async () => {
    now.set(Math.floor(Date.now() / 1000));
    if (busy() || polling) return;
    polling = true;
    try { await reload(); } catch (e) { if (!disposed) report(e); }
    finally { polling = false; }
  }, 1200);
  cleanup(() => { disposed = true; clearInterval(timer); });

  const perform = (op: string, args: Record<string, unknown> = {}) => void run(async () => {
    revision++;
    await localCall(op, args);
    confirm.set("");
    mode.set("list");
    updateLink("");
    await reload();
  });
  function approve(label: string, op: string, args: Record<string, unknown>) {
    if (confirm() !== label) { confirm.set(label); return; }
    perform(op, args);
  }
  function configure(next: string) {
    void run(async () => {
      const fresh = await localCall<Circle>("circle_addresses");
      info.set(fresh);
      mode.set(next);
    });
  }
  const readInvite = (clipboard: boolean) => void run(async () => {
    if (clipboard) updateLink(await Clipboard.readText());
    if (!link().startsWith("nyoru://pair/")) throw new Error("请粘贴由 Nyoru 生成的邀请链接。");
    const value = link();
    const result = await localCall<Invitation>("circle_prepare", { link: value });
    if (link() === value) preview.set(result);
  });
  const details = (d: Device) => d.online ? d.via ? "经 " + findName(d.via) + " 中转" : "直连"
    : d.stats?.last_seen ? "上次在线 " + time(d.stats.last_seen) : "离线";

  return <Panel title="设备" wide>
    <If when={info()}>{s => <View class="gap-4">
      <View class="flex-row flex-wrap items-center gap-2">
        <Each of={modes}>{item =>
          <Action small quiet label={item().label} selected={s().mode === item().id} disabled={busy()}
            onPress={() => perform("circle_settings", { mode: item().id })} />}
        </Each>
        <View class="flex-1" />
        <If when={permitted() && !s().pending && !s().invite && ["list", "graph"].includes(mode())}>
          <Action label="生成邀请" icon="upload" onPress={() => configure("invite")} />
          <Action accent label="添加设备" icon="plus" onPress={() => { updateLink(""); mode.set("join"); }} />
        </If>
      </View>
      <If when={!!s().error && !s().pending}>
        <Note warning text={s().error === "KEYCHAIN_UNAVAILABLE" ? "系统密钥库暂时不可用，请检查自动解锁设置。" : s().error === "CIRCLE_CONFLICT" ? "成员变更冲突，已暂停交换数据。" : "上次连接未完成，请检查地址和对方的联网状态。"} />
      </If>
      <If when={s().pending}>{p => <Verify request={p()} perform={perform} />}</If>
      <If when={s().invite && !s().pending ? s().invite : null}>{inv =>
        <View class="gap-3 rounded-[10px] border p-4" style={{ borderColor: theme().accentBorder, backgroundColor: theme().bgShell }}>
          <Title text={"等待另一台设备打开邀请　" + Math.max(0, inv().expires - now()) + " 秒后失效"} />
          <Note text={inv().device.addresses.join("   ") || "通过圈内设备协助连接"} />
          <View class="flex-row gap-2">
            <Copy value={inv().link!} label="复制邀请链接" />
            <Action small quiet label="取消邀请" onPress={() => perform("circle_cancel")} />
          </View>
        </View>}
      </If>
      <If when={mode() === "join" && !s().pending}>
        <View class="gap-3 rounded-[10px] border p-4" style={{ backgroundColor: theme().bgShell, borderColor: theme().border }}>
          <Title text="在另一台设备上生成邀请，然后在这里打开。" />
          <Field label="邀请链接" id="invitation" value={link()} set={updateLink} max={32768} submit={() => readInvite(false)} />
          <View class="flex-row flex-wrap items-center gap-2">
            <Action accent label={link() ? "查看邀请" : "从剪贴板读取"} onPress={() => readInvite(!link())} />
            <Action quiet label="取消" onPress={() => mode.set("list")} />
          </View>
          <If when={preview()}>{v => <View class="gap-3">
            <DeviceName device={v().device} />
            <Note text={v().device.addresses.join("   ")} />
            <Action label="连接并核对安全码" accent disabled={busy()} onPress={() => perform("circle_join", { link: link() })} />
          </View>}</If>
        </View>
      </If>
      <If when={["invite", "settings"].includes(mode()) && !s().pending}>
        <AddressPicker initial={s()} invite={mode() === "invite"} cancel={() => mode.set("list")} perform={perform} />
      </If>
      <View class="flex-row flex-wrap items-center gap-2">
        <Title text={s().joined ? "我的设备圈" : "本机"} />
        <View class="flex-1" />
        <If when={s().joined}>
          <Action small quiet icon="list" label="设备列表" selected={mode() !== "graph"} onPress={() => mode.set("list")} />
          <Action small quiet icon="devices" label="网络拓扑" selected={mode() === "graph"} onPress={() => mode.set("graph")} />
          <Action small quiet icon="activity" label="回收站与冲突" selected={mode() === "bin"} onPress={() => void run(async () => {
            archived.set(await localCall<Archived[]>("circle_bin"));
            confirm.set("");
            mode.set("bin");
          })} />
          <Action small quiet icon="shield" id="circle-recovery" label="联合恢复" disabled={busy()} onPress={() => showPanel("recovery")} />
        </If>
      </View>
      <If when={mode() === "bin"}>
        <Note text={archived().length ? "删除的资料保留 30 天。选定冲突版本后，其他设备会同步你的选择。" : "暂无已删除的资料或冲突"} />
        <Each of={archived()} key={entry => entry.item + entry.digest}>{entry => <View class="gap-2 border-b pb-3" style={{ borderColor: theme().borderSubtle }}>
          <View class="flex-row flex-wrap items-center gap-3">
            <Title text={entry().name} />
            <Note text={(entry().reason === "deleted" ? "已删除" : entry().reason === "fingerprint" ? "指纹不同，请在主机详情核对" : "版本冲突") + " · " + time(entry().created)} />
            <View class="flex-1" />
            <If when={entry().reason !== "fingerprint"}>
              <Action small label={confirm() === entry().item + entry().digest ? "确认使用此版本" : entry().reason === "deleted" ? "恢复" : "使用此版本"}
                onPress={() => approve(entry().item + entry().digest, "circle_restore", {item: entry().item, digest: entry().digest})} />
            </If>
          </View>
          <If when={!!entry().preview}><View selectable><Note text={entry().preview} /></View></If>
        </View>}</Each>
      </If>
      <If when={mode() === "graph"}>
        <Each of={s().devices.filter(d => !d.local)} key={d => d.id}>{d =>
          <View class="flex-row flex-wrap items-center gap-3 rounded-[8px] px-4 py-3" style={{ backgroundColor: theme().bgShell }}>
            <Title text={local()!.name} />
            <RouteLine online={d().online} />
            <If when={d().via}>{via => <><Title text={findName(via())} /><RouteLine online={d().online} /></>}</If>
            <Title text={d().name} />
            <Note text={d().online ? (d().stats?.latency_ms ?? 0) + " ms · 接收 " + (rates()[d().id] ?? 0).toFixed(1) + " KiB/s" : "离线"} />
          </View>}
        </Each>
      </If>
      <If when={mode() !== "graph" && mode() !== "bin"}>
        <View class="overflow-hidden rounded-[10px] border" style={{ borderColor: theme().border, backgroundColor: theme().bgShell }}>
          <Each of={s().devices} key={d => d.id}>{d => <View class="gap-3 border-b p-4" style={{ borderColor: theme().borderSubtle }}>
            <View class="flex-row flex-wrap items-center gap-3">
              <DeviceName device={d()} />
              <StatusDot color={d().online ? theme().mint : theme().textMuted} />
              <Note text={d().local ? modes.find(m => m.id === s().mode)!.label : details(d())} />
              <If when={d().online && !d().local}>
                <Note text={(d().stats?.latency_ms ?? 0) + " ms"} />
                <Action small label="查看终端" onPress={() => void run(() => switchDevice(peerRpc(d().id), d().id, d().name))} />
              </If>
              <Action quiet small icon="more" label="" hint={d().name + " 详情"} id={"details-" + d().id}
                onPress={() => { confirm.set(""); expanded.set(expanded() === d().id ? "" : d().id); }} />
            </View>
            <If when={!!d().stats?.error}><Note warning text={"同步暂停 · " + d().stats?.error} /></If>
            <If when={expanded() === d().id}>
              <View selectable class="gap-1">
                <Note text={d().addresses.join("   ") || "尚未公布地址"} />
                <Note text={"设备指纹  " + d().id} />
                <If when={d().stats}>{stats =>
                  <Note text={"已接收 " + Math.ceil(stats().bytes / 1024) + " KiB · " + (stats().synced ? "上次同步 " + time(stats().synced!) : "等待同步")} />}
                </If>
              </View>
              <View class="flex-row flex-wrap gap-2">
                <If when={d().local}>
                  <Action small selected={s().auto_unlock} label={s().auto_unlock ? "关闭重启后自动解锁" : "启用重启后自动解锁"}
                    onPress={() => perform("circle_unlock", {enabled: !s().auto_unlock})} />
                  <Action small selected={syncAppearance()} label="同步主题和字体" onPress={() => void run(() => syncOptions("appearance", !syncAppearance()))} />
                  <Action small selected={syncLayout()} label="同步侧栏和分屏比例" onPress={() => void run(() => syncOptions("layout", !syncLayout()))} />
                  <Action small label="本机设置" onPress={() => configure("settings")} />
                  <Action small selected={d().relay} label="允许圈内中转" onPress={() => perform("circle_settings", { relay: !d().relay })} />
                  <If when={s().joined}><Action small danger label={confirm() === "leave" ? "确认退出并保留本地数据" : "退出设备圈"}
                    onPress={() => approve("leave", "circle_leave", {})} /></If>
                </If>
                <If when={s().admin}>
                  <Action small disabled={d().admin && s().devices.filter(v => v.admin).length === 1}
                    label={d().admin ? "取消管理权限" : "授予管理权限"} onPress={() => perform("circle_role", { id: d().id, admin: !d().admin })} />
                  <If when={!d().local}>
                    <Action small danger label={confirm() === "remove" ? "确认移除" : "移除设备"} onPress={() => approve("remove", "circle_remove", { id: d().id })} />
                    <Action small danger label={confirm() === "clear" ? "确认移除并清空同步数据" : "移除并清空"} onPress={() => approve("clear", "circle_remove", { id: d().id, clear: true })} />
                  </If>
                </If>
              </View>
            </If>
          </View>}</Each>
        </View>
      </If>
      <Each of={Object.keys(s().removed).filter(id => s().removed[id] !== "removed")}>{id =>
        <Note text={id().slice(0, 8) + (s().removed[id()] === "cleared" ? " 已确认清空" : " 等待设备确认清空")} />}
      </Each>
    </View>}</If>
  </Panel>;
}
