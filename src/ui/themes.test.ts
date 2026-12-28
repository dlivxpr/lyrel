import { expect, test } from "nsh/test";
import {
  buildNshThemeForPreset,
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
  }

  expect(isPaseoThemeId("nonexistent")).toBe(false);
  expect(isPaseoThemeId(null)).toBe(false);
});
