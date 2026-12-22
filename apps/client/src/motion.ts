import { LayoutAnimation, reduceMotion, type MotionSpec, type MotionSpring, type ViewStyle } from "nsh";

/**
 * 统一的弹簧物理参数（ζ ≈ 0.62–0.85）：
 * 相比线性 easeOut，弹簧保留物理惯性与微弱回弹，让交互轻快、灵动、不拖沓。
 */
export const springs = {
  /** 按钮、标签、胶囊、浮层菜单：干脆利落 */
  snappy: { stiffness: 480, damping: 32, mass: 0.85 } satisfies MotionSpring,
  /** 图标、复制确认、角标、主题切换：轻微弹跳，富有趣味 */
  bouncy: { stiffness: 430, damping: 23, mass: 0.82 } satisfies MotionSpring,
  /** 面板、侧栏、抽屉、弹窗、终端画面：丝滑克制 */
  gentle: { stiffness: 340, damping: 30, mass: 0.95 } satisfies MotionSpring,
  /** 主机卡片、列表项、提示条：轻盈短促上浮（<160ms 体感） */
  card: { stiffness: 440, damping: 32, mass: 0.82 } satisfies MotionSpring,
} as const;

export const springCss = {
  snappy: "spring(480, 32, 0.85)",
  bouncy: "spring(430, 23, 0.82)",
  gentle: "spring(340, 30, 0.95)",
  card: "spring(440, 32, 0.82)",
} as const;

export type SpringName = keyof typeof springs;

/**
 * 在未开启「减弱动态效果」时为属性变化附加弹簧过渡曲线。
 */
export function springTransition(name: SpringName = "snappy"): Partial<ViewStyle> {
  if (reduceMotion()) return {};
  return { transitionTimingFunction: springCss[name] };
}

/**
 * 卡片/胶囊悬停轻浮微抬：尊重减弱动态效果。
 */
export function hoverLift(hovered: boolean, lift = -2): Partial<ViewStyle> {
  if (reduceMotion()) return {};
  return {
    translate: [0, hovered ? lift : 0],
    transitionProperty: "all",
    transitionDuration: 150,
    transitionTimingFunction: springCss.card,
  };
}

/**
 * 构造基于弹簧物理的入场动效描述。
 */
export function springEnter(
  keyframes: MotionSpec["keyframes"],
  name: SpringName = "gentle",
  delay = 0,
): MotionSpec {
  return { keyframes, spring: springs[name], delay };
}

/**
 * 触发下一次渲染的原生布局动画（侧栏、抽屉、详情、分屏、视图切换）。
 */
export function animateLayout(preset: "shell" | "list" = "shell") {
  if (reduceMotion()) return;
  if (preset === "list") {
    LayoutAnimation.configureNext({
      duration: 180,
      create: { type: "spring", property: "opacity", stiffness: 430, damping: 32, mass: 0.85 },
      update: { type: "spring", stiffness: 430, damping: 32, mass: 0.85 },
      delete: { type: "easeOut", property: "opacity", duration: 90 },
    });
    return;
  }
  LayoutAnimation.configureNext({
    duration: 220,
    create: { type: "spring", property: "opacity", stiffness: 360, damping: 31, mass: 0.95 },
    update: { type: "spring", stiffness: 340, damping: 30, mass: 0.95 },
    delete: { type: "easeOut", property: "opacity", duration: 100 },
  });
}
