import {
  LayoutAnimation,
  reduceMotion,
  type LayoutAnimationConfig,
  type MotionSpec,
  type MotionSpring,
} from "nsh";

/** Canonical duration tokens in milliseconds. */
export const motionDuration = {
  instant: 0,
  fast: 120,
  normal: 200,
  slow: 320,
} as const;

/** Canonical reduced-motion duration fallbacks in milliseconds. */
export const motionReducedDuration = {
  instant: 0,
  fast: 0,
  normal: 120,
  slow: 150,
} as const;

/** Canonical scale tokens. */
export const motionScale = {
  normal: 1,
  pressed: 0.97,
} as const;

/** Canonical entrance/travel offset tokens in points. */
export const motionOffset = {
  none: 0,
  popup: 4,
} as const;

/** Canonical easing curves aligned with NSH native transitions. */
export const motionEasing = {
  enter: [0.16, 1, 0.3, 1] as [number, number, number, number],
  exit: [0.4, 0, 1, 1] as [number, number, number, number],
  settle: [0.22, 1, 0.36, 1] as [number, number, number, number],
  move: "easeInOut" as const,
};

/**
 * Tight critically-damped spring (c / (2 * sqrt(k * m)) = 1.0).
 * Compatible with NSH 0.12.0 interruptible `MotionSpec.spring` and
 * `MotionPlayOptions.spring` (preserves velocity when interrupted).
 */
export const motionSpring = {
  snappy: {
    stiffness: 400,
    damping: 40,
    mass: 1,
  } satisfies MotionSpring,
} as const;

/** Effective motion token bundle after applying the reduced-motion policy. */
export interface ResolvedMotionTokens {
  reduced: boolean;
  duration: {
    instant: number;
    fast: number;
    normal: number;
    slow: number;
  };
  scale: {
    normal: number;
    pressed: number;
  };
  offset: {
    none: number;
    popup: number;
  };
  spring: {
    snappy: MotionSpring | null;
  };
}

/** Resolve motion tokens for the given reduced-motion flag. */
export function resolveMotionTokens(reduced: boolean): ResolvedMotionTokens {
  if (reduced) {
    return {
      reduced: true,
      duration: { ...motionReducedDuration },
      scale: {
        normal: motionScale.normal,
        pressed: motionScale.normal,
      },
      offset: {
        none: motionOffset.none,
        popup: motionOffset.none,
      },
      spring: {
        snappy: null,
      },
    };
  }
  return {
    reduced: false,
    duration: { ...motionDuration },
    scale: { ...motionScale },
    offset: { ...motionOffset },
    spring: {
      snappy: { ...motionSpring.snappy },
    },
  };
}

/**
 * Reactive accessor returning effective motion tokens based on native NSH 0.12.0
 * `reduceMotion()`. Keeps the optional `overrideReduced` parameter for explicit
 * preview overrides (such as the UI Gallery).
 */
export function currentMotionTokens(overrideReduced?: boolean): ResolvedMotionTokens {
  return resolveMotionTokens(overrideReduced ?? reduceMotion());
}

/**
 * Native `MotionSpec` for popup/menu entrances, falling back to opacity-only under
 * reduced motion. NSH 0.12.0 natively honors `reduceMotion()` on transitions and
 * interruptible springs unless `ignoreReduceMotion: true` is passed.
 */
export function popupEnterSpec(reduced: boolean): MotionSpec {
  const tokens = resolveMotionTokens(reduced);
  if (tokens.reduced) {
    return {
      duration: tokens.duration.normal,
      easing: "easeOut",
      keyframes: {
        opacity: [0, 1],
      },
    };
  }
  return {
    duration: tokens.duration.normal,
    easing: motionEasing.enter,
    keyframes: {
      opacity: [0, 1],
      translateY: [tokens.offset.popup, 0],
      scale: [tokens.scale.pressed, tokens.scale.normal],
    },
  };
}

/**
 * Native `MotionSpec` for a subtle preview pulse using only opacity/scale/offset channels.
 * NSH 0.12.0 natively honors `reduceMotion()` unless `ignoreReduceMotion: true` is passed.
 */
export function previewPulseSpec(reduced: boolean): MotionSpec {
  const tokens = resolveMotionTokens(reduced);
  if (tokens.reduced) {
    return {
      duration: tokens.duration.normal,
      easing: "easeOut",
      keyframes: {
        opacity: [0.6, 1],
      },
    };
  }
  return {
    duration: tokens.duration.slow,
    easing: motionEasing.settle,
    keyframes: {
      opacity: [0.65, 1, 1],
      translateY: [tokens.offset.popup, -1, 0],
      scale: [tokens.scale.pressed, 1, 1],
    },
  };
}

/**
 * Configure a native `LayoutAnimation` for the next commit when motion is active.
 * Under reduced motion, returns `false` without scheduling an animation so layout updates snap.
 */
export function configureMotionLayout(
  durationKey: keyof typeof motionDuration,
  reduced: boolean,
): boolean {
  if (reduced) return false;
  const duration = motionDuration[durationKey];
  const config: LayoutAnimationConfig = {
    duration,
    create: { type: "easeOut", property: "opacity", duration },
    update: { type: "bezier", bezier: motionEasing.settle, duration },
    delete: { type: "easeIn", property: "opacity", duration: Math.min(duration, motionDuration.fast) },
  };
  LayoutAnimation.configureNext(config);
  return true;
}
