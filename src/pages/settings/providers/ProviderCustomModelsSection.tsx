import { signal, Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import { HostRuntime, type AvailableProviderDto, type HostApi } from "lyrel-native";
import {
  extractCustomModels,
  findProviderPreferenceOverride,
  parseProviderPreferencesDto,
  withCustomModelsInProviderOptions,
  type CustomModelEntry,
  type ParsedProviderPreferences,
} from "../../../providers/auth_status_projection";
import {
  AdaptiveModalSheet,
  Alert,
  Button,
  Field,
  IconButton,
  Input,
  SettingsCard,
  SettingsRow,
  SettingsSection,
} from "../../../ui";
import { resolveProp, type MaybeAccessor } from "./provider_display";

export interface ProviderCustomModelsSectionProps {
  readonly hostId: string;
  readonly providerId: string;
  readonly provider: MaybeAccessor<AvailableProviderDto | null>;
  readonly preferences: MaybeAccessor<ParsedProviderPreferences>;
  readonly onSaved: (nextPrefs: ParsedProviderPreferences) => Promise<void> | void;
}

export function ProviderCustomModelsSection(props: ProviderCustomModelsSectionProps): JSX.Element {
  const addOpen = signal(false);
  const inputModelId = signal("");
  const saving = signal(false);
  const deletingId = signal<string | null>(null);
  const modalError = signal<string | null>(null);
  const inlineError = signal<string | null>(null);

  const curProvider = () => resolveProp(props.provider);
  const curPreferences = () => resolveProp(props.preferences);
  const pid = () => props.providerId || curProvider()?.provider || "";
  const savedOverride = () => {
    const id = pid();
    return id ? findProviderPreferenceOverride(curPreferences(), id) : undefined;
  };
  const customModels = () => extractCustomModels(savedOverride());

  const persistCustomModels = async (nextModels: readonly CustomModelEntry[]) => {
    const ov = savedOverride();
    const targetId = pid();
    if (!targetId) return;
    const nextProviderOptions = withCustomModelsInProviderOptions(ov?.providerOptions, nextModels);
    let api: HostApi | null = null;
    try {
      api = HostRuntime.getApi(props.hostId);
      const updatedDto = await api.setProviderPreferences({
        provider: targetId,
        enabled: ov?.enabled !== undefined ? ov.enabled : undefined,
        defaultModel: ov?.defaultModel || undefined,
        defaultMode: ov?.defaultMode || undefined,
        defaultThinking: ov?.defaultThinking || undefined,
        customArgs: ov?.customArgs && ov.customArgs.length > 0 ? [...ov.customArgs] : undefined,
        customEnvJson:
          ov?.customEnv && Object.keys(ov.customEnv).length > 0
            ? JSON.stringify(ov.customEnv)
            : undefined,
        providerOptionsJson: nextProviderOptions
          ? JSON.stringify(nextProviderOptions)
          : undefined,
      });
      await props.onSaved(parseProviderPreferencesDto(updatedDto));
    } finally {
      api?.dispose();
    }
  };

  const handleAdd = async () => {
    const trimmed = inputModelId().trim();
    if (!trimmed || saving()) return;
    if (customModels().some((m) => m.id === trimmed)) {
      modalError.set(t("settings.providers.models.failedToSave"));
      return;
    }
    saving.set(true);
    modalError.set(null);
    inlineError.set(null);
    try {
      await persistCustomModels([...customModels(), { id: trimmed, label: trimmed }]);
      inputModelId.set("");
      addOpen.set(false);
    } catch (err) {
      modalError.set(
        err instanceof Error ? err.message : t("settings.providers.models.failedToSave"),
      );
    } finally {
      saving.set(false);
    }
  };

  const handleRemove = async (modelId: string) => {
    if (deletingId() || saving()) return;
    deletingId.set(modelId);
    inlineError.set(null);
    try {
      await persistCustomModels(customModels().filter((m) => m.id !== modelId));
    } catch (err) {
      inlineError.set(
        err instanceof Error ? err.message : t("settings.providers.models.failedToSave"),
      );
    } finally {
      deletingId.set(null);
    }
  };

  return (
    <>
      <SettingsSection
        testID={`provider-custom-models-section-${pid()}`}
        title={t("settings.providers.customModelsTitle")}
        trailing={
          <View class="flex-row items-center gap-1.5">
            {() => {
              const count = customModels().length;
              return count > 0 ? (
                <Text class="text-xs text-muted-foreground tabular-nums">{count}</Text>
              ) : null;
            }}
            <IconButton
              testID={`provider-custom-model-add-btn-${pid()}`}
              icon="plus"
              size="sm"
              variant="ghost"
              accessibilityLabel={t("settings.providers.customModelsAdd")}
              onPress={() => {
                inputModelId.set("");
                modalError.set(null);
                addOpen.set(true);
              }}
            />
          </View>
        }
      >
        {() =>
          inlineError() ? (
            <Alert variant="error" density="xs" title={inlineError()!} />
          ) : null
        }
        <SettingsCard>
          {() => {
            const list = customModels();
            if (list.length === 0) {
              return (
                <View class="px-4 py-3.5">
                  <Text class="text-xs text-muted-foreground">
                    {t("settings.providers.models.noCustom")}
                  </Text>
                </View>
              );
            }
            return list.map((m) => (
              <SettingsRow
                testID={`provider-custom-model-row-${pid()}-${m.id}`}
                label={m.label || m.id}
                hint={m.label && m.label !== m.id ? m.id : undefined}
                control={
                  <IconButton
                    testID={`provider-custom-model-remove-${pid()}-${m.id}`}
                    icon="trash"
                    size="sm"
                    variant="ghost"
                    disabled={deletingId() === m.id}
                    accessibilityLabel={t("settings.providers.models.removeModel", { id: m.id })}
                    onPress={() => void handleRemove(m.id)}
                  />
                }
              />
            ));
          }}
        </SettingsCard>
      </SettingsSection>

      <AdaptiveModalSheet
        testID="add-custom-model-sheet"
        open={addOpen()}
        title={t("settings.providers.models.addCustomTitle")}
        maxWidth={420}
        height={240}
        onOpenChange={({ open }) => {
          if (!open && !saving()) {
            addOpen.set(false);
            modalError.set(null);
          }
        }}
        footer={
          <View class="flex-row justify-end gap-2">
            <Button
              testID="add-custom-model-cancel"
              variant="ghost"
              size="sm"
              disabled={saving()}
              onPress={() => {
                addOpen.set(false);
                modalError.set(null);
              }}
            >
              {t("common.actions.cancel")}
            </Button>
            <Button
              testID="add-custom-model-save"
              variant="primary"
              size="sm"
              disabled={!inputModelId().trim() || saving()}
              loading={saving()}
              onPress={() => void handleAdd()}
            >
              {() =>
                saving()
                  ? t("settings.providers.models.adding")
                  : t("settings.providers.models.add")
              }
            </Button>
          </View>
        }
      >
        <Field label={t("settings.providers.models.modelId")} error={modalError() ?? undefined}>
          <Input
            testID="add-custom-model-input"
            autoFocus
            size="sm"
            value={inputModelId()}
            placeholder={t("settings.providers.customModelsPlaceholder")}
            onChange={({ value }) => {
              inputModelId.set(value);
              if (modalError()) modalError.set(null);
            }}
            onSubmit={() => void handleAdd()}
          />
        </Field>
      </AdaptiveModalSheet>
    </>
  );
}
