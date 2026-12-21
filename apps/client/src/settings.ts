import { localCall } from "./client";
import { Storage, batch, signal } from "nsh";
import { themeChoice, type ThemeChoice } from "./theme";

export const defaultFont = "Cascadia Mono";
export const defaultSidebarWidth = 240;
export const minSidebarWidth = 184;
export const maxSidebarWidth = 360;

export const fontFamily = signal(defaultFont);
export const fontSize = signal(14);
export const trayEnabled = signal(false);
export const trayReady = signal(false);
export const sidebarWidth = signal(defaultSidebarWidth);
export const collabMode = signal(false);
export const splitRatio = signal(0.5);
export const autoReconnect = signal(false);

export const syncAppearance = signal(false);
export const syncLayout = signal(false);
const preferences = signal<Record<string, unknown>>({});
export const favorite = (id: string) => preferences()["favorite." + id] === true;
export const recent = (id: string) => Number(preferences()["recent." + id]) || 0;

let key = "";
let change = 0;
export async function setPreference(id: string, value: unknown) {
  const ticket = ++change;
  const result = await localCall<Record<string, unknown>>("circle_preferences", { id, value });
  if (ticket === change) preferences.set(result);
}

function appearance() {
  return { font: fontFamily(), size: fontSize(), theme: themeChoice() };
}
function layout() {
  return { sidebarWidth: sidebarWidth(), splitRatio: splitRatio() };
}
export async function syncOptions(kind: "appearance" | "layout", enabled: boolean) {
  const setting = kind === "appearance" ? syncAppearance : syncLayout;
  if (enabled && !preferences()[kind]) await setPreference(kind, kind === "appearance" ? appearance() : layout());
  setting.set(enabled);
  if (enabled) await refreshPreferences();
  if (key) await Storage.setItem(key, JSON.stringify(currentPayload()));
}

export async function refreshPreferences() {
  const ticket = change;
  const prefs = await localCall<Record<string, unknown>>("circle_preferences_get");
  if (ticket !== change) return;
  preferences.set(prefs);
  batch(() => {
    if (syncAppearance() && prefs.appearance) {
      const a = prefs.appearance as ReturnType<typeof appearance>;
      if (validSize(a.size)) fontSize.set(a.size);
      if (typeof a.font === "string" && a.font.trim() && a.font.length <= 96) fontFamily.set(a.font);
      if (validTheme(a.theme)) themeChoice.set(a.theme);
    }
    if (syncLayout() && prefs.layout) {
      const l = prefs.layout as ReturnType<typeof layout>;
      if (typeof l.sidebarWidth === "number") sidebarWidth.set(clampSidebarWidth(l.sidebarWidth));
      if (typeof l.splitRatio === "number") splitRatio.set(clampSplitRatio(l.splitRatio));
    }
  });
}
const validSize = (n: number) => Number.isInteger(n) && n >= 10 && n <= 26;
const validTheme = (v: unknown): v is ThemeChoice =>
  v === "night-cat" || v === "pro-dark" || v === "light" || v === "system";
export const clampSidebarWidth = (n: number) =>
  Math.round(Math.max(minSidebarWidth, Math.min(maxSidebarWidth, Number.isFinite(n) ? n : defaultSidebarWidth)));
export const clampSplitRatio = (n: number) =>
  Math.max(0.25, Math.min(0.75, Number.isFinite(n) ? n : 0.5));

function currentPayload() {
  return {
    font: fontFamily(),
    size: fontSize(),
    tray: trayEnabled(),
    theme: themeChoice(),
    sidebarWidth: sidebarWidth(),
    collabMode: collabMode(),
    splitRatio: splitRatio(),
    autoReconnect: autoReconnect(),
    syncAppearance: syncAppearance(), syncLayout: syncLayout(),
  };
}

export async function loadSettings(home: string) {
  key = "desktop.v1." + home;
  const saved = await Storage.getItem(key);
  if (!saved) return;
  try {
    const data = JSON.parse(saved);
    batch(() => {
      if (validSize(data?.size)) fontSize.set(data.size);
      if (typeof data?.font === "string" && data.font.trim() && data.font.length <= 96) fontFamily.set(data.font);
      trayEnabled.set(data?.tray === true);
      syncAppearance.set(data?.syncAppearance === true);
      syncLayout.set(data?.syncLayout === true);
      if (validTheme(data?.theme)) themeChoice.set(data.theme);
      if (typeof data?.sidebarWidth === "number") sidebarWidth.set(clampSidebarWidth(data.sidebarWidth));
      if (typeof data?.collabMode === "boolean") collabMode.set(data.collabMode);
      if (typeof data?.splitRatio === "number") splitRatio.set(clampSplitRatio(data.splitRatio));
      if (typeof data?.autoReconnect === "boolean") autoReconnect.set(data.autoReconnect);
    });
  } catch { /* Keep the in-memory defaults if local preferences were damaged. */ }
}

export async function saveSettings(font: string, size: number, tray: boolean, theme: ThemeChoice = themeChoice()) {
  if (!key || !validSize(size)) throw new Error("暂时无法保存偏好设置。");
  font = font.trim() || defaultFont;
  const payload = { ...currentPayload(), font, size, tray, theme };
  await Storage.setItem(key, JSON.stringify(payload));
  batch(() => {
    fontFamily.set(font);
    fontSize.set(size);
    trayEnabled.set(tray);
    themeChoice.set(theme);
  });
  if (syncAppearance()) await setPreference("appearance", appearance());
}

export function setThemeChoice(next: ThemeChoice) {
  themeChoice.set(next);
  if (syncAppearance()) void setPreference("appearance", appearance()).catch(() => {});
  if (key) void Storage.setItem(key, JSON.stringify({ ...currentPayload(), theme: next })).catch(() => {});
}

export function saveSidebarWidth(width: number) {
  const clamped = clampSidebarWidth(width);
  sidebarWidth.set(clamped);
  if (syncLayout()) void setPreference("layout", layout()).catch(() => {});
  if (key) void Storage.setItem(key, JSON.stringify({ ...currentPayload(), sidebarWidth: clamped })).catch(() => {});
}

export function saveCollabMode(enabled: boolean) {
  collabMode.set(enabled);
  if (key) void Storage.setItem(key, JSON.stringify({ ...currentPayload(), collabMode: enabled })).catch(() => {});
}

export function saveSplitRatio(ratio: number) {
  const clamped = clampSplitRatio(ratio);
  splitRatio.set(clamped);
  if (syncLayout()) void setPreference("layout", layout()).catch(() => {});
  if (key) void Storage.setItem(key, JSON.stringify({ ...currentPayload(), splitRatio: clamped })).catch(() => {});
}

export function saveAutoReconnect(enabled: boolean) {
  autoReconnect.set(enabled);
  if (key) void Storage.setItem(key, JSON.stringify({ ...currentPayload(), autoReconnect: enabled })).catch(() => {});
}
