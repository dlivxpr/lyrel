/**
 * CI checks ring overview and lazy-loaded disclosure rows for [`ChangeRequestPanel`].
 */
import { Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import {
  Badge,
  Button,
  Collapsible,
  Icon,
  Spinner,
  Surface,
} from "../ui";
import { getCheckTraitMeta } from "./brand_registry";
import { ChecksRing, summarizeChecks } from "./ChecksRing";
import type { ForgeCheckDetailsView, ForgeCiCheckView } from "./response_normalizer";
import { getCiCheckVisual } from "./view_registry";

export interface ChecksDisclosureSectionProps {
  /** Ordered CI checks reported for the active **Change request**. */
  readonly checks: readonly ForgeCiCheckView[];
  /** Expanded state map keyed by stable check key. */
  readonly expandedChecks: () => Readonly<Record<string, boolean>>;
  /** Lazy-fetched detail payloads keyed by stable check key. */
  readonly checkDetailsByKey: () => Readonly<Record<string, ForgeCheckDetailsView>>;
  /** In-flight detail loading flags keyed by stable check key. */
  readonly checkLoadingByKey: () => Readonly<Record<string, boolean>>;
  /** Detail fetch errors keyed by stable check key. */
  readonly checkErrorByKey: () => Readonly<Record<string, string>>;
  /** Called when a check disclosure is toggled open or closed. */
  readonly onToggleCheck: (check: ForgeCiCheckView, index: number, nextOpen: boolean) => void;
  /** Optional reduced-motion override for previews and tests. */
  readonly reducedMotion?: boolean;
}

function safeKey(value: string): string {
  return value.replace(/[^a-zA-Z0-9_-]+/g, "_");
}

export function forgeCheckKeyOf(check: ForgeCiCheckView, index: number): string {
  return check.checkId || `${check.name}_${index}`;
}

function formatCheckStateLabel(state: string): string {
  const norm = state.toLowerCase();
  if (norm === "success") return t("forgePanel.checks.stateSuccess");
  if (norm === "failure" || norm === "error") return t("forgePanel.checks.stateFailure");
  if (norm === "cancelled" || norm === "canceled") return t("forgePanel.checks.stateCancelled");
  if (norm === "skipped") return t("forgePanel.checks.stateSkipped");
  if (norm === "neutral") return t("forgePanel.checks.stateNeutral");
  return t("forgePanel.checks.statePending");
}

function resolveTraitLabel(rawTrait: string): string {
  const meta = getCheckTraitMeta(rawTrait);
  if (meta.labelKey === "forgePanel.traits.manual") return t("forgePanel.traits.manual");
  if (meta.labelKey === "forgePanel.traits.actionRequired") return t("forgePanel.traits.actionRequired");
  if (meta.labelKey === "forgePanel.traits.warning") return t("forgePanel.traits.warning");
  return meta.fallbackLabel;
}

/**
 * Renders the CI checks summary header (`ChecksRing` + breakdown badges) and
 * per-check expandable disclosure rows with lazy detail loading.
 */
export function ChecksDisclosureSection(props: ChecksDisclosureSectionProps): JSX.Element {
  const renderCheckRow = (check: ForgeCiCheckView, index: number): JSX.Element => {
    const key = forgeCheckKeyOf(check, index);
    const idSlug = safeKey(key);
    const visual = getCiCheckVisual(check.state);
    const isExpanded = () => Boolean(props.expandedChecks()[key]);
    const isLoading = () => Boolean(props.checkLoadingByKey()[key]);
    const detail = () => props.checkDetailsByKey()[key] ?? null;
    const err = () => props.checkErrorByKey()[key] ?? null;

    return (
      <Collapsible
        testID={`forge-check-item-${idSlug}`}
        open={isExpanded()}
        reducedMotion={props.reducedMotion}
        onOpenChange={({ open }) => props.onToggleCheck(check, index, open)}
        content={
          <View testID={`forge-check-details-${idSlug}`} class="gap-1.5">
            {() => {
              if (isLoading()) {
                return (
                  <View class="flex-row items-center gap-2 py-1">
                    <Spinner size="sm" />
                    <Text class="text-xs text-muted-foreground">
                      {t("forgePanel.checks.loading")}
                    </Text>
                  </View>
                );
              }
              const errText = err();
              if (errText) {
                return (
                  <View class="rounded-sm bg-destructive/10 px-2 py-1.5">
                    <Text class="text-xs text-destructive">
                      {t("forgePanel.checks.loadError", { error: errText })}
                    </Text>
                  </View>
                );
              }
              const d = detail();
              if (!d) {
                return (
                  <Text class="text-xs text-muted-foreground">
                    {t("forgePanel.checks.noDetails")}
                  </Text>
                );
              }
              return (
                <View class="gap-1">
                  {d.title ? (
                    <Text class="text-xs font-semibold text-foreground">{d.title}</Text>
                  ) : null}
                  {d.status ? (
                    <Text class="text-xs text-muted-foreground">
                      {t("forgePanel.checks.statusLabel", { value: d.status })}
                    </Text>
                  ) : null}
                  {d.conclusion ? (
                    <Text class="text-xs text-muted-foreground">
                      {t("forgePanel.checks.conclusionLabel", { value: d.conclusion })}
                    </Text>
                  ) : null}
                  {d.summary ? (
                    <Text class="text-xs text-foreground">{d.summary}</Text>
                  ) : null}
                  {d.rawText ? (
                    <View class="rounded-sm border border-border bg-muted p-2">
                      <Text class="font-mono text-xs text-foreground">{d.rawText}</Text>
                    </View>
                  ) : null}
                  {d.traits.length > 0 ? (
                    <View class="flex-row flex-wrap gap-1 pt-0.5">
                      {d.traits.map((tr) => {
                        const meta = getCheckTraitMeta(tr);
                        return (
                          <Badge variant={meta.badgeVariant} size="sm">
                            {resolveTraitLabel(tr)}
                          </Badge>
                        );
                      })}
                    </View>
                  ) : null}
                </View>
              );
            }}
          </View>
        }
      >
        <View class="flex-row flex-wrap items-center justify-between gap-2 px-3 py-2">
          <View class="min-w-0 flex-1 flex-row flex-wrap items-center gap-1.5">
            <Icon name={visual.iconName} size="sm" tone={visual.iconTone} />
            <Text class="text-xs font-medium text-foreground">{check.name}</Text>
            <Badge variant={visual.badgeVariant} size="sm">
              {formatCheckStateLabel(check.state)}
            </Badge>
            {check.traits.map((tr) => {
              const meta = getCheckTraitMeta(tr);
              return (
                <Badge
                  testID={`forge-check-trait-${idSlug}-${safeKey(tr)}`}
                  variant={meta.badgeVariant}
                  size="sm"
                >
                  {resolveTraitLabel(tr)}
                </Badge>
              );
            })}
          </View>
          <Button
            testID={`forge-check-toggle-${idSlug}`}
            variant="ghost"
            size="sm"
            accessibilityLabel={`${isExpanded() ? t("forgePanel.checks.collapse") : t("forgePanel.checks.expand")} ${check.name}`}
            onPress={() => props.onToggleCheck(check, index, !isExpanded())}
          >
            {isExpanded() ? t("forgePanel.checks.collapse") : t("forgePanel.checks.expand")}
          </Button>
        </View>
      </Collapsible>
    );
  };

  return (
    <Surface testID="forge-checks-section" variant="card" class="gap-2 border border-border-accent bg-surface-1 p-3">
      <View class="flex-row items-center justify-between gap-2">
        <View class="flex-row items-center gap-2">
          <ChecksRing
            testID="forge-checks-ring"
            checks={props.checks}
            size={20}
            reducedMotion={props.reducedMotion}
          />
          <View class="gap-0.5">
            <Text role="header" class="text-xs font-semibold text-foreground">
              {t("forgePanel.checks.heading")}
            </Text>
            <Text testID="forge-checks-headline" class="text-xs text-muted-foreground">
              {(() => {
                const summary = summarizeChecks(props.checks);
                return t(`workspace.git.pr.checksOverview.headline.${summary.headline}`);
              })()}
            </Text>
          </View>
        </View>
        <Badge variant="outline" size="sm">
          {t("forgePanel.checks.count", { count: props.checks.length })}
        </Badge>
      </View>
      {(() => {
        const summary = summarizeChecks(props.checks);
        if (summary.parts.length === 0) return null;
        return (
          <View testID="forge-checks-breakdown" class="flex-row flex-wrap items-center gap-1.5">
            {summary.parts.map((part) => (
              <Badge
                variant={
                  part.bucket === "failure"
                    ? "destructive"
                    : part.bucket === "success"
                      ? "success"
                      : part.bucket === "pending" ||
                          part.bucket === "warning" ||
                          part.bucket === "actionRequired"
                        ? "warning"
                        : "outline"
                }
                size="sm"
              >
                {t(`workspace.git.pr.checksOverview.count.${part.bucket}`, {
                  count: part.count,
                })}
              </Badge>
            ))}
          </View>
        );
      })()}
      {props.checks.length === 0 ? (
        <Text class="text-xs text-muted-foreground">
          {t("forgePanel.checks.empty")}
        </Text>
      ) : (
        <View class="gap-1.5">
          {props.checks.map((c, idx) => renderCheckRow(c, idx))}
        </View>
      )}
    </Surface>
  );
}
