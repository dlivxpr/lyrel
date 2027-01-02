import { expect, test } from "nsh/test";
import {
  IDENTITY_COLOR_IDS,
  identityForeground,
  identityTint,
  withIdentityAlpha,
} from "./identity-colors";
import {
  buildNshThemeForPreset,
  contrastRatio,
  deriveBorderFocus,
  deriveBorderLadder,
  deriveNeutralFills,
  deriveOklch,
  deriveSidebarStateText,
  deriveSurfaceStates,
  deriveTertiaryText,
  isPresetThemeId,
  PRESET_THEME_OPTIONS,
  type PresetThemeId,
} from "./themes";

const EXPECTED_PRESETS: PresetThemeId[] = [
  "system",
  "light",
  "dark",
  "zinc",
  "midnight",
  "claude",
  "ghostty",
  "nikus",
  "pureBlack",
];

test("PRESET_THEME_OPTIONS exposes all 9 theme presets with valid NSH token tables", () => {
  expect(PRESET_THEME_OPTIONS.map((o) => o.id)).toEqual(EXPECTED_PRESETS);

  for (const id of EXPECTED_PRESETS) {
    expect(isPresetThemeId(id)).toBe(true);
    const theme = buildNshThemeForPreset(id);
    const light = theme.cssVars?.light as Record<string, string | number>;
    const dark = theme.cssVars?.dark as Record<string, string | number>;
    expect(light.background).toBe("#ffffff");
    expect(typeof dark.background).toBe("string");
    expect(typeof dark.sidebar).toBe("string");
    expect(typeof dark["brand-accent"]).toBe("string");
    expect(typeof dark["status-dot-success"]).toBe("string");
    expect(typeof light["identity-violet"]).toBe("string");
    expect(typeof dark["identity-violet-foreground-dark"]).toBe("string");
  }

  const system = buildNshThemeForPreset("system");
  const systemDark = system.cssVars?.dark as Record<string, string | number>;
  const darkPreset = buildNshThemeForPreset("dark").cssVars?.dark as Record<string, string | number>;
  const pureBlackDark = buildNshThemeForPreset("pureBlack").cssVars?.dark as Record<string, string | number>;
  const nikus = buildNshThemeForPreset("nikus").cssVars?.dark as Record<string, string | number>;
  const light = system.cssVars?.light as Record<string, string | number>;
  expect(systemDark.background).toBe("#000000");
  expect(darkPreset.background).toBe("#181b1a");
  expect(pureBlackDark.background).toBe("#000000");
  expect(light.primary).toBe("#c44d34");
  expect(contrastRatio(String(light.primary), String(light["primary-foreground"]))).toBeGreaterThanOrEqual(4.5);
  expect(contrastRatio(String(systemDark["brand-accent-bright"]), String(systemDark.background))).toBeGreaterThanOrEqual(4.5);
  expect(contrastRatio(String(darkPreset["brand-accent-bright"]), String(darkPreset.background))).toBeGreaterThanOrEqual(4.5);
  expect(light["surface-hover"]).not.toBe("#ffffff");
  expect(darkPreset["surface-4"]).toBe("#595b5b");
  expect(systemDark["surface-4"]).toBe("#454545");
  expect(systemDark["border-accent"]).toBeDefined();
  expect(systemDark["border-focus"]).toBeDefined();
  expect(systemDark["surface-sidebar-selected"]).toBeDefined();
  expect(systemDark["status-success-tint"]).toBeDefined();
  expect(systemDark["status-dot-merged"]).toBeDefined();
  expect(nikus.sidebar).toBe("#222222");
  expect(PRESET_THEME_OPTIONS[0].preview.canvas).toBe("#000000");
});

test("derives visible WCAG contrast-ratio border and surface ladders on pure black and white", () => {
  expect(deriveOklch("#000000", 1.09)).not.toBe("#000000");
  expect(deriveOklch("#ffffff", 1.12)).not.toBe("#ffffff");
  const border = deriveBorderLadder("#181b1a", true);
  expect(border.border).not.toBe("#181b1a");
  expect(border.borderAccent).not.toBe(border.border);
  expect(border.borderFocus).not.toBe(border.borderAccent);
  const lightBorder = deriveBorderLadder("#ffffff", false);
  expect(lightBorder.border).toContain("rgba(");
  const states = deriveSurfaceStates("#181b1a", "#141716", true);
  expect(states.surfaceSelected).not.toBe(states.surfaceHover);
  const fills = deriveNeutralFills("#181b1a", "#fafafa", true);
  expect(fills.surface3).not.toBe("#181b1a");
  expect(fills.surface4).not.toBe(fills.surface3);
  const tertiary = deriveTertiaryText("#a1a5a4", "#181b1a");
  expect(tertiary).not.toBe("#181b1a");
  expect(deriveSidebarStateText(tertiary, "#141716", "#fafafa")).toBeDefined();
  expect(deriveBorderFocus("#303030", "#fafafa", "#0a0a0a", "#181818")).not.toBe("#303030");
});


test("rejects unknown theme preset ids", () => {
  expect(isPresetThemeId("nonexistent")).toBe(false);
  expect(isPresetThemeId(null)).toBe(false);
});

test("identityTint produces distinct translucent tint from identityForeground across all color formats", () => {
  for (const id of IDENTITY_COLOR_IDS) {
    for (const scheme of ["light", "dark"] as const) {
      const fg = identityForeground(id, scheme);
      const tint = identityTint(id, scheme);
      expect(tint).not.toBe(fg);
      const expectedAlpha = scheme === "light" ? "1f" : "29";
      expect(tint.toLowerCase().endsWith(expectedAlpha)).toBe(true);
    }
  }

  expect(withIdentityAlpha("#6d49b5ff", "1f")).toBe("#6d49b51f");
  expect(withIdentityAlpha("#abc", "29")).toBe("#aabbcc29");
  expect(withIdentityAlpha("rgb(109, 73, 181)", "1f")).toBe("#6d49b51f");
  expect(withIdentityAlpha("rgba(109, 73, 181, 1)", "29")).toBe("#6d49b529");
  expect(withIdentityAlpha("hsl(260, 42%, 50%)", "1f")).toBe("hsla(260, 42%, 50%, 0.122)");
  expect(withIdentityAlpha("var(--identity-violet)", "1f", "#6d49b5")).toBe("#6d49b51f");
});
