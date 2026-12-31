import { cleanup, effect, openUrl, signal, Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import { HostRuntime, type AvailableProviderDto, type HostApi } from "lyrel-native";
import { parseProviderSnapshots, type ProviderCatalogSnapshot } from "../../composer/draft_options";
import {
  AdaptiveModalSheet,
  Alert,
  Button,
  SegmentedControl,
  Select,
  SettingsCard,
  SettingsDetailRow,
  SettingsRow,
  SettingsSection,
  Spinner,
  Textarea,
} from "../../ui";

const METADATA_GENERATION_DOCS_URL = "https://paseo.sh/docs/metadata-generation";

type MetadataProviderRef = { provider: string; model?: string };

export interface MetadataGenerationPageProps {
  readonly hostId: string | null;
}

/**
 * Workspaces -> Metadata generation section matching Paseo
 * `paseo/packages/app/src/screens/settings/metadata-generation-page.tsx`.
 */
export function MetadataGenerationPage(props: MetadataGenerationPageProps): JSX.Element {
  const loading = signal(false);
  const saving = signal(false);
  const configuredProviders = signal<MetadataProviderRef[]>([]);
  const instructions = signal("");
  const mode = signal<"automatic" | "preferred">("automatic");
  const availableProviders = signal<AvailableProviderDto[]>([]);
  const snapshots = signal<ProviderCatalogSnapshot[]>([]);
  const instructionsOpen = signal(false);
  const instructionsDraft = signal("");
  const errorMsg = signal<string | null>(null);

  let disposed = false;
  cleanup(() => {
    disposed = true;
  });

  const loadMetadataConfig = async (hostId: string | null) => {
    if (!hostId) {
      configuredProviders.set([]);
      instructions.set("");
      mode.set("automatic");
      return;
    }
    loading.set(true);
    errorMsg.set(null);
    let api: HostApi | null = null;
    try {
      api = HostRuntime.getApi(hostId);
      const [cfgRaw, avail, snapRaw] = await Promise.all([
        api.getDaemonConfig() as Promise<{ payload?: { config?: Record<string, unknown> }; config?: Record<string, unknown> }>,
        api.listAvailableProviders().catch(() => [] as AvailableProviderDto[]),
        api.getProvidersSnapshot(null, null, null).catch(() => null),
      ]);
      if (disposed || props.hostId !== hostId) return;
      const cfg = cfgRaw?.payload?.config ?? cfgRaw?.config ?? {};
      const mg = (cfg.metadataGeneration ?? {}) as Record<string, unknown>;
      const providers = Array.isArray(mg.providers)
        ? (mg.providers as MetadataProviderRef[]).filter((p) => typeof p?.provider === "string")
        : [];
      configuredProviders.set(providers);
      mode.set(providers.length > 0 ? "preferred" : "automatic");
      instructions.set(typeof mg.instructions === "string" ? mg.instructions : "");
      availableProviders.set(avail);
      if (snapRaw) snapshots.set(parseProviderSnapshots(snapRaw));
    } catch (err) {
      if (!disposed && props.hostId === hostId) {
        errorMsg.set(err instanceof Error ? err.message : String(err));
      }
    } finally {
      api?.dispose();
      if (!disposed && props.hostId === hostId) loading.set(false);
    }
  };

  effect(() => {
    const hid = props.hostId;
    queueMicrotask(() => {
      if (!disposed) void loadMetadataConfig(hid);
    });
  });

  const patchMetadata = async (patch: Record<string, unknown>, onSuccess?: () => void) => {
    if (!props.hostId || saving()) return;
    saving.set(true);
    errorMsg.set(null);
    let api: HostApi | null = null;
    try {
      api = HostRuntime.getApi(props.hostId);
      await api.setDaemonConfig({ metadataGeneration: patch });
      onSuccess?.();
    } catch (err) {
      errorMsg.set(err instanceof Error ? err.message : String(err));
    } finally {
      api?.dispose();
      saving.set(false);
    }
  };

  const modelChoices = () => {
    const items: { value: string; title: string }[] = [];
    for (const snap of snapshots()) {
      for (const m of snap.models) {
        items.push({
          value: `${snap.provider}::${m.id}`,
          title: `${snap.provider} / ${m.label || m.id}`,
        });
      }
    }
    if (items.length === 0) {
      for (const p of availableProviders()) {
        items.push({
          value: `${p.provider}::`,
          title: p.displayName || p.provider,
        });
      }
    }
    return items;
  };

  const selectedModelValue = () => {
    const first = configuredProviders()[0];
    if (!first) return null;
    return `${first.provider}::${first.model ?? ""}`;
  };

  return (
    <SettingsSection
      testID="metadata-generation-settings"
      title={t("settings.metadataGeneration.title")}
      info={t("settings.metadataGeneration.description")}
      linkLabel={t("settings.metadataGeneration.docs")}
      onLinkPress={() => {
        void openUrl(METADATA_GENERATION_DOCS_URL).catch(() => {});
      }}
      trailing={loading() ? <Spinner size="sm" /> : undefined}
    >
      <SettingsCard>
        <SettingsRow
          label={t("settings.metadataGeneration.selection")}
          hint={
            mode() === "automatic"
              ? t("settings.metadataGeneration.automaticHint")
              : t("settings.metadataGeneration.preferredHint")
          }
          control={
            <SegmentedControl
              testID="metadata-generation-mode"
              size="sm"
              value={mode()}
              disabled={!props.hostId || saving()}
              items={[
                { value: "automatic", label: t("settings.metadataGeneration.automatic") },
                { value: "preferred", label: t("settings.metadataGeneration.preferred") },
              ]}
              onChange={({ value }) => {
                if (value === "automatic") {
                  mode.set("automatic");
                  configuredProviders.set([]);
                  void patchMetadata({ providers: [] });
                } else if (value === "preferred") {
                  mode.set("preferred");
                }
              }}
            />
          }
        />

        {() =>
          mode() === "preferred" ? (
            <SettingsRow
              label={t("settings.metadataGeneration.model")}
              hint={t("settings.metadataGeneration.modelHint")}
              control={
                <Select
                  testID="metadata-generation-model-select"
                  size="sm"
                  presentation="auto"
                  searchable
                  value={selectedModelValue()}
                  placeholder={t("settings.host.agentProfiles.chooseModelPlaceholder")}
                  disabled={!props.hostId || saving()}
                  items={modelChoices()}
                  onChange={({ value }) => {
                    if (!value) return;
                    const sep = value.indexOf("::");
                    const provider = sep >= 0 ? value.slice(0, sep) : value;
                    const model = sep >= 0 ? value.slice(sep + 2) : "";
                    const next: MetadataProviderRef[] = [
                      { provider, ...(model ? { model } : {}) },
                      ...configuredProviders().slice(1),
                    ];
                    configuredProviders.set(next);
                    void patchMetadata({ providers: next });
                  }}
                />
              }
            />
          ) : null
        }

        <SettingsDetailRow
          testID="metadata-generation-instructions-row"
          label={t("settings.metadataGeneration.instructions")}
          hint={t("settings.metadataGeneration.instructionsHint")}
          summary={instructions().trim() ? instructions().replace(/\s+/g, " ") : undefined}
          disabled={!props.hostId}
          onPress={() => {
            instructionsDraft.set(instructions());
            errorMsg.set(null);
            instructionsOpen.set(true);
          }}
        />
      </SettingsCard>

      {errorMsg() ? (
        <Alert
          variant="error"
          title={t("settings.metadataGeneration.saveError")}
          description={errorMsg() ?? undefined}
        />
      ) : null}

      <AdaptiveModalSheet
        testID="metadata-generation-instructions-sheet"
        open={instructionsOpen()}
        title={t("settings.metadataGeneration.instructions")}
        description={t("settings.metadataGeneration.instructionsHint")}
        maxWidth={560}
        onOpenChange={({ open }) => {
          if (!open && !saving()) instructionsOpen.set(false);
        }}
        footer={
          <View class="flex-row justify-end gap-2">
            <Button
              variant="ghost"
              size="sm"
              disabled={saving()}
              onPress={() => instructionsOpen.set(false)}
            >
              {t("common.actions.cancel")}
            </Button>
            <Button
              testID="metadata-generation-instructions-save"
              variant="primary"
              size="sm"
              loading={saving()}
              disabled={!props.hostId || saving() || instructionsDraft().trim() === instructions()}
              onPress={() => {
                const nextText = instructionsDraft().trim();
                void patchMetadata({ instructions: nextText }, () => {
                  instructions.set(nextText);
                  instructionsOpen.set(false);
                });
              }}
            >
              {t("common.actions.save")}
            </Button>
          </View>
        }
      >
        <View class="gap-3">
          <Textarea
            testID="metadata-generation-instructions-input"
            autoFocus
            value={instructionsDraft()}
            placeholder={t("settings.metadataGeneration.instructionsPlaceholder")}
            accessibilityLabel={t("settings.metadataGeneration.instructions")}
            onChange={({ value }) => instructionsDraft.set(value)}
          />
          {errorMsg() ? (
            <Text
              testID="metadata-generation-instructions-error"
              role="alert"
              class="text-xs text-status-danger"
            >
              {errorMsg()}
            </Text>
          ) : null}
        </View>
      </AdaptiveModalSheet>
    </SettingsSection>
  );
}
