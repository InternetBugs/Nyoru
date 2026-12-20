import { computed, signal } from "nsh";
import type { Frame, SessionSummary } from "./model";

export const workspace = signal<{ hosts: import("./model").HostSummary[]; sessions: SessionSummary[] }>({ hosts: [], sessions: [] });
export const selected = signal<string | null>(null);
export const frame = signal<Frame | null>(null);
export const activeSession = computed(() => workspace().sessions.find((item) => item.session_id === selected()) ?? null);
export const activeFrame = computed(() => frame());

