import { expect, test } from "nsh/test";
import {
  buildNshThemeForPreset,
  deriveBorderLadder,
  deriveOklch,
  deriveSurfaceStates,
  isPaseoThemeId,
  PASEO_THEME_OPTIONS,
  type PaseoThemeId,
} from "./themes";

const EXPECTED_PRESETS: PaseoThemeId[] = [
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

test("PASEO_THEME_OPTIONS exposes all 9 Paseo theme presets with valid NSH token tables", () => {
  expect(PASEO_THEME_OPTIONS.map((o) => o.id)).toEqual(EXPECTED_PRESETS);

  for (const id of EXPECTED_PRESETS) {
    expect(isPaseoThemeId(id)).toBe(true);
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
  const nikus = buildNshThemeForPreset("nikus").cssVars?.dark as Record<string, string | number>;
  expect(systemDark.background).toBe("#000000");
  expect(systemDark["surface-4"]).toBeDefined();
  expect(systemDark["border-accent"]).toBeDefined();
  expect(systemDark["border-focus"]).toBeDefined();
  expect(systemDark["surface-sidebar-selected"]).toBeDefined();
  expect(systemDark["status-success-tint"]).toBeDefined();
  expect(systemDark["status-dot-merged"]).toBeDefined();
  expect(nikus.sidebar).toBe("#222222");
});

test("derives stable OKLCH border and surface ladders", () => {
  expect(deriveOklch("#000000", 1.09)).toBe("#000000");
  const border = deriveBorderLadder("#181b1a", true);
  expect(border.border).not.toBe("#181b1a");
  expect(border.borderAccent).not.toBe(border.border);
  expect(border.borderFocus).not.toBe(border.borderAccent);
  const states = deriveSurfaceStates("#181b1a", "#141716", true);
  expect(states.surfaceSelected).not.toBe(states.surfaceHover);
});


test("rejects unknown theme preset ids", () => {
  expect(isPaseoThemeId("nonexistent")).toBe(false);
  expect(isPaseoThemeId(null)).toBe(false);
});
