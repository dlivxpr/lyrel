import { linkedSignal, signal, Text, untracked, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import type {
  LocalSpeechModelDto,
  SpeechConfigDto,
  SpeechConfigPatchInputDto,
} from "lyrel-native";
import {
  AdaptiveModalSheet,
  Alert,
  Badge,
  Button,
  Icon,
  IconButton,
  Input,
  SegmentedControl,
  SettingsCard,
  SettingsInput,
  SettingsRow,
  StatusPill,
  Surface,
  type StatusPillTone,
} from "../ui";

export type SpeechSiteId = "dictation.stt" | "voiceMode.stt" | "voiceMode.tts";
export type SpeechProviderId = "local" | "openai";

export interface ModelActionError {
  readonly message: string;
  readonly kind: "download" | "delete";
}

export interface SpeechProviderSheetProps {
  readonly open: boolean;
  readonly siteId: SpeechSiteId;
  readonly title: string;
  readonly config: SpeechConfigDto;
  readonly models: readonly LocalSpeechModelDto[];
  readonly modelsLoading: boolean;
  readonly modelsError: string | null;
  readonly modelsNotice: string | null;
  readonly modelBusyId: string | null;
  readonly modelErrors: Record<string, ModelActionError>;
  readonly permissionDenied: boolean;
  readonly isOffline: boolean;
  readonly supported: boolean;
  readonly saving: boolean;
  readonly saveError: string | null;
  readonly formatSize: (bytes: number | null | undefined) => string;
  readonly validateBaseUrl: (raw: string) => string | null;
  readonly safeErrorText: (err: unknown) => string;
  readonly onClose: () => void;
  readonly onSave: (
    patch: SpeechConfigPatchInputDto,
    customNotice?: string,
  ) => Promise<boolean>;
  readonly onDownloadModel: (model: LocalSpeechModelDto) => Promise<void>;
  readonly onRequestDeleteModel: (model: LocalSpeechModelDto) => Promise<void>;
  readonly onRetryModel: (model: LocalSpeechModelDto, kind: "download" | "delete") => Promise<void>;
  readonly testID?: string;
}

function normalizeProvider(raw: string): SpeechProviderId {
  return raw.trim().toLowerCase() === "openai" ? "openai" : "local";
}

function siteProviderValue(config: SpeechConfigDto, siteId: SpeechSiteId): SpeechProviderId {
  switch (siteId) {
    case "dictation.stt":
      return normalizeProvider(config.dictationProvider);
    case "voiceMode.stt":
      return normalizeProvider(config.voiceStt);
    case "voiceMode.tts":
      return normalizeProvider(config.voiceTts);
  }
}

function modelKindLabel(kind: string): string {
  switch (kind.toLowerCase()) {
    case "stt":
      return t("voice.settings.modelKindStt");
    case "tts":
      return t("voice.settings.modelKindTts");
    case "vad":
      return t("voice.settings.modelKindVad");
    default:
      return kind.toUpperCase();
  }
}

function modelStatusMeta(status: string): { tone: StatusPillTone; label: string } {
  switch (status) {
    case "ready":
      return { tone: "success", label: t("voice.settings.modelStatusReady") };
    case "downloading":
      return { tone: "info", label: t("voice.settings.modelStatusDownloading") };
    case "error":
      return { tone: "destructive", label: t("voice.settings.modelStatusError") };
    default:
      return { tone: "muted", label: t("voice.settings.modelStatusNotDownloaded") };
  }
}

function filterModelsForSite(
  models: readonly LocalSpeechModelDto[],
  siteId: SpeechSiteId,
): readonly LocalSpeechModelDto[] {
  const allowedKinds =
    siteId === "voiceMode.tts" ? new Set(["tts", "vad"]) : new Set(["stt", "vad"]);
  const filtered = models.filter((m) => allowedKinds.has(m.kind.toLowerCase()));
  return filtered.length > 0 ? filtered : models;
}

/**
 * Paseo-aligned `SpeechProviderSheet` modal/sheet for configuring one speech site
 * (`dictation.stt`, `voiceMode.stt`, `voiceMode.tts`) with `Local` / `OpenAI`
 * segmented picker, language/OpenAI credentials, and local `sherpa-onnx` models.
 */
export function SpeechProviderSheet(props: SpeechProviderSheetProps): JSX.Element {
  const openKey = () => `${props.open}:${props.siteId}`;
  const draftProvider = linkedSignal<SpeechProviderId>(() => {
    void openKey();
    return untracked(() => siteProviderValue(props.config, props.siteId));
  });
  const languageDraft = linkedSignal<string>(() => {
    void openKey();
    return "";
  });
  const baseUrlDraft = linkedSignal<string>(() => {
    void openKey();
    return untracked(() => props.config.openaiBaseUrl);
  });
  const sttModelDraft = linkedSignal<string>(() => {
    void openKey();
    return untracked(() => props.config.openaiSttModel);
  });
  const ttsModelDraft = linkedSignal<string>(() => {
    void openKey();
    return untracked(() => props.config.openaiTtsModel);
  });
  const ttsVoiceDraft = linkedSignal<string>(() => {
    void openKey();
    return untracked(() => props.config.openaiTtsVoice);
  });
  const apiKeyDraft = linkedSignal<string>(() => {
    void openKey();
    return "";
  });
  const baseUrlError = signal<string | null>(null);
  const modelError = signal<string | null>(null);

  const isTts = () => props.siteId === "voiceMode.tts";
  const isCustomBaseUrl = () => {
    const trimmed = baseUrlDraft().trim().replace(/\/+$/, "").toLowerCase();
    return (
      trimmed.length > 0 &&
      trimmed !== "https://api.openai.com/v1" &&
      trimmed !== "https://api.openai.com" &&
      !trimmed.startsWith("https://api.openai.com/")
    );
  };
  const controlsDisabled = () => !props.supported || props.isOffline || props.saving;

  const handleSave = async () => {
    if (controlsDisabled()) return;
    const provider = draftProvider();
    const patch: SpeechConfigPatchInputDto = {};

    if (props.siteId === "dictation.stt") {
      patch.dictationProvider = provider;
    } else if (props.siteId === "voiceMode.stt") {
      patch.voiceStt = provider;
    } else {
      patch.voiceTts = provider;
    }

    if (provider === "openai") {
      const normalizedUrl = props.validateBaseUrl(baseUrlDraft());
      if (!normalizedUrl) {
        baseUrlError.set(t("voice.settings.openaiBaseUrlError"));
        return;
      }
      baseUrlError.set(null);

      if (isTts()) {
        const tm = ttsModelDraft().trim();
        const tv = ttsVoiceDraft().trim();
        if (!tm || !tv) {
          modelError.set(t("voice.settings.openaiModelEmptyError"));
          return;
        }
        patch.openaiTtsModel = tm;
        patch.openaiTtsVoice = tv;
      } else {
        const sm = sttModelDraft().trim();
        if (!sm) {
          modelError.set(t("voice.settings.openaiModelEmptyError"));
          return;
        }
        patch.openaiSttModel = sm;
      }
      modelError.set(null);
      patch.openaiBaseUrl = normalizedUrl;

      const key = apiKeyDraft().trim();
      if (key.length > 0) {
        patch.openaiApiKey = key;
      }
    } else {
      baseUrlError.set(null);
      modelError.set(null);
    }

    const ok = await props.onSave(patch);
    if (ok) {
      apiKeyDraft.set("");
      props.onClose();
    }
  };

  const footer = (
    <View class="flex-1 flex-row gap-3">
      <Button
        testID="speech-provider-cancel-btn"
        variant="secondary"
        size="md"
        class="flex-1"
        disabled={props.saving}
        onPress={props.onClose}
      >
        {t("settings.voice.cancel")}
      </Button>
      <Button
        testID="speech-openai-save-btn"
        variant="primary"
        size="md"
        class="flex-1"
        disabled={controlsDisabled()}
        loading={props.saving}
        onPress={() => void handleSave()}
      >
        {t("settings.voice.save")}
      </Button>
    </View>
  );

  return (
    <AdaptiveModalSheet
      testID={props.testID ?? "speech-provider-sheet"}
      open={props.open}
      title={props.title}
      maxWidth={540}
      height={540}
      footer={footer}
      onOpenChange={({ open }) => {
        if (!open && !props.saving) {
          apiKeyDraft.set("");
          props.onClose();
        }
      }}
    >
      <View class="gap-4">
        {() =>
          props.isOffline ? (
            <Alert
              testID="speech-provider-offline-alert"
              density="sm"
              variant="warning"
              title={t("settings.voice.offline")}
            />
          ) : null
        }

        <SettingsCard>
          <SettingsRow
            title={t("settings.voice.provider")}
            controlLayout="intrinsic"
            control={
              <SegmentedControl
                testID="speech-dictation-provider-select"
                value={draftProvider()}
                disabled={controlsDisabled()}
                items={[
                  { value: "local", label: t("settings.voice.providers.local") },
                  {
                    value: "openai",
                    label: isTts()
                      ? t("settings.voice.providers.openaiCompatible")
                      : t("settings.voice.providers.openai"),
                  },
                ]}
                onChange={({ value }) => {
                  if (value === "local" || value === "openai") {
                    draftProvider.set(value);
                  }
                }}
              />
            }
          />
        </SettingsCard>

        {() => {
          if (draftProvider() === "local") {
            const list = filterModelsForSite(props.models, props.siteId);
            return (
              <View class="gap-4">
                {!isTts() ? (
                  <SettingsCard>
                    <SettingsInput
                      testID="speech-local-language-input"
                      label={t("settings.voice.language")}
                      size="sm"
                      value={languageDraft()}
                      placeholder={t("settings.voice.languagePlaceholder")}
                      disabled={controlsDisabled()}
                      onChange={({ value }) => languageDraft.set(value)}
                    />
                  </SettingsCard>
                ) : null}

                {props.permissionDenied ? (
                  <Surface
                    testID="speech-permission-denied-banner"
                    variant="muted"
                    class="flex-row items-start gap-2 p-3"
                  >
                    <Icon name="alert-triangle" size="sm" tone="warning" />
                    <Text class="min-w-0 flex-1 text-xs text-warning">
                      {t("voice.settings.permissionDeniedNote")}
                    </Text>
                  </Surface>
                ) : null}

                {props.modelsError ? (
                  <Surface
                    testID="speech-models-error-banner"
                    variant="muted"
                    class="flex-row items-center gap-2 p-3"
                  >
                    <Icon name="alert-circle" size="sm" tone="destructive" />
                    <Text role="alert" class="min-w-0 flex-1 text-xs text-destructive">
                      {props.modelsError}
                    </Text>
                  </Surface>
                ) : null}

                <SettingsCard testID="speech-local-models-card">
                  {props.modelsLoading && list.length === 0 ? (
                    <View class="p-4">
                      <Text class="text-xs text-muted-foreground">
                        {t("settings.voice.models.loading")}
                      </Text>
                    </View>
                  ) : list.length === 0 ? (
                    <View class="p-4">
                      <Text testID="speech-models-empty" class="text-xs text-muted-foreground">
                        {t("settings.voice.models.none")}
                      </Text>
                    </View>
                  ) : (
                    <View>
                      {list.map((model, idx) => {
                        const statusMeta = modelStatusMeta(model.status);
                        const rowError = props.modelErrors[model.id] ?? null;
                        const isBusy = props.modelBusyId === model.id;
                        const isDownloading = model.status === "downloading" || isBusy;
                        const canDownload =
                          model.status !== "ready" && model.status !== "downloading";
                        const canDelete = model.status === "ready" || model.status === "error";
                        const showProgress =
                          model.status === "downloading" &&
                          model.progress !== null &&
                          model.progress !== undefined;

                        return (
                          <View
                            testID={`speech-model-row-${model.id}`}
                            class={`gap-1.5 px-4 py-3 ${
                              idx < list.length - 1 ? "border-b border-border" : ""
                            }`}
                          >
                            <View class="flex-row items-center justify-between gap-2">
                              <View class="min-w-0 flex-1 gap-1">
                                <View class="flex-row flex-wrap items-center gap-2">
                                  <Text class="text-sm font-medium text-foreground">
                                    {model.name}
                                  </Text>
                                  <Badge size="sm" variant="outline">
                                    {modelKindLabel(model.kind)}
                                  </Badge>
                                  <StatusPill
                                    testID={`speech-model-status-${model.id}`}
                                    size="sm"
                                    dot
                                    tone={statusMeta.tone}
                                  >
                                    {statusMeta.label}
                                  </StatusPill>
                                </View>
                                <View class="flex-row flex-wrap items-center gap-3">
                                  <Text
                                    testID={`speech-model-size-${model.id}`}
                                    class="text-xs text-muted-foreground tabular-nums"
                                  >
                                    {props.formatSize(model.sizeBytes)}
                                  </Text>
                                  {showProgress ? (
                                    <Text
                                      testID={`speech-model-progress-${model.id}`}
                                      class="text-xs font-medium text-info tabular-nums"
                                    >
                                      {t("voice.settings.modelProgress", {
                                        percent: Math.min(100, Math.max(0, model.progress ?? 0)),
                                      })}
                                    </Text>
                                  ) : null}
                                </View>
                              </View>

                              <View class="flex-row items-center gap-1.5">
                                {canDownload ? (
                                  <Button
                                    testID={`speech-model-download-${model.id}`}
                                    variant="outline"
                                    size="sm"
                                    loading={isBusy}
                                    disabled={Boolean(props.modelBusyId) || props.permissionDenied}
                                    accessibilityLabel={t("voice.settings.downloadAriaLabel", {
                                      name: model.name,
                                    })}
                                    onPress={() => void props.onDownloadModel(model)}
                                  >
                                    <View class="flex-row items-center gap-1.5">
                                      <Icon name="download" size="sm" tone="foreground" />
                                      <Text class="text-xs font-medium text-foreground">
                                        {isDownloading
                                          ? t("settings.voice.models.downloading")
                                          : t("settings.voice.models.download")}
                                      </Text>
                                    </View>
                                  </Button>
                                ) : null}

                                {canDelete ? (
                                  <IconButton
                                    testID={`speech-model-delete-${model.id}`}
                                    icon="trash"
                                    size="sm"
                                    variant="ghost"
                                    disabled={Boolean(props.modelBusyId) || props.permissionDenied}
                                    accessibilityLabel={t("voice.settings.deleteAriaLabel", {
                                      name: model.name,
                                    })}
                                    onPress={() => void props.onRequestDeleteModel(model)}
                                  />
                                ) : null}
                              </View>
                            </View>

                            {model.status === "error" && model.error ? (
                              <Text
                                testID={`speech-model-daemon-error-${model.id}`}
                                role="alert"
                                class="text-xs text-destructive"
                              >
                                {props.safeErrorText(model.error)}
                              </Text>
                            ) : null}

                            {rowError ? (
                              <View
                                testID={`speech-model-error-${model.id}`}
                                role="alert"
                                class="flex-row flex-wrap items-center justify-between gap-2"
                              >
                                <Text class="min-w-0 flex-1 text-xs text-destructive">
                                  {rowError.message}
                                </Text>
                                {!props.permissionDenied ? (
                                  <Button
                                    testID={`speech-model-retry-${model.id}`}
                                    variant="outline"
                                    size="sm"
                                    disabled={Boolean(props.modelBusyId)}
                                    onPress={() => void props.onRetryModel(model, rowError.kind)}
                                  >
                                    {t("settings.voice.retry")}
                                  </Button>
                                ) : null}
                              </View>
                            ) : null}
                          </View>
                        );
                      })}
                    </View>
                  )}
                </SettingsCard>

                {props.modelsNotice ? (
                  <Text testID="speech-models-notice" role="status" class="text-xs text-success">
                    {props.modelsNotice}
                  </Text>
                ) : null}
                {!props.modelsLoading &&
                !props.modelsError &&
                list.some((m) => m.kind.toLowerCase() === (isTts() ? "tts" : "stt") && m.status !== "ready") ? (
                  <Text
                    testID="speech-local-model-missing-hint"
                    class="text-xs text-muted-foreground"
                  >
                    {t("voice.settings.modelsDesc")}
                  </Text>
                ) : null}
              </View>
            );
          }

          return (
            <SettingsCard testID="speech-openai-fields-card">
              <SettingsInput
                testID="speech-openai-base-url-input"
                label={t("settings.voice.openai.baseUrl")}
                hint={
                  isTts()
                    ? t("settings.voice.openai.ttsBaseUrlHint")
                    : t("settings.voice.openai.baseUrlHint")
                }
                error={baseUrlError() ?? undefined}
                size="sm"
                value={baseUrlDraft()}
                placeholder={t("voice.settings.openaiBaseUrlPlaceholder")}
                disabled={controlsDisabled()}
                onChange={({ value }) => {
                  baseUrlDraft.set(value);
                  if (baseUrlError()) baseUrlError.set(null);
                }}
              />

              {isTts() ? (
                <>
                  <SettingsInput
                    testID="speech-openai-tts-model-input"
                    label={t("settings.voice.model")}
                    error={modelError() ?? undefined}
                    size="sm"
                    value={ttsModelDraft()}
                    placeholder={t("voice.settings.openaiTtsModelPlaceholder")}
                    disabled={controlsDisabled()}
                    onChange={({ value }) => {
                      ttsModelDraft.set(value);
                      if (modelError()) modelError.set(null);
                    }}
                  />
                  <SettingsInput
                    testID="speech-openai-tts-voice-input"
                    label={t("settings.voice.voice")}
                    error={modelError() ?? undefined}
                    size="sm"
                    value={ttsVoiceDraft()}
                    placeholder={t("voice.settings.openaiTtsVoicePlaceholder")}
                    disabled={controlsDisabled()}
                    onChange={({ value }) => {
                      ttsVoiceDraft.set(value);
                      if (modelError()) modelError.set(null);
                    }}
                  />
                </>
              ) : (
                <SettingsInput
                  testID="speech-openai-stt-model-input"
                  label={t("settings.voice.model")}
                  error={modelError() ?? undefined}
                  size="sm"
                  value={sttModelDraft()}
                  placeholder={t("voice.settings.openaiSttModelPlaceholder")}
                  disabled={controlsDisabled()}
                  onChange={({ value }) => {
                    sttModelDraft.set(value);
                    if (modelError()) modelError.set(null);
                  }}
                />
              )}

              <SettingsRow
                title={t("settings.voice.openai.apiKey")}
                description={
                  isTts() || isCustomBaseUrl()
                    ? t("settings.voice.openai.apiKeyOptionalHint")
                    : t("settings.voice.openai.apiKeyHint")
                }
                controlLayout="fill"
                control={
                  <View class="gap-1.5">
                    <View class="flex-row items-center gap-2">
                      <View class="min-w-0 flex-1">
                        <Input
                          testID="speech-openai-api-key-input"
                          size="sm"
                          masked
                          value={apiKeyDraft()}
                          placeholder={
                            props.config.openaiApiKeyConfigured
                              ? t("settings.voice.openai.savedKeyPlaceholder")
                              : isTts() || isCustomBaseUrl()
                                ? t("settings.voice.openai.optionalKeyPlaceholder")
                                : t("settings.voice.openai.keyPlaceholder")
                          }
                          accessibilityLabel={t("settings.voice.openai.apiKey")}
                          disabled={controlsDisabled()}
                          onChange={({ value }) => apiKeyDraft.set(value)}
                        />
                      </View>
                      {props.config.openaiApiKeyConfigured ? (
                        <Button
                          testID="speech-openai-clear-key-btn"
                          variant="outline"
                          size="sm"
                          disabled={controlsDisabled()}
                          onPress={() =>
                            void props
                              .onSave(
                                { clearOpenaiApiKey: true },
                                t("voice.settings.openaiKeyClearedNotice"),
                              )
                              .then((ok) => {
                                if (ok) props.onClose();
                              })
                          }
                        >
                          {t("settings.voice.openai.clearKey")}
                        </Button>
                      ) : null}
                    </View>
                    <Text class="text-xs text-muted-foreground">
                      {props.config.openaiApiKeyConfigured
                        ? t("voice.settings.openaiApiKeyConfigured")
                        : t("voice.settings.openaiApiKeyNotConfigured")}
                    </Text>
                  </View>
                }
              />
            </SettingsCard>
          );
        }}

        {() =>
          props.saveError ? (
            <Text testID="speech-save-error" role="alert" class="text-xs text-destructive">
              {props.saveError}
            </Text>
          ) : null
        }
      </View>
    </AdaptiveModalSheet>
  );
}
