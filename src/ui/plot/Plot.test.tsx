import { expect, open, test } from "nsh/test";
import {
  buildPlotAxisLabelClass,
  buildPlotAxisLineClass,
  buildPlotColorPalette,
  buildPlotCrossLineClass,
  buildPlotGridClass,
  buildPlotHoverDotClass,
  buildPlotMotion,
  buildPlotTooltipClass,
  PLOT_SERIES_TOKENS,
  resolvePlotSeriesClass,
  resolveUsageRatioTone,
} from "./styles";

const RAW_COLOR_RE = /#[0-9a-fA-F]{3,8}\b|rgba?\(|hsla?\(|oklch\(/;
const PALETTE_CLASS_RE =
  /\b(?:bg|text|border|ring|fill|stroke)-(?:red|green|blue|yellow|amber|emerald|rose|zinc|slate|gray|neutral|stone|indigo|violet|purple|pink|cyan|teal|orange|lime|sky|fuchsia)-\d+/;

test("plot semantic style builders emit only theme tokens and honor reduced motion", () => {
  expect(PLOT_SERIES_TOKENS).toEqual(["chart-1", "chart-2", "chart-3", "chart-4", "chart-5"]);

  const classSamples = [
    buildPlotAxisLabelClass(),
    buildPlotAxisLineClass(),
    buildPlotGridClass(),
    buildPlotCrossLineClass(),
    buildPlotHoverDotClass(),
    buildPlotTooltipClass(),
    resolvePlotSeriesClass("chart-1", "fill"),
    resolvePlotSeriesClass("chart-2", "stroke"),
    resolvePlotSeriesClass("warning", "fill"),
    resolvePlotSeriesClass("destructive", "fill"),
    resolvePlotSeriesClass("muted-foreground", "stroke"),
    resolvePlotSeriesClass("border", "stroke"),
  ];

  for (const sample of classSamples) {
    expect(sample.length).toBeGreaterThan(0);
    expect(RAW_COLOR_RE.test(sample)).toBe(false);
    expect(PALETTE_CLASS_RE.test(sample)).toBe(false);
  }

  expect(buildPlotAxisLabelClass()).toContain("text-muted-foreground");
  expect(buildPlotAxisLineClass()).toContain("bg-border");
  expect(buildPlotGridClass()).toContain("stroke-border");
  expect(resolvePlotSeriesClass("warning", "fill")).toContain("fill-warning");
  expect(resolvePlotSeriesClass("destructive", "fill")).toContain("fill-destructive");

  expect(buildPlotMotion(true)).toBeNull();
  const activeMotion = buildPlotMotion(false);
  expect(activeMotion).not.toBeNull();
  expect(activeMotion?.appear?.duration).toBeGreaterThan(0);
  expect(activeMotion?.pointer?.stiffness).toBe(400);

  const palette = buildPlotColorPalette();
  expect(palette.length).toBe(5);
});

test("resolveUsageRatioTone maps normal, warning, and critical thresholds deterministically", () => {
  expect(resolveUsageRatioTone(0)).toBe("default");
  expect(resolveUsageRatioTone(0.79)).toBe("default");
  expect(resolveUsageRatioTone(0.8)).toBe("warning");
  expect(resolveUsageRatioTone(0.94)).toBe("warning");
  expect(resolveUsageRatioTone(0.95)).toBe("critical");
  expect(resolveUsageRatioTone(1.25)).toBe("critical");
  expect(resolveUsageRatioTone(Number.NaN)).toBe("default");
  expect(resolveUsageRatioTone(0.65, 0.6, 0.85)).toBe("warning");
  expect(resolveUsageRatioTone(0.85, 0.6, 0.85)).toBe("critical");
});

test("QuotaBarChart, QuotaGauge, and UsageDistributionChart handle typical, warning, empty, orientation, variant, and reducedMotion on Desktop Windows", async () => {
  const app = await open("./PlotFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 900,
    colorScheme: "light",
    locale: "en-US",
  });

  await app.waitFor("id:fixture-quota-bars");
  await app.waitFor("id:fixture-gauge-primary");
  await app.waitFor("id:fixture-distribution");
  expect(app.texts()).toContain("42%");
  expect(app.texts()).toContain("64%");
  expect(app.texts()).toContain("Claude");
  expect(app.texts()).toContain("Codex");
  expect(app.accessibility("id:fixture-quota-bars")?.label).toBe("Quota window comparison");
  expect(app.accessibility("id:fixture-distribution")?.label).toBe("Usage trend and distribution");

  await app.press("id:btn-mode-warning");
  await app.waitFor("High usage");
  await app.waitFor("Limit reached");
  expect(app.texts()).toContain("86%");
  expect(app.texts()).toContain("97%");

  await app.press("id:btn-toggle-orientation");
  await app.waitUntil(() => app.texts().some((s) => s.includes("orientation:vertical")));

  await app.press("id:btn-variant-line");
  await app.waitUntil(() => app.texts().some((s) => s.includes("variant:line")));

  await app.press("id:btn-variant-bar");
  await app.waitUntil(() => app.texts().some((s) => s.includes("variant:bar")));

  await app.press("id:btn-toggle-reduced");
  await app.waitUntil(() => app.texts().some((s) => s.includes("reduced:true")));

  await app.press("id:btn-mode-empty");
  await app.waitFor("No quota data");
  await app.waitFor("No trend data");
  expect(app.texts()).toContain("—");
});

test("Plot wrappers render on Mobile iOS and Android viewports with dark mode and reducedMotion", async () => {
  const ios = await open("./PlotFixture.tsx", {
    platform: "ios",
    width: 390,
    height: 844,
    colorScheme: "dark",
    locale: "en-US",
    reducedMotion: true,
  });

  await ios.waitFor("id:fixture-quota-bars");
  await ios.waitFor("id:fixture-gauge-primary");
  await ios.waitFor("id:fixture-distribution");
  expect(ios.texts()).toContain("42%");

  await ios.press("id:btn-mode-empty");
  await ios.waitFor("No quota data");
  await ios.waitFor("No trend data");

  const android = await open("./PlotFixture.tsx", {
    platform: "android",
    width: 412,
    height: 915,
    colorScheme: "light",
    locale: "en-US",
  });

  await android.waitFor("id:fixture-quota-bars");
  await android.press("id:btn-mode-warning");
  await android.waitFor("High usage");
  await android.waitFor("Limit reached");
});

test("UI Gallery PlotSection showcases typical, warning, and empty states across Desktop Windows (light/dark, en/zh-CN) and Mobile iOS (dark, reducedMotion)", async () => {
  const desktop = await open("../gallery/GalleryFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 900,
    colorScheme: "light",
    locale: "en-US",
  });

  await desktop.waitFor("Charts & usage plots (nsh/base/plot)");
  await desktop.waitFor("id:gallery-plot-quota-bars");
  await desktop.waitFor("id:gallery-plot-gauge-primary");
  await desktop.waitFor("id:gallery-plot-distribution");

  await desktop.press("id:gallery-plot-state-warning");
  await desktop.waitFor("High usage");
  await desktop.waitFor("Limit reached");

  await desktop.press("role:button[Dark]");
  await desktop.press("role:button[简体中文]");
  await desktop.waitFor("语义图表与用量可视化（nsh/base/plot）");
  await desktop.waitFor("高用量");

  await desktop.press("id:gallery-plot-state-empty");
  await desktop.waitFor("暂无 Usage report");

  const mobile = await open("../gallery/GalleryFixture.tsx", {
    platform: "ios",
    width: 390,
    height: 844,
    colorScheme: "dark",
    locale: "en-US",
    reducedMotion: true,
  });

  await mobile.waitFor("id:gallery-plot-section");
  const warningBtnHeight = mobile.layout("id:gallery-plot-state-warning")?.height ?? 0;
  expect(warningBtnHeight).toBeGreaterThanOrEqual(44);
});
