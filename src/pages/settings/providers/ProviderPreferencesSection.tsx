import { cleanup, effect, signal, Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import { HostRuntime, type AvailableProviderDto, type HostApi } from "lyrel-native";
import type { ProviderCatalogSnapshot } from "../../../composer/draft_options";
import {
  extractCustomModels,
  findProviderPreferenceOverride,
  parseProviderPreferencesDto,
  type ParsedProviderPreferences,
} from "../../../providers/auth_status_projection";
import {
  formatCustomArgsText,
  formatCustomEnvText,
  parseCustomArgsText,
  parseCustomEnvText,
} from "../../../providers/shell_argv_env_parser";
import {
  Alert,
  Button,
  Field,
  Input,
  Select,
  SettingsCard,
  SettingsSection,
  Textarea,
} from "../../../ui";
import { resolveProp, type MaybeAccessor } from "./provider_display";

export interface ProviderPreferencesSectionProps {
  readonly hostId: string;
  readonly providerId: string;
  readonly provider: MaybeAccessor<AvailableProviderDto | null>;
  readonly snapshot: MaybeAccessor<ProviderCatalogSnapshot | undefined>;
  readonly preferences: MaybeAccessor<ParsedProviderPreferences>;
  readonly onSaved: (nextPrefs: ParsedProviderPreferences) => Promise<void> | void;
}

export function ProviderPreferencesSection(props: ProviderPreferencesSectionProps): JSX.Element {
  const curProvider = () => resolveProp(props.provider);
  const curSnapshot = () => resolveProp(props.snapshot);
  const curPreferences = () => resolveProp(props.preferences);
  const pid = () => props.providerId || curProvider()?.provider || "";
  let disposed = false;
  cleanup(() => {
    disposed = true;
  });

  const savedOverride = () => {
    const id = pid();
    return id ? findProviderPreferenceOverride(curPreferences(), id) : undefined;
  };

  const initOv = savedOverride();
  const defaultModelDraft = signal<string | null>(initOv?.defaultModel ?? null);
  const defaultModeDraft = signal<string | null>(initOv?.defaultMode ?? null);
  const defaultThinkingDraft = signal<string | null>(initOv?.defaultThinking ?? null);
  const customArgsDraft = signal(formatCustomArgsText(initOv?.customArgs));
  const customEnvDraft = signal(formatCustomEnvText(initOv?.customEnv));
  const saving = signal(false);
  const errorMsg = signal<string | null>(null);
  const savedNotice = signal(false);

  let lastSyncedSignature = `${pid()}:${JSON.stringify(initOv ?? null)}`;

  const hydrateFromProps = () => {
    const ov = savedOverride();
    defaultModelDraft.set(ov?.defaultModel ?? null);
    defaultModeDraft.set(ov?.defaultMode ?? null);
    defaultThinkingDraft.set(ov?.defaultThinking ?? null);
    customArgsDraft.set(formatCustomArgsText(ov?.customArgs));
    customEnvDraft.set(formatCustomEnvText(ov?.customEnv));
    errorMsg.set(null);
  };

  const isDirty = (): boolean => {
    const ov = savedOverride();
    const curModel = defaultModelDraft() ?? "";
    const ovModel = ov?.defaultModel ?? "";
    if (curModel !== ovModel) return true;
    const curMode = defaultModeDraft() ?? "";
    const ovMode = ov?.defaultMode ?? "";
    if (curMode !== ovMode) return true;
    const curThinking = defaultThinkingDraft() ?? "";
    const ovThinking = ov?.defaultThinking ?? "";
    if (curThinking !== ovThinking) return true;
    if (customArgsDraft().trim() !== formatCustomArgsText(ov?.customArgs).trim()) return true;
    if (customEnvDraft().trim() !== formatCustomEnvText(ov?.customEnv).trim()) return true;
    return false;
  };

  effect(() => {
    const id = pid();
    if (!id) return;
    const ov = findProviderPreferenceOverride(curPreferences(), id);
    const sig = `${id}:${JSON.stringify(ov ?? null)}`;
    if (lastSyncedSignature !== sig) {
      lastSyncedSignature = sig;
      queueMicrotask(() => {
        hydrateFromProps();
        savedNotice.set(false);
      });
    }
  });

  const modelItems = () => {
    const models = curSnapshot()?.models ?? [];
    const items = models.map((m) => ({
      value: m.id,
      title: m.label && m.label !== m.id ? `${m.label} (${m.id})` : m.id,
    }));
    const customModels = extractCustomModels(savedOverride());
    for (const cm of customModels) {
      if (!items.some((i) => i.value === cm.id)) {
        items.push({
          value: cm.id,
          title: cm.label && cm.label !== cm.id ? `${cm.label} (${cm.id})` : cm.id,
        });
      }
    }
    const current = defaultModelDraft();
    if (current && !items.some((i) => i.value === current)) {
      items.unshift({ value: current, title: current });
    }
    return items;
  };

  const modeItems = () => {
    const modes = curSnapshot()?.modes ?? [];
    const items = modes.map((m) => ({
      value: m.id,
      title: m.label || m.id,
    }));
    const current = defaultModeDraft();
    if (current && !items.some((i) => i.value === current)) {
      items.unshift({ value: current, title: current });
    }
    return items;
  };

  const thinkingItems = () => {
    const models = curSnapshot()?.models ?? [];
    const chosenId = defaultModelDraft();
    const targetModel =
      (chosenId ? models.find((m) => m.id === chosenId) : null) ??
      models.find((m) => m.isDefault) ??
      models[0] ??
      null;
    const opts = targetModel?.thinkingOptions ?? [];
    const items = opts.map((opt) => ({
      value: opt.id,
      title: opt.label || opt.id,
    }));
    const current = defaultThinkingDraft();
    if (current && !items.some((i) => i.value === current)) {
      items.push({ value: current, title: current });
    }
    return items;
  };

  const handleSave = async () => {
    if (saving()) return;
    const envParsed = parseCustomEnvText(customEnvDraft());
    if (!envParsed.ok) {
      errorMsg.set(envParsed.error);
      return;
    }
    const argsArr = parseCustomArgsText(customArgsDraft());
    const ov = savedOverride();
    const targetId = pid();
    if (!targetId) return;

    saving.set(true);
    errorMsg.set(null);
    savedNotice.set(false);
    let api: HostApi | null = null;
    try {
      api = HostRuntime.getApi(props.hostId);
      const updatedDto = await api.setProviderPreferences({
        provider: targetId,
        enabled: ov?.enabled !== undefined ? ov.enabled : undefined,
        defaultModel: defaultModelDraft() || undefined,
        defaultMode: defaultModeDraft() || undefined,
        defaultThinking: defaultThinkingDraft() || undefined,
        customArgs: argsArr.length > 0 ? argsArr : undefined,
        customEnvJson:
          Object.keys(envParsed.env).length > 0 ? JSON.stringify(envParsed.env) : undefined,
        providerOptionsJson: ov?.providerOptions
          ? JSON.stringify(ov.providerOptions)
          : undefined,
      });
      const parsedNext = parseProviderPreferencesDto(updatedDto);
      const nextOv = findProviderPreferenceOverride(parsedNext, targetId);
      lastSyncedSignature = `${targetId}:${JSON.stringify(nextOv ?? null)}`;
      await props.onSaved(parsedNext);
      if (!disposed) {
        savedNotice.set(true);
      }
    } catch (err) {
      if (!disposed) errorMsg.set(err instanceof Error ? err.message : String(err));
    } finally {
      api?.dispose();
      if (!disposed) saving.set(false);
    }
  };

  return (
    <SettingsSection
      title={t("settings.providers.instance.settings")}
      testID="provider-preferences-section"
    >
      <SettingsCard>
        <View class="gap-3 p-4">
          {() =>
            errorMsg() ? (
              <Alert
                testID={`provider-pref-error-${pid()}`}
                variant="error"
                density="xs"
                title={errorMsg()!}
              />
            ) : null
          }

          <Field label={t("settings.providers.diagnostic.defaultModelLabel")}>
            {() => (
              <Select
                testID={`provider-pref-model-${pid()}`}
                size="sm"
                presentation="auto"
                cleanable
                searchable={modelItems().length > 6}
                placeholder={t("settings.providers.instance.notSet")}
                value={defaultModelDraft()}
                items={modelItems()}
                onChange={({ value }) => {
                  defaultModelDraft.set(value);
                  savedNotice.set(false);
                  if (value) {
                    const model = curSnapshot()?.models.find((m) => m.id === value);
                    const curThink = defaultThinkingDraft();
                    if (
                      curThink &&
                      model &&
                      !model.thinkingOptions.some((opt) => opt.id === curThink)
                    ) {
                      defaultThinkingDraft.set(null);
                    }
                  }
                }}
              />
            )}
          </Field>

          <Field label={t("settings.providers.diagnostic.defaultModeLabel")}>
            {() => (
              <Select
                testID={`provider-pref-mode-${pid()}`}
                size="sm"
                presentation="auto"
                cleanable
                placeholder={
                  curProvider()?.defaultModeId ?? t("settings.providers.instance.notSet")
                }
                value={defaultModeDraft()}
                items={modeItems()}
                onChange={({ value }) => {
                  defaultModeDraft.set(value);
                  savedNotice.set(false);
                }}
              />
            )}
          </Field>

          {() => {
            const items = thinkingItems();
            if (items.length === 0) return null;
            return (
              <Field label={t("settings.providers.diagnostic.defaultThinkingLabel")}>
                <Select
                  testID={`provider-pref-thinking-${pid()}`}
                  size="sm"
                  presentation="auto"
                  cleanable
                  placeholder={t("settings.providers.instance.notSet")}
                  value={defaultThinkingDraft()}
                  items={items}
                  onChange={({ value }) => {
                    defaultThinkingDraft.set(value);
                    savedNotice.set(false);
                  }}
                />
              </Field>
            );
          }}

          <Field label={t("settings.providers.customArgsLabel")}>
            <Input
              testID={`provider-pref-args-${pid()}`}
              size="sm"
              value={customArgsDraft()}
              placeholder={t("settings.providers.customArgsPlaceholder")}
              onChange={({ value }) => {
                customArgsDraft.set(value);
                savedNotice.set(false);
                if (errorMsg()) errorMsg.set(null);
              }}
            />
          </Field>

          <Field
            label={t("settings.providers.diagnostic.customEnvLabel")}
            description={
              curProvider()?.extends === "acp"
                ? t("settings.providers.customCommand.envHint")
                : t("settings.providers.customEnvGenericHint")
            }
          >
            <Textarea
              testID={`provider-pref-env-${pid()}`}
              value={customEnvDraft()}
              placeholder={"KEY=VALUE"}
              onChange={({ value }) => {
                customEnvDraft.set(value);
                savedNotice.set(false);
                if (errorMsg()) errorMsg.set(null);
              }}
            />
          </Field>

          <View class="flex-row items-center justify-between gap-2 pt-1">
            <View class="min-w-0 flex-1">
              {() =>
                savedNotice() ? (
                  <Text
                    testID={`provider-pref-saved-${pid()}`}
                    class="text-xs text-success"
                  >
                    {t("settings.providers.diagnostic.preferencesSaved")}
                  </Text>
                ) : null
              }
            </View>
            <View class="flex-row items-center gap-2">
              <Button
                testID={`provider-pref-reset-${pid()}`}
                variant="ghost"
                size="sm"
                disabled={!isDirty() || saving()}
                onPress={() => {
                  hydrateFromProps();
                  savedNotice.set(false);
                }}
              >
                {t("settings.providers.models.resetShown")}
              </Button>
              <Button
                testID={`provider-pref-save-${pid()}`}
                variant="primary"
                size="sm"
                disabled={!isDirty() || saving()}
                loading={saving()}
                onPress={() => void handleSave()}
              >
                {() =>
                  saving()
                    ? t("settings.providers.actions.savingPreferences")
                    : t("settings.providers.actions.savePreferences")
                }
              </Button>
            </View>
          </View>
        </View>
      </SettingsCard>
    </SettingsSection>
  );
}
