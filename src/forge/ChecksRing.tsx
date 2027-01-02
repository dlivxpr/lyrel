import { reduceMotion, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import { Arc, Plot, type PlotColorToken } from "../ui";
import type { ForgeCiCheckView } from "./response_normalizer";

export type ChecksBucket =
  | "actionRequired"
  | "failure"
  | "pending"
  | "warning"
  | "manual"
  | "success"
  | "ignored";

export type ChecksHeadline =
  | "actionRequired"
  | "failure"
  | "pending"
  | "success"
  | "none";

export interface ChecksSummaryPart {
  readonly bucket: ChecksBucket;
  readonly count: number;
  readonly colorToken: PlotColorToken;
}

export interface ChecksSummary {
  readonly total: number;
  readonly headline: ChecksHeadline;
  readonly parts: readonly ChecksSummaryPart[];
}

const BUCKET_ORDER: readonly ChecksBucket[] = [
  "actionRequired",
  "failure",
  "pending",
  "warning",
  "manual",
  "success",
  "ignored",
];

const BUCKET_COLOR_TOKEN: Record<ChecksBucket, PlotColorToken> = {
  actionRequired: "warning",
  failure: "destructive",
  pending: "warning",
  warning: "warning",
  manual: "muted-foreground",
  success: "success",
  ignored: "muted-foreground",
};

function classifyCheck(check: ForgeCiCheckView): ChecksBucket {
  const conclusion = (check.conclusion ?? "").toLowerCase();
  const state = (check.state ?? "").toLowerCase();
  const status = (check.status ?? "").toLowerCase();
  const combined = `${conclusion} ${state} ${status}`;

  if (
    combined.includes("action_required") ||
    combined.includes("action-required") ||
    combined.includes("manual_approval") ||
    check.traits.includes("action_required") ||
    check.traits.includes("manual_approval")
  ) {
    return "actionRequired";
  }
  if (
    combined.includes("fail") ||
    combined.includes("error") ||
    combined.includes("timed_out") ||
    combined.includes("startup_failure")
  ) {
    return "failure";
  }
  if (combined.includes("warn") || combined.includes("stale")) {
    return "warning";
  }
  if (combined.includes("manual")) {
    return "manual";
  }
  if (
    combined.includes("skip") ||
    combined.includes("cancel") ||
    combined.includes("neutral") ||
    combined.includes("ignored")
  ) {
    return "ignored";
  }
  if (
    combined.includes("pending") ||
    combined.includes("queued") ||
    combined.includes("in_progress") ||
    combined.includes("running") ||
    combined.includes("waiting")
  ) {
    return "pending";
  }
  return "success";
}

/**
 * Classifies CI checks into Paseo status buckets for ring rendering and headline copy.
 */
export function summarizeChecks(checks: readonly ForgeCiCheckView[]): ChecksSummary {
  const counts: Record<ChecksBucket, number> = {
    actionRequired: 0,
    failure: 0,
    pending: 0,
    warning: 0,
    manual: 0,
    success: 0,
    ignored: 0,
  };

  for (const check of checks) {
    counts[classifyCheck(check)] += 1;
  }

  const parts: ChecksSummaryPart[] = [];
  for (const bucket of BUCKET_ORDER) {
    if (counts[bucket] > 0) {
      parts.push({
        bucket,
        count: counts[bucket],
        colorToken: BUCKET_COLOR_TOKEN[bucket],
      });
    }
  }

  let headline: ChecksHeadline = "none";
  if (checks.length > 0) {
    if (counts.actionRequired > 0) headline = "actionRequired";
    else if (counts.failure > 0) headline = "failure";
    else if (counts.pending > 0 || counts.warning > 0 || counts.manual > 0) {
      headline = "pending";
    } else headline = "success";
  }

  return {
    total: checks.length,
    headline,
    parts,
  };
}

export interface ChecksRingProps {
  /** CI checks attached to the current change request. */
  readonly checks: readonly ForgeCiCheckView[];
  /** Square diameter in points (default `20`). */
  readonly size?: number;
  /** Optional reduced-motion override for tests and previews. */
  readonly reducedMotion?: boolean;
  /** Optional stable test identifier. */
  readonly testID?: string;
}

const SINGLE_GAP_DEG = 8;
const MIN_SLICE_DEG = 18;

/**
 * Paseo-parity 20px multi-segment CI checks donut rendered natively with NSH `Plot` + `Arc`.
 */
export function ChecksRing(props: ChecksRingProps): JSX.Element {
  const size = () => props.size ?? 20;
  const reduced = () => Boolean(props.reducedMotion ?? reduceMotion());

  return (
    <View
      testID={props.testID ?? "forge-checks-ring"}
      accessibilityLabel={(() => {
        const s = summarizeChecks(props.checks);
        return t(`workspace.git.pr.checksOverview.headline.${s.headline}`);
      })()}
      class="shrink-0 items-center justify-center"
    >
      {() => {
        const summary = summarizeChecks(props.checks);
        const dim = size();
        if (summary.total === 0) {
          return (
            <Plot
              data={[{ value: 1 }]}
              interactive={false}
              reducedMotion={reduced()}
              style={{ width: dim, height: dim }}
            >
              <Arc
                startAngle={0}
                endAngle={360}
                innerRadius="68%"
                outerRadius="98%"
                class="fill-surface-3"
              />
            </Plot>
          );
        }

        const multi = summary.parts.length > 1;
        const segments: Array<{
          startAngle: number;
          endAngle: number;
          colorToken: PlotColorToken;
        }> = [];
        let cursor = -90;
        for (const part of summary.parts) {
          const rawSpan = (part.count / summary.total) * 360;
          const span = multi
            ? Math.max(rawSpan - SINGLE_GAP_DEG, MIN_SLICE_DEG)
            : 360;
          const startAngle = cursor;
          const endAngle = Math.min(startAngle + span, cursor + rawSpan);
          segments.push({
            startAngle,
            endAngle: endAngle > startAngle ? endAngle : startAngle + 4,
            colorToken: part.colorToken,
          });
          cursor += rawSpan;
        }

        return (
          <Plot
            data={[...summary.parts]}
            interactive={false}
            reducedMotion={reduced()}
            style={{ width: dim, height: dim }}
          >
            <Arc
              startAngle={0}
              endAngle={360}
              innerRadius="68%"
              outerRadius="98%"
              class="fill-surface-3"
            />
            {segments.map((seg) => (
              <Arc
                startAngle={seg.startAngle}
                endAngle={seg.endAngle}
                innerRadius="68%"
                outerRadius="98%"
                colorToken={seg.colorToken}
              />
            ))}
          </Plot>
        );
      }}
    </View>
  );
}
