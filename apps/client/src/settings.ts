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

let key = "";
const validSize = (n: number) => Number.isInteger(n) && n >= 10 && n <= 26;
const validTheme = (v: unknown): v is ThemeChoice =>
  v === "night-cat" || v === "pro-dark" || v === "light" || v === "system";
export const clampSidebarWidth = (n: number) =>
  Math.round(Math.max(minSidebarWidth, Math.min(maxSidebarWidth, Number.isFinite(n) ? n : defaultSidebarWidth)));

function currentPayload() {
  return {
    font: fontFamily(),
    size: fontSize(),
    tray: trayEnabled(),
    theme: themeChoice(),
    sidebarWidth: sidebarWidth(),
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
      if (validTheme(data?.theme)) themeChoice.set(data.theme);
      if (typeof data?.sidebarWidth === "number") sidebarWidth.set(clampSidebarWidth(data.sidebarWidth));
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
}

export function setThemeChoice(next: ThemeChoice) {
  themeChoice.set(next);
  if (key) void Storage.setItem(key, JSON.stringify({ ...currentPayload(), theme: next })).catch(() => {});
}

export function saveSidebarWidth(width: number) {
  const clamped = clampSidebarWidth(width);
  sidebarWidth.set(clamped);
  if (key) void Storage.setItem(key, JSON.stringify({ ...currentPayload(), sidebarWidth: clamped })).catch(() => {});
}
