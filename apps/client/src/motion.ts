import { LayoutAnimation, reduceMotion, type MotionSpec, type MotionSpring, type ViewStyle } from "nsh";

/**
 * 统一的弹簧物理参数（ζ ≈ 0.63–0.84）：
 * 相比线性 easeOut，弹簧保留物理惯性与微弱回弹，让交互轻快、灵动、不拖沓。
 */
export const springs = {
  /** 按钮、标签、胶囊、浮层菜单：干脆利落 */
  snappy: { stiffness: 460, damping: 32, mass: 0.9 } satisfies MotionSpring,
  /** 图标、复制确认、角标、主题切换：轻微弹跳，富有趣味 */
  bouncy: { stiffness: 420, damping: 24, mass: 0.85 } satisfies MotionSpring,
  /** 面板、侧栏、抽屉、弹窗、终端画面：丝滑克制 */
  gentle: { stiffness: 320, damping: 29, mass: 1 } satisfies MotionSpring,
  /** 主机卡片、列表项、提示条：轻盈上浮 */
  card: { stiffness: 380, damping: 30, mass: 0.9 } satisfies MotionSpring,
} as const;

export const springCss = {
  snappy: "spring(460, 32, 0.9)",
  bouncy: "spring(420, 24, 0.85)",
  gentle: "spring(320, 29, 1)",
  card: "spring(380, 30, 0.9)",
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
      duration: 210,
      create: { type: "spring", property: "opacity", stiffness: 400, damping: 32, mass: 0.9 },
      update: { type: "spring", stiffness: 400, damping: 32, mass: 0.9 },
      delete: { type: "easeOut", property: "opacity", duration: 100 },
    });
    return;
  }
  LayoutAnimation.configureNext({
    duration: 240,
    create: { type: "spring", property: "opacity", stiffness: 350, damping: 31, mass: 1 },
    update: { type: "spring", stiffness: 330, damping: 30, mass: 1 },
    delete: { type: "easeOut", property: "opacity", duration: 110 },
  });
}
