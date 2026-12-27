import { mount, signal, Text, View } from "nsh";
import { Button, MotionPreferenceContext } from "../controls";
import {
  QuotaBarChart,
  QuotaGauge,
  UsageDistributionChart,
  type QuotaBarItem,
  type UsageSeries,
} from "./index";

const TYPICAL_QUOTAS: QuotaBarItem[] = [
  { id: "w-5h", label: "5h", used: 38, limit: 100, valueLabel: "38%" },
  { id: "w-daily", label: "Daily", used: 52, limit: 100, valueLabel: "52%" },
  { id: "w-weekly", label: "Weekly", used: 45, limit: 100, valueLabel: "45%" },
];

const WARNING_QUOTAS: QuotaBarItem[] = [
  { id: "w-5h", label: "5h", used: 96, limit: 100, valueLabel: "96%" },
  { id: "w-daily", label: "Daily", used: 84, limit: 100, valueLabel: "84%" },
  { id: "w-weekly", label: "Weekly", used: 62, limit: 100, valueLabel: "62%" },
];

const TYPICAL_SERIES: UsageSeries[] = [
  {
    id: "claude",
    label: "Claude",
    points: [
      { label: "Mon", value: 24 },
      { label: "Tue", value: 38 },
      { label: "Wed", value: 32 },
      { label: "Thu", value: 49 },
    ],
  },
  {
    id: "codex",
    label: "Codex",
    points: [
      { label: "Mon", value: 18 },
      { label: "Tue", value: 22 },
      { label: "Wed", value: 29 },
      { label: "Thu", value: 35 },
    ],
  },
];

function PlotFixture() {
  const mode = signal<"typical" | "warning" | "empty">("typical");
  const orientation = signal<"horizontal" | "vertical">("horizontal");
  const chartVariant = signal<"area" | "line" | "bar">("area");
  const reduced = signal(false);

  const items = () => {
    if (mode() === "empty") return [];
    return mode() === "warning" ? WARNING_QUOTAS : TYPICAL_QUOTAS;
  };

  const series = () => (mode() === "empty" ? [] : TYPICAL_SERIES);
  const gaugeValue = () => (mode() === "warning" ? 86 : 42);
  const gaugeCriticalValue = () => (mode() === "warning" ? 97 : 64);

  return (
    <MotionPreferenceContext.Provider value={reduced}>
      <View class="flex-1 gap-3 bg-background p-4">
        <View class="flex-row flex-wrap gap-2">
          <Button testID="btn-mode-typical" size="sm" onPress={() => mode.set("typical")}>
            Typical
          </Button>
          <Button testID="btn-mode-warning" size="sm" onPress={() => mode.set("warning")}>
            Warning
          </Button>
          <Button testID="btn-mode-empty" size="sm" onPress={() => mode.set("empty")}>
            Empty
          </Button>
          <Button
            testID="btn-toggle-orientation"
            size="sm"
            onPress={() =>
              orientation.update((o) => (o === "horizontal" ? "vertical" : "horizontal"))
            }
          >
            Toggle orientation
          </Button>
          <Button
            testID="btn-variant-line"
            size="sm"
            onPress={() => chartVariant.set("line")}
          >
            Line
          </Button>
          <Button
            testID="btn-variant-bar"
            size="sm"
            onPress={() => chartVariant.set("bar")}
          >
            Bar
          </Button>
          <Button
            testID="btn-toggle-reduced"
            size="sm"
            onPress={() => reduced.update((r) => !r)}
          >
            Toggle reduced
          </Button>
        </View>

        <Text testID="fixture-state">
          {`mode:${mode()} orientation:${orientation()} variant:${chartVariant()} reduced:${reduced()}`}
        </Text>

        <QuotaBarChart
          testID="fixture-quota-bars"
          items={items()}
          orientation={orientation()}
          reducedMotion={reduced()}
          emptyTitle="No quota data"
          emptyDescription="Connect a Usage source."
        />

        <View class="flex-row gap-3">
          <QuotaGauge
            testID="fixture-gauge-primary"
            label="5h window"
            value={gaugeValue()}
            max={100}
            empty={mode() === "empty"}
            reducedMotion={reduced()}
          />
          <QuotaGauge
            testID="fixture-gauge-critical"
            label="Weekly quota"
            value={gaugeCriticalValue()}
            max={100}
            empty={mode() === "empty"}
            reducedMotion={reduced()}
          />
        </View>

        <UsageDistributionChart
          testID="fixture-distribution"
          series={series()}
          variant={chartVariant()}
          reducedMotion={reduced()}
          emptyTitle="No trend data"
          emptyDescription="Refresh Usage reports."
        />
      </View>
    </MotionPreferenceContext.Provider>
  );
}

mount(() => <PlotFixture />);
