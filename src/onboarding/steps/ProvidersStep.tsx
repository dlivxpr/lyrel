import { Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import {
  Badge,
  Button,
  Icon,
  Spinner,
  StatusPill,
  Surface,
  type StatusPillTone,
} from "../../ui";
import type { DetectedProviderItem } from "../detectors";

function providerTone(item: DetectedProviderItem): StatusPillTone {
  switch (item.state) {
    case "available":
      return "success";
    case "unavailable":
      return "warning";
    default:
      return "muted";
  }
}

function providerBadgeLabel(item: DetectedProviderItem): string {
  switch (item.state) {
    case "available":
      return t("onboarding.steps.providers.availableBadge");
    case "unavailable":
      return t("onboarding.steps.providers.unavailableBadge");
    default:
      return t("onboarding.steps.providers.unknownBadge");
  }
}

export interface ProvidersStepProps {
  readonly baseId: string;
  readonly loading: () => boolean;
  readonly source: () => "daemon" | "offline-catalog";
  readonly providers: () => readonly DetectedProviderItem[];
  readonly sorted: () => boolean;
  readonly expandedProviderId: () => string | null;
  readonly error: () => string | null;
  readonly onRefresh: () => void;
  readonly onToggleSort: () => void;
  readonly onToggleExpand: (id: string | null) => void;
}

export function ProvidersStep(props: ProvidersStepProps): JSX.Element {
  return (
    <View testID={`${props.baseId}-step-providers`} class="gap-3">
      <View class="flex-row flex-wrap items-start justify-between gap-2">
        <View class="min-w-0 flex-1 gap-1">
          <Text role="header" class="text-xl font-medium text-foreground">
            {t("onboarding.setup.steps.providers.title")}
          </Text>
          <Text class="text-sm text-muted-foreground">
            {t("onboarding.setup.steps.providers.description")}
          </Text>
        </View>
        <Button
          testID={`${props.baseId}-providers-refresh-btn`}
          variant="outline"
          size="sm"
          loading={props.loading()}
          disabled={props.loading()}
          onPress={props.onRefresh}
        >
          {t("onboarding.steps.providers.refreshAction")}
        </Button>
      </View>

      {() =>
        props.source() === "offline-catalog" ? (
          <Surface
            testID={`${props.baseId}-providers-offline-notice`}
            variant="muted"
            class="flex-row items-start gap-2 border border-border p-3"
          >
            <Icon name="info" size="sm" tone="info" />
            <Text class="min-w-0 flex-1 text-xs text-muted-foreground">
              {t("onboarding.steps.providers.offlineNotice")}
            </Text>
          </Surface>
        ) : null
      }

      {() => {
        const err = props.error();
        if (!err) return null;
        return (
          <Surface
            testID={`${props.baseId}-providers-error`}
            variant="muted"
            class="flex-row items-start gap-2 border border-destructive p-3"
          >
            <Icon name="alert-circle" size="sm" tone="destructive" />
            <Text class="min-w-0 flex-1 text-xs text-destructive">
              {t("onboarding.steps.providers.errorPrefix", { message: err })}
            </Text>
          </Surface>
        );
      }}

      {() => {
        if (props.loading() && props.providers().length === 0) {
          return (
            <View class="flex-row items-center gap-2 py-4">
              <Spinner size="sm" accessibilityLabel={t("onboarding.steps.providers.checking")} />
              <Text class="text-xs text-muted-foreground">
                {t("onboarding.steps.providers.checking")}
              </Text>
            </View>
          );
        }
        const list = props.providers();
        if (list.length === 0) {
          return (
            <Text class="text-xs text-muted-foreground">
              {t("onboarding.steps.providers.empty")}
            </Text>
          );
        }
        const ordered = [...list].sort((a, b) => {
          if (!props.sorted()) return 0;
          const availability = Number(b.state === "available") - Number(a.state === "available");
          return availability || a.displayName.localeCompare(b.displayName);
        });
        return (
          <View class="gap-2">
            <Button
              testID={`${props.baseId}-providers-sort-btn`}
              variant="outline"
              size="sm"
              onPress={props.onToggleSort}
            >
              {t("onboarding.steps.providers.sortAction")}
            </Button>
            {ordered.map((item) => {
              const expanded = props.expandedProviderId() === item.id;
              return (
                <Surface
                  testID={`${props.baseId}-provider-${item.id}`}
                  variant="muted"
                  class="gap-1.5 border border-border p-3"
                >
                  <View class="flex-row flex-wrap items-center justify-between gap-2">
                    <Button
                      testID={`${props.baseId}-provider-details-${item.id}`}
                      variant="ghost"
                      size="sm"
                      onPress={() => props.onToggleExpand(expanded ? null : item.id)}
                    >
                      <View class="flex-row flex-wrap items-center gap-2">
                        <Text class="text-xs font-semibold text-foreground">{item.displayName}</Text>
                        <Text class="font-mono text-xs text-muted-foreground">{item.id}</Text>
                        {item.version ? <Badge variant="outline" size="sm">{item.version}</Badge> : null}
                        <Icon name={expanded ? "chevron-down" : "chevron-right"} size="sm" tone="muted-foreground" />
                      </View>
                    </Button>
                    <View class="flex-row flex-wrap items-center gap-2">
                      <StatusPill
                        testID={`${props.baseId}-provider-status-${item.id}`}
                        size="sm"
                        dot
                        tone={providerTone(item)}
                      >
                        {providerBadgeLabel(item)}
                      </StatusPill>
                    </View>
                  </View>
                  {expanded && item.detail ? <Text class="text-xs text-muted-foreground">{item.detail}</Text> : null}
                  {item.state !== "available" ? (
                    <View class="flex-row flex-wrap items-center gap-1.5">
                      <Text class="text-xs text-muted-foreground">{t("onboarding.steps.providers.installHintLabel")}</Text>
                      <Text class="font-mono text-xs text-foreground">{item.installHint}</Text>
                    </View>
                  ) : null}
                </Surface>
              );
            })}
          </View>
        );
      }}
    </View>
  );
}
