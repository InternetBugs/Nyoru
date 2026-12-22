export type Reply<T = unknown> =
  | { ok: true; data: T }
  | { ok: false; code: string; message: string };

export type Identity = {
  id: string;
  device?: string;
  owner: boolean;
  local: boolean;
  role: "owner" | "operate" | "observe" | "approve";
  version: string;
  agent_available?: boolean;
  demo?: boolean;
};

export type HostSummary = {
  id: string;
  name: string;
  host?: string;
  username?: string;
  port?: number;
  tags?: string;
  unlocked?: boolean;
  fingerprint?: string;
  keychain?: boolean;
  saved_login?: boolean;
  jump?: string[];
  group?: string;
  protected?: boolean;
  ssh_key_id?: string;
  ssh_key_name?: string;
  ssh_key_legacy?: boolean;
};

export type SessionSummary = {
  session_id: string;
  task_id?: string;
  host_id: string;
  kind?: string;
  name: string;
  epoch: number;
  seq: number;
  created?: number;
  status: "live" | "ended" | string;
  controller?: string | null;
  recipient?: string | null;
  claimed_by?: string | null;
  private?: boolean;
  recording?: boolean;
  can_write?: boolean;
  note?: string;
  participants?: string[];
  cols?: number;
  rows?: number;
};

export type Frame = SessionSummary & {
  events: { actor: string; op: string; time: number }[];
  screen: string;
  ansi: string;
  cols: number;
  rows: number;
  reset: boolean;
  gap: boolean;
  alt: boolean;
  title?: string;
  cwd?: string;
  bell?: number;
};

export type Workspace = {
  hosts: HostSummary[];
  sessions: SessionSummary[];
};

export type RpcArgs = Record<string, unknown>;

export function sessionLabel(session: SessionSummary, identity?: Identity) {
  if (session.status === "ended") return "已结束";
  if (session.can_write) return "输入已启用";
  if (session.claimed_by) return "等待确认";
  if (session.recipient) return "等待接手";
  if (session.controller && identity && session.controller === identity.id) return "你在控制";
  return session.controller ? `旁观 · ${session.controller}` : "旁观模式";
}

export function controllerLabel(session: SessionSummary, identity?: Identity) {
  if (!session.controller) return "无人控制";
  if (identity && session.controller === identity.id) return "你";
  if (session.controller.startsWith("circle@")) return "其他设备";
  if (session.controller === "owner" || session.controller.startsWith("owner@")) return "本人";
  if (session.controller === "codex" || session.controller === "muse") {
    return session.controller[0].toUpperCase() + session.controller.slice(1);
  }
  return session.controller;
}

export function hostTarget(host: HostSummary) {
  if (!host.host) return "SSH 主机";
  const address = host.host.includes(":") ? "[" + host.host + "]" : host.host;
  return `${host.username ? `${host.username}@` : ""}${address}${host.port && host.port !== 22 ? `:${host.port}` : ""}`;
}

/** 拆分主机标签（逗号或中文逗号分隔），去空白与空项。 */
export function hostTags(host: HostSummary) {
  return (host.tags ?? "").split(/[,，]/).map(tag => tag.trim()).filter(Boolean);
}

export function hostReady(host?: HostSummary) {
  // 本机用空字符串表示待核对。对端的主机摘要不包含指纹。
  return !!host?.unlocked && host.fingerprint !== "";
}
