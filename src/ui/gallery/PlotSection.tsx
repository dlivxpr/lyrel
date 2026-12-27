import { signal, Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import { Button } from "../controls";
import { Surface } from "../data";
import {
  QuotaBarChart,
  QuotaGauge,
  UsageDistributionChart,
  type QuotaBarItem,
  type UsageDistributionVariant,
  type UsageSeries,
} from "../plot";

type PlotShowcaseState = "typical" | "warning" | "empty";

/**
 * Interactive showcase of the shared `src/ui/plot` semantic chart wrappers
 * (`QuotaBarChart`, `QuotaGauge`, `UsageDistributionChart`) across typical,
 * high-usage warning, and empty states in both light and dark modes.
 */
export function PlotSection(): JSX.Element {
  const state = signal<PlotShowcaseState>("typical");
  const orientation = signal<"horizontal" | "vertical">("horizontal");
  const variant = signal<UsageDistributionVariant>("area");
  const hoveredLabel = signal<string | null>(null);

  const quotaItems = (): QuotaBarItem[] => {
    if (state() === "empty") return [];
    if (state() === "warning") {
      return [
        {
          id: "w-5h",
          label: t("gallery.plotGallery.window5h"),
          used: 96,
          limit: 100,
          valueLabel: "96%",
          detail: t("gallery.plotGallery.gaugeCriticalHint"),
        },
        {
          id: "w-daily",
          label: t("gallery.plotGallery.windowDaily"),
          used: 84,
          limit: 100,
          valueLabel: "84%",
          detail: t("gallery.plotGallery.gaugeWarningHint"),
        },
        {
          id: "w-weekly",
          label: t("gallery.plotGallery.windowWeekly"),
          used: 72,
          limit: 100,
          valueLabel: "72%",
          detail: t("gallery.plotGallery.gaugeRemainingHint"),
        },
        {
          id: "w-monthly",
          label: t("gallery.plotGallery.windowMonthly"),
          used: 89,
          limit: 100,
          valueLabel: "89%",
          detail: t("gallery.plotGallery.gaugeWarningHint"),
        },
      ];
    }
    return [
      {
        id: "w-5h",
        label: t("gallery.plotGallery.window5h"),
        used: 34,
        limit: 100,
        valueLabel: "34%",
        detail: t("gallery.plotGallery.gaugeRemainingHint"),
      },
      {
        id: "w-daily",
        label: t("gallery.plotGallery.windowDaily"),
        used: 48,
        limit: 100,
        valueLabel: "48%",
      },
      {
        id: "w-weekly",
        label: t("gallery.plotGallery.windowWeekly"),
        used: 56,
        limit: 100,
        valueLabel: "56%",
      },
      {
        id: "w-monthly",
        label: t("gallery.plotGallery.windowMonthly"),
        used: 41,
        limit: 100,
        valueLabel: "41%",
      },
    ];
  };

  const distributionSeries = (): UsageSeries[] => {
    if (state() === "empty") return [];
    const labels = [
      t("gallery.plotGallery.pointMon"),
      t("gallery.plotGallery.pointTue"),
      t("gallery.plotGallery.pointWed"),
      t("gallery.plotGallery.pointThu"),
      t("gallery.plotGallery.pointFri"),
      t("gallery.plotGallery.pointSat"),
      t("gallery.plotGallery.pointSun"),
    ];
    const isWarn = state() === "warning";
    const claudeValues = isWarn ? [62, 74, 81, 86, 91, 94, 97] : [22, 35, 29, 44, 38, 31, 49];
    const codexValues = isWarn ? [48, 56, 65, 72, 79, 85, 88] : [16, 21, 27, 25, 34, 28, 36];
    const copilotValues = isWarn ? [31, 38, 44, 52, 58, 63, 69] : [10, 14, 18, 16, 22, 19, 24];

    return [
      {
        id: "claude",
        label: t("gallery.plotGallery.seriesClaude"),
        points: labels.map((label, idx) => ({
          label,
          value: claudeValues[idx] ?? 0,
          valueLabel: `${claudeValues[idx] ?? 0}%`,
        })),
      },
      {
        id: "codex",
        label: t("gallery.plotGallery.seriesCodex"),
        points: labels.map((label, idx) => ({
          label,
          value: codexValues[idx] ?? 0,
          valueLabel: `${codexValues[idx] ?? 0}%`,
        })),
      },
      {
        id: "copilot",
        label: t("gallery.plotGallery.seriesCopilot"),
        points: labels.map((label, idx) => ({
          label,
          value: copilotValues[idx] ?? 0,
          valueLabel: `${copilotValues[idx] ?? 0}%`,
        })),
      },
    ];
  };

  return (
    <View testID="gallery-plot-section" class="gap-3">
      <Text role="header" class="text-sm font-semibold text-foreground">
        {t("gallery.sections.plot")}
      </Text>

      <Surface bordered padded class="gap-3">
        <View class="flex-row flex-wrap items-center justify-between gap-2">
          <Text class="text-xs font-medium text-muted-foreground">
            {t("gallery.plotGallery.heading")}
          </Text>
          <View class="flex-row flex-wrap items-center gap-1.5">
            <Button
              testID="gallery-plot-state-typical"
              size="sm"
              variant="secondary"
              selected={state() === "typical"}
              onPress={() => state.set("typical")}
            >
              {t("gallery.plotGallery.stateTypical")}
            </Button>
            <Button
              testID="gallery-plot-state-warning"
              size="sm"
              variant="secondary"
              selected={state() === "warning"}
              onPress={() => state.set("warning")}
            >
              {t("gallery.plotGallery.stateWarning")}
            </Button>
            <Button
              testID="gallery-plot-state-empty"
              size="sm"
              variant="secondary"
              selected={state() === "empty"}
              onPress={() => state.set("empty")}
            >
              {t("gallery.plotGallery.stateEmpty")}
            </Button>
          </View>
        </View>

        <View class="gap-2">
          <View class="flex-row flex-wrap items-center justify-between gap-2">
            <Text class="text-xs font-medium text-muted-foreground">
              {t("gallery.plotGallery.quotaHeading")}
            </Text>
            <View class="flex-row items-center gap-1.5">
              <Button
                testID="gallery-plot-orientation-horizontal"
                size="sm"
                variant="outline"
                selected={orientation() === "horizontal"}
                onPress={() => orientation.set("horizontal")}
              >
                {t("gallery.plotGallery.orientationHorizontal")}
              </Button>
              <Button
                testID="gallery-plot-orientation-vertical"
                size="sm"
                variant="outline"
                selected={orientation() === "vertical"}
                onPress={() => orientation.set("vertical")}
              >
                {t("gallery.plotGallery.orientationVertical")}
              </Button>
            </View>
          </View>

          <QuotaBarChart
            testID="gallery-plot-quota-bars"
            items={quotaItems()}
            orientation={orientation()}
            emptyTitle={t("gallery.plotGallery.emptyTitle")}
            emptyDescription={t("gallery.plotGallery.emptyDescription")}
          />
        </View>

        <View class="gap-2 border-t border-border pt-3">
          <Text class="text-xs font-medium text-muted-foreground">
            {t("gallery.plotGallery.gaugeHeading")}
          </Text>
          <View class="flex-row flex-wrap items-start justify-around gap-4 py-1">
            <QuotaGauge
              testID="gallery-plot-gauge-primary"
              label={t("gallery.plotGallery.gaugePrimaryLabel")}
              value={state() === "warning" ? 86 : 38}
              max={100}
              empty={state() === "empty"}
              subtitle={
                state() === "warning"
                  ? t("gallery.plotGallery.gaugeWarningHint")
                  : state() === "empty"
                    ? undefined
                    : t("gallery.plotGallery.gaugeRemainingHint")
              }
            />
            <QuotaGauge
              testID="gallery-plot-gauge-secondary"
              label={t("gallery.plotGallery.gaugeSecondaryLabel")}
              value={state() === "warning" ? 97 : 62}
              max={100}
              empty={state() === "empty"}
              subtitle={
                state() === "warning"
                  ? t("gallery.plotGallery.gaugeCriticalHint")
                  : state() === "empty"
                    ? undefined
                    : t("gallery.plotGallery.gaugeRemainingHint")
              }
            />
          </View>
        </View>

        <View class="gap-2 border-t border-border pt-3">
          <View class="flex-row flex-wrap items-center justify-between gap-2">
            <Text class="text-xs font-medium text-muted-foreground">
              {t("gallery.plotGallery.distributionHeading")}
            </Text>
            <View class="flex-row items-center gap-1.5">
              <Button
                testID="gallery-plot-variant-area"
                size="sm"
                variant="outline"
                selected={variant() === "area"}
                onPress={() => variant.set("area")}
              >
                {t("gallery.plotGallery.seriesArea")}
              </Button>
              <Button
                testID="gallery-plot-variant-line"
                size="sm"
                variant="outline"
                selected={variant() === "line"}
                onPress={() => variant.set("line")}
              >
                {t("gallery.plotGallery.seriesLine")}
              </Button>
              <Button
                testID="gallery-plot-variant-bar"
                size="sm"
                variant="outline"
                selected={variant() === "bar"}
                onPress={() => variant.set("bar")}
              >
                {t("gallery.plotGallery.seriesBar")}
              </Button>
            </View>
          </View>

          <UsageDistributionChart
            testID="gallery-plot-distribution"
            series={distributionSeries()}
            variant={variant()}
            formatValue={(v) => `${Math.round(v)}%`}
            emptyTitle={t("gallery.plotGallery.emptyTitle")}
            emptyDescription={t("gallery.plotGallery.emptyDescription")}
            onHoverPointChange={({ label }) => hoveredLabel.set(label)}
          />

          <Text class="text-xs text-muted-foreground tabular-nums">
            {t("gallery.plotGallery.activeHover", {
              label: hoveredLabel() ?? t("gallery.plotGallery.noHover"),
            })}
          </Text>
        </View>
      </Surface>
    </View>
  );
}
