import { colorScheme, computed, signal } from "nsh";

export type ThemeChoice = "night-cat" | "pro-dark" | "light" | "system";
export type ResolvedTheme = "night-cat" | "pro-dark" | "light";

export interface ThemePalette {
  id: ResolvedTheme;
  isDark: boolean;
  bgCanvas: string;
  bgShell: string;
  bgSidebar: string;
  bgSurface: string;
  bgSurfaceHover: string;
  bgSurfaceActive: string;
  bgElevated: string;
  bgInput: string;
  bgBackdrop: string;
  border: string;
  borderSubtle: string;
  borderStrong: string;
  textPrimary: string;
  textSecondary: string;
  textMuted: string;
  accent: string;
  accentHover: string;
  accentSoft: string;
  accentBorder: string;
  accentText: string;
  accentLabel: string;
  importAccent?: { normal: string; hover: string };
  mint: string;
  mintSoft: string;
  mintBorder: string;
  amber: string;
  amberSoft: string;
  amberBorder: string;
  danger: string;
  dangerSoft: string;
  dangerHover: string;
  dangerBorder: string;
  closeHover: string;
  closeActive: string;
  termBg: string;
  termFg: string;
  termAnsi: string[];
  hostTiles: string[];
}

const nightCat: ThemePalette = {
  id: "night-cat",
  isDark: true,
  bgCanvas: "#222638",
  bgShell: "#282D42",
  bgSidebar: "#2D334A",
  bgSurface: "#343B56",
  bgSurfaceHover: "#3D4564",
  bgSurfaceActive: "#454E70",
  bgElevated: "#38405D",
  bgInput: "#252A3D",
  bgBackdrop: "#161926CC",
  border: "#464F72",
  borderSubtle: "#3A4260",
  borderStrong: "#5D6894",
  textPrimary: "#EDF0FA",
  textSecondary: "#BFC7E2",
  textMuted: "#8E99BA",
  accent: "#B8A6FF",
  accentHover: "#C9BCFF",
  accentSoft: "#3F3968",
  accentBorder: "#665CA3",
  accentText: "#1B1633",
  accentLabel: "#DED5FF",
  mint: "#7EE5C6",
  mintSoft: "#234744",
  mintBorder: "#3B776F",
  amber: "#F4CE88",
  amberSoft: "#4A3C29",
  amberBorder: "#7A623F",
  danger: "#FF96AE",
  dangerSoft: "#4D2B3B",
  dangerHover: "#5E3548",
  dangerBorder: "#824861",
  closeHover: "#C94060",
  closeActive: "#A8334E",
  termBg: "#24293C",
  termFg: "#E8ECFA",
  termAnsi: [
    "#3A4260", "#FF96AE", "#7EE5C6", "#F4CE88", "#94B6FF", "#B8A6FF", "#88DFEB", "#DCE3F5",
    "#8E99BA", "#FFB7C8", "#A7F0DA", "#FFE1A8", "#BBD3FF", "#DBD0FF", "#B6EEF6", "#F4F6FF",
  ],
  hostTiles: ["#52488C", "#2F6182", "#7C5A3E", "#346F5D", "#6F5182"],
};

const proDark: ThemePalette = {
  id: "pro-dark",
  isDark: true,
  bgCanvas: "#0E1013",
  bgShell: "#121519",
  bgSidebar: "#161A20",
  bgSurface: "#1C2128",
  bgSurfaceHover: "#232933",
  bgSurfaceActive: "#2B323E",
  bgElevated: "#20262F",
  bgInput: "#0F1216",
  bgBackdrop: "#05070ACC",
  border: "#2A313C",
  borderSubtle: "#1F252E",
  borderStrong: "#3D4655",
  textPrimary: "#ECEFF4",
  textSecondary: "#B2BAC7",
  textMuted: "#7E8796",
  accent: "#7CA7FF",
  accentHover: "#96B9FF",
  accentSoft: "#1D2C47",
  accentBorder: "#34507F",
  accentText: "#0B1220",
  accentLabel: "#B3CCFF",
  mint: "#63D6B0",
  mintSoft: "#152B25",
  mintBorder: "#265346",
  amber: "#E8BE70",
  amberSoft: "#2E2517",
  amberBorder: "#574425",
  danger: "#F28492",
  dangerSoft: "#351D22",
  dangerHover: "#48272E",
  dangerBorder: "#68353F",
  closeHover: "#C43B50",
  closeActive: "#A12E40",
  termBg: "#0B0D10",
  termFg: "#E4E8EE",
  termAnsi: [
    "#252B34", "#F28492", "#63D6B0", "#E8BE70", "#7CA7FF", "#B59BFF", "#6FCAD8", "#D8DFE9",
    "#7E8796", "#F7A6B1", "#92E4C9", "#F2D49C", "#A6C4FF", "#CEC0FF", "#A0DCE5", "#ECEFF4",
  ],
  hostTiles: ["#31435E", "#284B47", "#5C472E", "#46385B", "#51393E"],
};

const light: ThemePalette = {
  id: "light",
  isDark: false,
  bgCanvas: "#F3F5FA",
  bgShell: "#E9EDF5",
  bgSidebar: "#EEF1F7",
  bgSurface: "#FFFFFF",
  bgSurfaceHover: "#F5F7FC",
  bgSurfaceActive: "#E5EAF5",
  bgElevated: "#FFFFFF",
  bgInput: "#F7F9FD",
  bgBackdrop: "#10162666",
  border: "#D5DCEB",
  borderSubtle: "#E3E8F2",
  borderStrong: "#B5C0D8",
  textPrimary: "#171C2E",
  textSecondary: "#475270",
  textMuted: "#6E7B9C",
  accent: "#634FD6",
  accentHover: "#5340C2",
  accentSoft: "#ECE8FD",
  accentBorder: "#C8BDF7",
  accentText: "#FFFFFF",
  accentLabel: "#4E3BB8",
  importAccent: { normal: "#1E8FF5", hover: "#137CDB" },
  mint: "#0E8F6B",
  mintSoft: "#E1F5EE",
  mintBorder: "#A5DEC9",
  amber: "#B47409",
  amberSoft: "#FDF3DF",
  amberBorder: "#EDD197",
  danger: "#C83254",
  dangerSoft: "#FDECEF",
  dangerHover: "#F8D5DC",
  dangerBorder: "#EBB0BE",
  closeHover: "#D93D56",
  closeActive: "#BE2B43",
  termBg: "#121626",
  termFg: "#E4E8FA",
  termAnsi: [
    "#23283F", "#FF8DA6", "#7CE6C6", "#F2C97D", "#8DAEFF", "#B9A6FF", "#82DAE6", "#D9E0F2",
    "#7E88A6", "#FFB3C4", "#A4F0DA", "#FFDF9F", "#B6CCFF", "#D8CCFF", "#B5EEF6", "#F0F3FF",
  ],
  hostTiles: ["#5B4CC4", "#276B8E", "#A66533", "#247A63", "#7E4B94"],
};

export const palettes: Record<ResolvedTheme, ThemePalette> = {
  "night-cat": nightCat,
  "pro-dark": proDark,
  light,
};

export const themeOptions: { id: ThemeChoice; label: string }[] = [
  { id: "night-cat", label: "暮光夜猫" },
  { id: "pro-dark", label: "专业深色" },
  { id: "light", label: "晨间浅色" },
  { id: "system", label: "跟随系统" },
];

export const themeChoice = signal<ThemeChoice>("night-cat");

export const resolvedTheme = computed<ResolvedTheme>(() => {
  const choice = themeChoice();
  if (choice === "system") return colorScheme() === "light" ? "light" : "night-cat";
  return choice;
});

export const theme = computed<ThemePalette>(() => palettes[resolvedTheme()]);

export const terminalPalette = computed(() => {
  const t = theme();
  return { foreground: t.termFg, background: t.termBg, ansi: t.termAnsi };
});

export function nextThemeChoice(current: ThemeChoice): ThemeChoice {
  if (current === "night-cat") return "pro-dark";
  if (current === "pro-dark") return "light";
  if (current === "light") return "system";
  return "night-cat";
}

export function themeLabel(choice: ThemeChoice) {
  return themeOptions.find(o => o.id === choice)?.label ?? "暮光夜猫";
}
