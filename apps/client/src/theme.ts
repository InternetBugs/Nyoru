import { colorScheme, computed, signal, type BoxShadowLayer, type ViewStyle } from "nsh";

export type ThemeChoice = "night-cat" | "light" | "system";
export type ResolvedTheme = "night-cat" | "light";

export const radii = {
  modal: 22,
  island: 18,
  card: 15,
  control: 12,
  mini: 9,
  pill: 999,
} as const;

export interface ThemePalette {
  id: ResolvedTheme;
  isDark: boolean;
  bgCanvas: string;
  bgCanvasGlow: string;
  bgIsland: string;
  bgShell: string;
  bgSidebar: string;
  bgSurface: string;
  bgSurfaceHover: string;
  bgSurfaceActive: string;
  bgElevated: string;
  bgInput: string;
  bgBackdrop: string;
  termHeaderBg: string;
  termMuted: string;
  termPillHover: string;
  termPillActive: string;
  termBorder: string;
  border: string;
  borderSubtle: string;
  borderStrong: string;
  rimHighlight: string;
  textPrimary: string;
  textSecondary: string;
  textMuted: string;
  accent: string;
  accentHover: string;
  accentGradient: string;
  accentGradientHover: string;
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
  shadowIsland: BoxShadowLayer[];
  shadowCard: BoxShadowLayer[];
  shadowCardHover: BoxShadowLayer[];
  shadowModal: BoxShadowLayer[];
  shadowAccent: BoxShadowLayer[];
  shadowFocusAccent: BoxShadowLayer[];
  shadowFocusMint: BoxShadowLayer[];
  shadowFocusAmber: BoxShadowLayer[];
  termBg: string;
  termFg: string;
  termAnsi: string[];
  hostTiles: string[];
  hostTileGradients: string[];
}

const nightCat: ThemePalette = {
  id: "night-cat",
  isDark: true,
  bgCanvas: "#1A1E2F",
  bgCanvasGlow:
    "radial-gradient(circle at 12% 0%, #43397A5C 0%, transparent 46%), radial-gradient(circle at 88% 100%, #1F4E5448 0%, transparent 44%)",
  bgIsland: "#23283D",
  bgShell: "#262C42",
  bgSidebar: "#252B42",
  bgSurface: "#2E3552",
  bgSurfaceHover: "#384163",
  bgSurfaceActive: "#424C73",
  bgElevated: "#303857",
  bgInput: "#1D2234",
  bgBackdrop: "#0E111ECC",
  termHeaderBg: "#21263B",
  termMuted: "#929EC2",
  termPillHover: "#2F3754",
  termPillActive: "#3E386A",
  termBorder: "#3A4469",
  border: "#444E73",
  borderSubtle: "#374060",
  borderStrong: "#6370A1",
  rimHighlight: "#FFFFFF1A",
  textPrimary: "#EFF2FC",
  textSecondary: "#C1CAE6",
  textMuted: "#8F9BBE",
  accent: "#B8A6FF",
  accentHover: "#C9BCFF",
  accentGradient: "linear-gradient(135deg, #B9A8FF 0%, #8CA3FF 100%)",
  accentGradientHover: "linear-gradient(135deg, #C8BAFF 0%, #9FB3FF 100%)",
  accentSoft: "#3E386A",
  accentBorder: "#7166B5",
  accentText: "#181330",
  accentLabel: "#E2DAFF",
  mint: "#7EE5C6",
  mintSoft: "#214643",
  mintBorder: "#3D8077",
  amber: "#F4CE88",
  amberSoft: "#4A3C29",
  amberBorder: "#856B43",
  danger: "#FF96AE",
  dangerSoft: "#4C293A",
  dangerHover: "#613549",
  dangerBorder: "#8B4C68",
  closeHover: "#D94A6B",
  closeActive: "#B53956",
  shadowIsland: [
    { x: 0, y: 1, blur: 0, spread: 0, color: "#FFFFFF18", inset: true },
    { x: 0, y: 10, blur: 28, spread: -4, color: "#090C1866" },
    { x: 0, y: 2, blur: 8, spread: 0, color: "#090C1838" },
  ],
  shadowCard: [
    { x: 0, y: 1, blur: 0, spread: 0, color: "#FFFFFF14", inset: true },
    { x: 0, y: 4, blur: 14, spread: -3, color: "#0A0D1C42" },
  ],
  shadowCardHover: [
    { x: 0, y: 1, blur: 0, spread: 0, color: "#FFFFFF24", inset: true },
    { x: 0, y: 12, blur: 24, spread: -4, color: "#090C1A66" },
    { x: 0, y: 0, blur: 18, spread: -4, color: "#A794FF2E" },
  ],
  shadowModal: [
    { x: 0, y: 1, blur: 0, spread: 0, color: "#FFFFFF22", inset: true },
    { x: 0, y: 24, blur: 60, spread: -8, color: "#07091499" },
    { x: 0, y: 6, blur: 18, spread: -2, color: "#07091455" },
  ],
  shadowAccent: [
    { x: 0, y: 1, blur: 0, spread: 0, color: "#FFFFFF40", inset: true },
    { x: 0, y: 6, blur: 16, spread: -4, color: "#9C8CFF52" },
  ],
  shadowFocusAccent: [
    { x: 0, y: 1, blur: 0, spread: 0, color: "#FFFFFF16", inset: true },
    { x: 0, y: 10, blur: 28, spread: -4, color: "#090C1866" },
    { x: 0, y: 0, blur: 18, spread: -2, color: "#B8A6FF3D" },
  ],
  shadowFocusMint: [
    { x: 0, y: 1, blur: 0, spread: 0, color: "#FFFFFF16", inset: true },
    { x: 0, y: 10, blur: 28, spread: -4, color: "#090C1866" },
    { x: 0, y: 0, blur: 16, spread: -3, color: "#7EE5C62E" },
  ],
  shadowFocusAmber: [
    { x: 0, y: 1, blur: 0, spread: 0, color: "#FFFFFF16", inset: true },
    { x: 0, y: 10, blur: 28, spread: -4, color: "#090C1866" },
    { x: 0, y: 0, blur: 18, spread: -2, color: "#F4CE8842" },
  ],
  termBg: "#1C2133",
  termFg: "#E8ECFA",
  termAnsi: [
    "#3A4260", "#FF96AE", "#7EE5C6", "#F4CE88", "#94B6FF", "#B8A6FF", "#88DFEB", "#DCE3F5",
    "#8E99BA", "#FFB7C8", "#A7F0DA", "#FFE1A8", "#BBD3FF", "#DBD0FF", "#B6EEF6", "#F4F6FF",
  ],
  hostTiles: ["#5F54A8", "#357399", "#946B46", "#37856F", "#845CA0"],
  hostTileGradients: [
    "linear-gradient(135deg, #7466D6 0%, #52479E 100%)",
    "linear-gradient(135deg, #438DC2 0%, #2B628A 100%)",
    "linear-gradient(135deg, #BD8452 0%, #8A5C38 100%)",
    "linear-gradient(135deg, #3FA689 0%, #287560 100%)",
    "linear-gradient(135deg, #A36FC2 0%, #72498C 100%)",
  ],
};

const light: ThemePalette = {
  id: "light",
  isDark: false,
  bgCanvas: "#EAEFF8",
  bgCanvasGlow:
    "radial-gradient(circle at 12% 0%, #D9D2FF70 0%, transparent 46%), radial-gradient(circle at 90% 98%, #C6F2E460 0%, transparent 44%)",
  bgIsland: "#F9FBFF",
  bgShell: "#F1F5FC",
  bgSidebar: "#F5F8FE",
  bgSurface: "#FFFFFF",
  bgSurfaceHover: "#F4F7FE",
  bgSurfaceActive: "#E7EEFB",
  bgElevated: "#FFFFFF",
  bgInput: "#F3F6FC",
  bgBackdrop: "#10162659",
  termHeaderBg: "#181D31",
  termMuted: "#95A0C4",
  termPillHover: "#252D4A",
  termPillActive: "#352E6B",
  termBorder: "#2E3758",
  border: "#D4DCEE",
  borderSubtle: "#E1E7F4",
  borderStrong: "#B5C2DD",
  rimHighlight: "#FFFFFFEB",
  textPrimary: "#171C2E",
  textSecondary: "#475270",
  textMuted: "#6E7B9C",
  accent: "#634FD6",
  accentHover: "#5340C2",
  accentGradient: "linear-gradient(135deg, #7561E8 0%, #5872EE 100%)",
  accentGradientHover: "linear-gradient(135deg, #6752DE 0%, #4A64E3 100%)",
  accentSoft: "#ECE8FE",
  accentBorder: "#C5B8F8",
  accentText: "#FFFFFF",
  accentLabel: "#4E3BB8",
  importAccent: { normal: "#1E8FF5", hover: "#137CDB" },
  mint: "#0E8F6B",
  mintSoft: "#E0F6EE",
  mintBorder: "#9CDAC4",
  amber: "#B47409",
  amberSoft: "#FEF3DE",
  amberBorder: "#EACE90",
  danger: "#C83254",
  dangerSoft: "#FDECEF",
  dangerHover: "#F8D5DC",
  dangerBorder: "#EBB0BE",
  closeHover: "#DE435B",
  closeActive: "#BF2E45",
  shadowIsland: [
    { x: 0, y: 1, blur: 0, spread: 0, color: "#FFFFFFF0", inset: true },
    { x: 0, y: 10, blur: 28, spread: -6, color: "#212D5218" },
    { x: 0, y: 2, blur: 8, spread: -1, color: "#212D520D" },
  ],
  shadowCard: [
    { x: 0, y: 1, blur: 0, spread: 0, color: "#FFFFFFF2", inset: true },
    { x: 0, y: 4, blur: 14, spread: -4, color: "#212D5212" },
    { x: 0, y: 1, blur: 3, spread: 0, color: "#212D520A" },
  ],
  shadowCardHover: [
    { x: 0, y: 1, blur: 0, spread: 0, color: "#FFFFFFF5", inset: true },
    { x: 0, y: 12, blur: 24, spread: -6, color: "#212D521F" },
    { x: 0, y: 0, blur: 16, spread: -4, color: "#634FD622" },
  ],
  shadowModal: [
    { x: 0, y: 1, blur: 0, spread: 0, color: "#FFFFFFF5", inset: true },
    { x: 0, y: 24, blur: 56, spread: -10, color: "#141D3B2E" },
    { x: 0, y: 6, blur: 16, spread: -4, color: "#141D3B14" },
  ],
  shadowAccent: [
    { x: 0, y: 1, blur: 0, spread: 0, color: "#FFFFFF38", inset: true },
    { x: 0, y: 6, blur: 16, spread: -4, color: "#634FD645" },
  ],
  shadowFocusAccent: [
    { x: 0, y: 1, blur: 0, spread: 0, color: "#FFFFFFF0", inset: true },
    { x: 0, y: 10, blur: 28, spread: -6, color: "#212D521C" },
    { x: 0, y: 0, blur: 18, spread: -3, color: "#634FD630" },
  ],
  shadowFocusMint: [
    { x: 0, y: 1, blur: 0, spread: 0, color: "#FFFFFFF0", inset: true },
    { x: 0, y: 10, blur: 28, spread: -6, color: "#212D521C" },
    { x: 0, y: 0, blur: 16, spread: -3, color: "#0E8F6B26" },
  ],
  shadowFocusAmber: [
    { x: 0, y: 1, blur: 0, spread: 0, color: "#FFFFFFF0", inset: true },
    { x: 0, y: 10, blur: 28, spread: -6, color: "#212D521C" },
    { x: 0, y: 0, blur: 16, spread: -3, color: "#B474092E" },
  ],
  termBg: "#14192B",
  termFg: "#E4E8FA",
  termAnsi: [
    "#23283F", "#FF8DA6", "#7CE6C6", "#F2C97D", "#8DAEFF", "#B9A6FF", "#82DAE6", "#D9E0F2",
    "#7E88A6", "#FFB3C4", "#A4F0DA", "#FFDF9F", "#B6CCFF", "#D8CCFF", "#B5EEF6", "#F0F3FF",
  ],
  hostTiles: ["#6657D6", "#2B78A0", "#BA733B", "#268A70", "#8D56A6"],
  hostTileGradients: [
    "linear-gradient(135deg, #7A6BE8 0%, #5848C4 100%)",
    "linear-gradient(135deg, #3892BF 0%, #23668C 100%)",
    "linear-gradient(135deg, #D1874B 0%, #A35F2B 100%)",
    "linear-gradient(135deg, #32A385 0%, #1F755E 100%)",
    "linear-gradient(135deg, #A36BC0 0%, #784591 100%)",
  ],
};

export const palettes: Record<ResolvedTheme, ThemePalette> = {
  "night-cat": nightCat,
  light,
};

export const themeOptions: { id: ThemeChoice; label: string }[] = [
  { id: "night-cat", label: "暮光夜猫" },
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
  if (current === "night-cat") return "light";
  if (current === "light") return "system";
  return "night-cat";
}

export function themeLabel(choice: ThemeChoice) {
  return themeOptions.find(o => o.id === choice)?.label ?? "暮光夜猫";
}

export function hostTileIndex(key: string) {
  let hash = 2166136261;
  for (let i = 0; i < key.length; i++) {
    hash ^= key.charCodeAt(i);
    hash = Math.imul(hash, 16777619);
  }
  return Math.abs(hash) % 5;
}

export function islandStyle(extra: ViewStyle = {}): ViewStyle {
  const t = theme();
  return {
    backgroundColor: t.bgIsland,
    borderColor: t.borderSubtle,
    borderWidth: 1,
    borderRadius: radii.island,
    borderCurve: "continuous",
    boxShadow: t.shadowIsland,
    ...extra,
  };
}

export function surfaceCardStyle(opts: { hovered?: boolean; active?: boolean; radius?: number } = {}): ViewStyle {
  const t = theme();
  return {
    backgroundColor: opts.active ? t.accentSoft : opts.hovered ? t.bgSurfaceHover : t.bgSurface,
    borderColor: opts.active ? t.accentBorder : opts.hovered ? t.borderStrong : t.borderSubtle,
    borderWidth: 1,
    borderRadius: opts.radius ?? radii.card,
    borderCurve: "continuous",
    boxShadow: opts.hovered ? t.shadowCardHover : t.shadowCard,
  };
}

export function popupCardStyle(minWidth = 156): ViewStyle {
  const t = theme();
  return {
    backgroundColor: t.bgElevated,
    borderColor: t.border,
    borderWidth: 1,
    borderRadius: radii.card,
    borderCurve: "continuous",
    boxShadow: t.shadowModal,
    padding: 6,
    minWidth,
  };
}
