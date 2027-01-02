import { signal, Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import type { AvailableProviderDto } from "lyrel-native";
import type { ProviderCatalogSnapshot } from "../../../composer/draft_options";
import {
  Badge,
  Button,
  Input,
  SettingsCard,
  SettingsRow,
  SettingsSection,
} from "../../../ui";
import { resolveProp, type MaybeAccessor } from "./provider_display";

export interface ProviderModelsSectionProps {
  readonly providerId: string;
  readonly provider: MaybeAccessor<AvailableProviderDto | null>;
  readonly snapshot: MaybeAccessor<ProviderCatalogSnapshot | undefined>;
  readonly defaultModelId: MaybeAccessor<string | null>;
  readonly refreshing: MaybeAccessor<boolean>;
  readonly anyBusy: MaybeAccessor<boolean>;
  readonly onRefreshCatalog: () => void;
}

export function ProviderModelsSection(props: ProviderModelsSectionProps): JSX.Element {
  const modelSearch = signal("");
  const curProvider = () => resolveProp(props.provider);
  const curSnapshot = () => resolveProp(props.snapshot);
  const pid = () => props.providerId || curProvider()?.provider || "";

  return (
    <SettingsSection
      testID="provider-models-section"
      title={t("settings.providers.models.title")}
      trailing={
        <View class="flex-row items-center gap-2">
          {() => {
            const count = curSnapshot()?.models.length ?? 0;
            return count > 0 ? (
              <Text class="text-xs text-muted-foreground tabular-nums">{count}</Text>
            ) : null;
          }}
          {() => {
            const cp = curProvider();
            return cp && cp.enabled && cp.available ? (
              <Button
                testID={`provider-refresh-catalog-${pid()}`}
                variant="outline"
                size="sm"
                disabled={resolveProp(props.anyBusy)}
                loading={resolveProp(props.refreshing)}
                onPress={props.onRefreshCatalog}
              >
                {t("settingsProviders.refreshCatalog")}
              </Button>
            ) : null;
          }}
        </View>
      }
    >
      <SettingsCard>
        {() => {
          const models = curSnapshot()?.models ?? [];
          if (models.length <= 4) return null;
          return (
            <View class="border-b border-border p-3">
              <Input
                testID={`provider-models-search-${pid()}`}
                size="sm"
                value={modelSearch()}
                placeholder={t("settings.providers.models.searchPlaceholder")}
                onChange={({ value }) => modelSearch.set(value)}
              />
            </View>
          );
        }}
        {() => {
          const snap = curSnapshot();
          const models = snap?.models ?? [];
          const q = modelSearch().trim().toLowerCase();
          const filtered = q
            ? models.filter(
                (m) =>
                  m.id.toLowerCase().includes(q) ||
                  (m.label ?? "").toLowerCase().includes(q),
              )
            : models;

          if (filtered.length === 0) {
            return (
              <View class="px-4 py-3.5">
                <Text class="text-xs text-muted-foreground">
                  {q
                    ? t("settings.providers.models.noSearchMatches")
                    : snap?.status === "loading"
                      ? t("settings.providers.models.loading")
                      : t("settings.providers.models.noneDetected")}
                </Text>
              </View>
            );
          }

          const defModelId = resolveProp(props.defaultModelId);
          return filtered.slice(0, 32).map((m) => {
            const isDefault = defModelId ? m.id === defModelId : Boolean(m.isDefault);
            return (
              <SettingsRow
                label={m.label || m.id}
                hint={m.label && m.label !== m.id ? m.id : m.description ?? undefined}
                labelAccessory={
                  isDefault || m.thinkingOptions.length > 0 ? (
                    <View class="flex-row items-center gap-1">
                      {isDefault ? (
                        <Badge variant="secondary" size="sm">
                          {t("settings.providers.instance.defaultMode")}
                        </Badge>
                      ) : null}
                      {m.thinkingOptions.length > 0 ? (
                        <Badge variant="outline" size="sm">
                          {t("settings.providers.thinkingLevelCount", {
                            count: m.thinkingOptions.length,
                          })}
                        </Badge>
                      ) : null}
                    </View>
                  ) : undefined
                }
              />
            );
          });
        }}
      </SettingsCard>
    </SettingsSection>
  );
}
