import { Storage, batch, signal } from "nsh";

export const defaultFont = "Cascadia Mono";
export const fontFamily = signal(defaultFont);
export const fontSize = signal(14);
export const trayEnabled = signal(false);
export const trayReady = signal(false);
let key = "";
const validSize = (n: number) => Number.isInteger(n) && n >= 10 && n <= 26;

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
    });
  } catch { /* Keep the in-memory defaults if local preferences were damaged. */ }
}
export async function saveSettings(font: string, size: number, tray: boolean) {
  if (!key || !validSize(size)) throw new Error("暂时无法保存偏好设置。");
  font = font.trim() || defaultFont;
  await Storage.setItem(key, JSON.stringify({ font, size, tray }));
  batch(() => { fontFamily.set(font); fontSize.set(size); trayEnabled.set(tray); });
}
