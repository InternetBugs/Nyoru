import { Notifications, Storage, signal } from "nsh";
import { localCall } from "./client";
import type { Identity, SessionSummary } from "./model";

export type Approval = { request_id: string; agent: string; op: string; request: Record<string, unknown>;
  host_id?: string; session_id?: string; expires: number };
export const notifications = signal(false);
export const waiting = signal(0);
export type Reminder = { id: string; title: string; host_id: string; due: number; note?: string };
export const reminders = signal<Reminder[]>([]);
export const dueSoon = signal<Reminder[]>([]);
let nextCheck = 0;
let key = "";
let last: Set<string> | undefined;
let checking = false;

export function incoming(s: SessionSummary, user?: Identity | null) {
  return s.status === "live" && !s.private && !!user &&
    (s.recipient === user.id || (s.recipient === "owner" && user.owner)) && (!s.claimed_by || s.claimed_by === user.id);
}

export async function setupAlerts(home: string) {
  key = "alerts.v1." + home;
  notifications.set(await Storage.getItem(key) === "yes" && await Notifications.permission() === "granted");
}

export async function toggleAlerts() {
  const enable = !notifications();
  if (enable && await Notifications.requestPermission() !== "granted") throw new Error("系统通知不可用，请检查系统设置。仍可在收件箱查看。");
  await Storage.setItem(key, enable ? "yes" : "no");
  notifications.set(enable);
  nextCheck = 0;
  if (!enable) await Notifications.close("nyoru-inbox");
  if (!enable) await Notifications.close("nyoru-due");
}

export async function loadReminders(notify = true) {
  const now = Date.now();
  if (notify && now < nextCheck) return;
  nextCheck = now + 300_000;
  const result = await localCall<{ reminders: Reminder[] }>("reminder_list");
  const items = (result.reminders ?? []).sort((a, b) => a.due - b.due);
  reminders.set(items);
  dueSoon.set(items.filter(r => r.due * 1000 <= now + 7 * 86400000));
  if (!notify || !dueSoon().length || !notifications()) return;
  const date = new Date(now).toISOString().slice(0, 10);
  if (await Storage.getItem(key + ".day") === date || !notifications()) return;
  await Notifications.show({ id: "nyoru-due", title: "Nyoru", body: "有即将到期或已过期的事项，请在收件箱中查看。" });
  await Storage.setItem(key + ".day", date);
}

export async function pollInbox(sessions: SessionSummary[], user: Identity) {
  if (checking || !user.local || !user.owner) return;
  checking = true;
  try {
    const result = await localCall<{ items: Approval[] }>("approval_list");
    const keys = new Set([
      ...sessions.filter(s => incoming(s, user)).map(s => s.session_id + "/" + s.epoch),
      ...(result.items ?? []).map(item => item.request_id),
    ]);
    waiting.set(keys.size);
    const added = last && [...keys].some(k => !last!.has(k));
    last = keys;
    if (notifications() && added) await Notifications.show({ id: "nyoru-inbox", title: "Nyoru", body: "有新的交接或审批请求，请在收件箱中查看。" });
    await loadReminders();
  } finally { checking = false; }
}
