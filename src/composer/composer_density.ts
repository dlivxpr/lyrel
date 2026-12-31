/** Five-step response density used by the Composer controls and track rows. */
export type ComposerResponseDensity =
  | "full"
  | "condensed"
  | "tight"
  | "compact"
  | "iconOnly";

export interface ComposerDensityProjection {
  readonly density: ComposerResponseDensity;
  readonly showLabels: boolean;
  readonly showSecondaryLabels: boolean;
  readonly rowHeight: number;
  readonly iconSize: "sm" | "md";
}

const DENSITY_ORDER: readonly ComposerResponseDensity[] = [
  "full",
  "condensed",
  "tight",
  "compact",
  "iconOnly",
];

/**
 * Resolves the response density from available width. The 12px hysteresis keeps
 * controls from flipping between adjacent projections while a window is being
 * resized.
 */
export function resolveComposerDensity(
  width: number,
  previous: ComposerResponseDensity = "full",
): ComposerResponseDensity {
  const safeWidth = Number.isFinite(width) && width > 0 ? width : 1280;
  const thresholds: readonly [number, ComposerResponseDensity][] = [
    [860, "full"],
    [700, "condensed"],
    [560, "tight"],
    [420, "compact"],
    [0, "iconOnly"],
  ];
  const currentIndex = DENSITY_ORDER.indexOf(previous);
  for (const [threshold, density] of thresholds) {
    const index = DENSITY_ORDER.indexOf(density);
    const hysteresis = index < currentIndex ? 12 : 0;
    if (safeWidth >= threshold + hysteresis) return density;
  }
  return "iconOnly";
}

/** Projects density into stable layout values consumed by the Composer toolbar. */
export function projectComposerDensity(
  density: ComposerResponseDensity,
): ComposerDensityProjection {
  switch (density) {
    case "full":
      return { density, showLabels: true, showSecondaryLabels: true, rowHeight: 36, iconSize: "md" };
    case "condensed":
      return { density, showLabels: true, showSecondaryLabels: false, rowHeight: 32, iconSize: "sm" };
    case "tight":
      return { density, showLabels: true, showSecondaryLabels: false, rowHeight: 28, iconSize: "sm" };
    case "compact":
      return { density, showLabels: false, showSecondaryLabels: false, rowHeight: 28, iconSize: "sm" };
    case "iconOnly":
      return { density, showLabels: false, showSecondaryLabels: false, rowHeight: 24, iconSize: "sm" };
  }
}

export interface ComposerControlPresentation {
  readonly showCarets: boolean;
  readonly showThinkingLabel: boolean;
  readonly showModeLabel: boolean;
  readonly aggregateFeatures: boolean;
  /** Thinking, mode, and feature controls fold into the compact controls drawer/sheet. */
  readonly foldControls: boolean;
  readonly showModelLabel: boolean;
}

const CONTROL_PRESENTATIONS: Record<ComposerResponseDensity, ComposerControlPresentation> = {
  full: {
    showCarets: true,
    showThinkingLabel: true,
    showModeLabel: true,
    aggregateFeatures: false,
    foldControls: false,
    showModelLabel: true,
  },
  condensed: {
    showCarets: false,
    showThinkingLabel: false,
    showModeLabel: true,
    aggregateFeatures: true,
    foldControls: false,
    showModelLabel: true,
  },
  tight: {
    showCarets: false,
    showThinkingLabel: false,
    showModeLabel: false,
    aggregateFeatures: true,
    foldControls: false,
    showModelLabel: true,
  },
  compact: {
    showCarets: false,
    showThinkingLabel: true,
    showModeLabel: false,
    aggregateFeatures: true,
    foldControls: true,
    showModelLabel: true,
  },
  iconOnly: {
    showCarets: false,
    showThinkingLabel: false,
    showModeLabel: false,
    aggregateFeatures: true,
    foldControls: true,
    showModelLabel: false,
  },
};

/** Projects the 5-level Paseo density into fine-grained AgentControls visibility flags. */
export function projectComposerControlPresentation(
  density: ComposerResponseDensity,
): ComposerControlPresentation {
  return CONTROL_PRESENTATIONS[density];
}

/** Returns the adjacent density in the requested direction. */
export function stepComposerDensity(
  density: ComposerResponseDensity,
  direction: "in" | "out",
): ComposerResponseDensity {
  const index = DENSITY_ORDER.indexOf(density);
  const delta = direction === "in" ? 1 : -1;
  return DENSITY_ORDER[Math.max(0, Math.min(DENSITY_ORDER.length - 1, index + delta))];
}
