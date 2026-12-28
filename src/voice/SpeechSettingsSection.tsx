import { cleanup, effect, signal, Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import {
  HostRuntime,
  type HostServerFeaturesDto,
  type LocalSpeechModelActionResultDto,
  type LocalSpeechModelDto,
  type LocalSpeechModelsListResultDto,
  type SpeechConfigDto,
  type SpeechConfigPatchInputDto,
  type VoiceCapabilitiesDto,
} from "lyrel-native";
import { hostsMirror } from "../components/directory_state";
import { redactSecretsInMessage } from "../runtime/errors";
import {
  AlertDialog,
  Badge,
  Button,
  Field,
  Icon,
  Input,
  Select,
  Separator,
  Spinner,
  StatusPill,
  Surface,
  Switch,
  type StatusPillTone,
} from "../ui";

/** Narrow, typed adapter over `HostApi` for cross-platform speech settings and local models. */
export interface SpeechSettingsClient {
  /** Advertised host server features (`null` when host info is not yet available). */
  getServerFeatures(): HostServerFeaturesDto | null;
  /** Negotiated `server_info.capabilities.voice` descriptor, if advertised. */
  getVoiceCapabilities?(): VoiceCapabilitiesDto | null;
  /** Fetches secret-redacted effective speech configuration. */
  getSpeechConfig(): Promise<SpeechConfigDto>;
  /** Updates speech configuration fields via `set_daemon_config_request`. */
  updateSpeechConfig(patch: SpeechConfigPatchInputDto): Promise<SpeechConfigDto>;
  /** Lists local `sherpa-onnx` speech models. */
  listLocalSpeechModels(): Promise<LocalSpeechModelsListResultDto>;
  /** Downloads a local speech model by catalog ID (`DaemonManage`). */
  downloadLocalSpeechModel(modelId: string): Promise<LocalSpeechModelActionResultDto>;
  /** Deletes a local speech model by catalog ID (`DaemonManage`). */
  deleteLocalSpeechModel(modelId: string): Promise<LocalSpeechModelActionResultDto>;
}

/** Creates a live [`SpeechSettingsClient`] bound to `hostId` with explicit handle disposal. */
export function createHostSpeechSettingsClient(hostId: string): {
  client: SpeechSettingsClient;
  dispose: () => void;
} {
  const api = HostRuntime.getApi(hostId);
  return {
    client: {
      getServerFeatures: () => api.serverFeatures ?? null,
      getVoiceCapabilities: () => api.voiceCapabilities ?? null,
      getSpeechConfig: () => api.getSpeechConfig(),
      updateSpeechConfig: (patch) => api.updateSpeechConfig(patch),
      listLocalSpeechModels: () => api.listLocalSpeechModels(),
      downloadLocalSpeechModel: (modelId) => api.downloadLocalSpeechModel(modelId),
      deleteLocalSpeechModel: (modelId) => api.deleteLocalSpeechModel(modelId),
    },
    dispose: () => api.dispose(),
  };
}

/** Props for [`SpeechSettingsSection`]. */
export interface SpeechSettingsSectionProps {
  /** Optional explicit host ID selected in Settings (STD-04). When set and offline, never falls back to another host. */
  hostId?: string | null;
  /** Optional explicit client (defaults to the first connected Host in `hostsMirror()`). */
  client?: SpeechSettingsClient;
  /** Optional stable test identifier. */
  testID?: string;
}

type ProviderId = "local" | "openai";

interface ModelActionError {
  message: string;
  kind: "download" | "delete";
}

/** Resolves whether speech configuration controls are supported under `COMPAT(speechSettings)`. */
export function resolveSpeechSettingsSupported(
  features: HostServerFeaturesDto | null | undefined,
): boolean {
  if (!features) return true;
  return features.speechSettings !== false;
}

/** Formats local model byte sizes cleanly using SI/IEC-friendly units. */
export function formatModelSize(sizeBytes: number | null | undefined): string {
  if (sizeBytes === null || sizeBytes === undefined || !Number.isFinite(sizeBytes) || sizeBytes < 0) {
    return t("voice.settings.sizeUnknown");
  }
  if (sizeBytes < 1024) {
    return `${Math.round(sizeBytes)} B`;
  }
  const kb = sizeBytes / 1024;
  if (kb < 1024) {
    return `${kb.toFixed(kb >= 100 ? 0 : 1)} KB`;
  }
  const mb = kb / 1024;
  if (mb < 1024) {
    return `${mb.toFixed(mb >= 100 ? 0 : 1)} MB`;
  }
  const gb = mb / 1024;
  return `${gb.toFixed(2)} GB`;
}

/** Validates an OpenAI-compatible HTTP(S) base URL without trailing whitespace. */
export function validateOpenaiBaseUrl(raw: string): string | null {
  const trimmed = raw.trim();
  if (!trimmed) return null;
  if (/[\s\u0000-\u001f]/.test(trimmed)) return null;
  if (!/^https?:\/\/[^/\s?#]+/i.test(trimmed)) return null;
  return trimmed.replace(/\/+$/, "");
}

/** Scrubs API keys and Bearer tokens from user-facing error text. */
export function safeSpeechErrorText(err: unknown): string {
  const raw = err instanceof Error ? err.message : String(err);
  return redactSecretsInMessage(raw)
    .replace(/\bBearer\s+[A-Za-z0-9._~+/=-]+/gi, "Bearer [redacted]")
    .replace(/\bsk-[A-Za-z0-9_-]{6,}\b/g, "[redacted]");
}

/** Detects authorization / `DaemonManage` permission denial errors across wire & runtime formats. */
export function isPermissionDeniedError(err: unknown): boolean {
  const text = (err instanceof Error ? err.message : String(err)).toLowerCase();
  return (
    text.includes("unauthorized") ||
    text.includes("forbidden") ||
    text.includes("permission denied") ||
    text.includes("permission_denied") ||
    text.includes("missing permission") ||
    text.includes("daemon.manage") ||
    text.includes("daemonmanage") ||
    text.includes("err_access_denied")
  );
}

function normalizeProvider(raw: string): ProviderId {
  return raw.toLowerCase() === "openai" ? "openai" : "local";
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

/**
 * Settings section for hot-switching Dictation / Realtime Voice configuration,
 * OpenAI-compatible credentials (write-only API key), and permission-gated local
 * `sherpa-onnx` speech model management.
 */
export function SpeechSettingsSection(props: SpeechSettingsSectionProps): JSX.Element {
  const loading = signal(false);
  const saving = signal(false);
  const configError = signal<string | null>(null);
  const saveError = signal<string | null>(null);
  const saveNotice = signal<string | null>(null);

  const modelsLoading = signal(false);
  const modelsError = signal<string | null>(null);
  const modelsNotice = signal<string | null>(null);
  const models = signal<LocalSpeechModelDto[]>([]);
  const modelBusyId = signal<string | null>(null);
  const modelErrors = signal<Record<string, ModelActionError>>({});
  const permissionDenied = signal(false);

  const config = signal<SpeechConfigDto | null>(null);
  const openaiBaseUrlDraft = signal("");
  const openaiSttModelDraft = signal("");
  const openaiTtsModelDraft = signal("");
  const openaiTtsVoiceDraft = signal("");
  // Write-only API key draft: cleared immediately after submission and never displayed back.
  const openaiApiKeyDraft = signal("");
  const openaiBaseUrlError = signal<string | null>(null);
  const openaiModelError = signal<string | null>(null);

  const activeHost = () => {
    const hosts = hostsMirror();
    if (props.hostId !== undefined) {
      if (!props.hostId) return null;
      const target = hosts.find((h) => h.hostId === props.hostId);
      return target && target.state === "connected" ? target : null;
    }
    return hosts.find((h) => h.state === "connected") ?? null;
  };
  const hasClientSource = () => Boolean(props.client || activeHost());

  const currentFeatures = (): HostServerFeaturesDto | null => {
    if (props.client) return props.client.getServerFeatures();
    return activeHost()?.serverFeatures ?? null;
  };
  const speechConfigSupported = () => resolveSpeechSettingsSupported(currentFeatures());

  const providerItems = () => [
    { value: "local", title: t("voice.settings.providerLocal") },
    { value: "openai", title: t("voice.settings.providerOpenai") },
  ];

  const withClient = async <T,>(
    fn: (client: SpeechSettingsClient) => Promise<T>,
  ): Promise<T | null> => {
    if (props.client) return fn(props.client);
    const host = activeHost();
    if (!host) return null;
    let handle: { client: SpeechSettingsClient; dispose: () => void };
    try {
      handle = createHostSpeechSettingsClient(host.hostId);
    } catch {
      return null;
    }
    try {
      return await fn(handle.client);
    } finally {
      handle.dispose();
    }
  };

  const applyConfigSnapshot = (next: SpeechConfigDto) => {
    config.set(next);
    openaiBaseUrlDraft.set(next.openaiBaseUrl);
    openaiSttModelDraft.set(next.openaiSttModel);
    openaiTtsModelDraft.set(next.openaiTtsModel);
    openaiTtsVoiceDraft.set(next.openaiTtsVoice);
    openaiBaseUrlError.set(null);
    openaiModelError.set(null);
  };

  let loadSeq = 0;
  let hostSeq = 0;
  let disposed = false;

  cleanup(() => {
    disposed = true;
    loadSeq += 1;
    hostSeq += 1;
    // Never let a write-only key draft linger past unmount.
    openaiApiKeyDraft.set("");
  });

  const refreshConfig = async (seq: number) => {
    if (!hasClientSource()) return;
    loading.set(true);
    configError.set(null);
    try {
      const next = await withClient((client) => client.getSpeechConfig());
      if (!next || disposed || seq !== loadSeq) return;
      applyConfigSnapshot(next);
    } catch (err) {
      if (disposed || seq !== loadSeq) return;
      configError.set(t("voice.settings.loadFailed", { error: safeSpeechErrorText(err) }));
    } finally {
      if (!disposed && seq === loadSeq) {
        loading.set(false);
      }
    }
  };

  const refreshModels = async (seq: number) => {
    if (!hasClientSource()) return;
    modelsLoading.set(true);
    modelsError.set(null);
    try {
      const res = await withClient((client) => client.listLocalSpeechModels());
      if (!res || disposed || seq !== loadSeq) return;
      if (res.error) {
        if (isPermissionDeniedError(res.error)) {
          permissionDenied.set(true);
        }
        modelsError.set(t("voice.settings.modelsLoadFailed", { error: safeSpeechErrorText(res.error) }));
      }
      models.set(res.models);
    } catch (err) {
      if (disposed || seq !== loadSeq) return;
      if (isPermissionDeniedError(err)) {
        permissionDenied.set(true);
      }
      modelsError.set(t("voice.settings.modelsLoadFailed", { error: safeSpeechErrorText(err) }));
    } finally {
      if (!disposed && seq === loadSeq) {
        modelsLoading.set(false);
      }
    }
  };

  const refreshAll = async (resetPermissionFlag = false) => {
    if (!hasClientSource()) return;
    if (resetPermissionFlag) {
      permissionDenied.set(false);
      modelErrors.set({});
    }
    const seq = ++loadSeq;
    await Promise.all([refreshConfig(seq), refreshModels(seq)]);
  };

  effect(() => {
    const sourceKey = props.client ? "__injected__" : activeHost()?.hostId ?? null;
    hostSeq += 1;
    const seq = hostSeq;
    if (sourceKey) {
      queueMicrotask(() => {
        if (disposed || seq !== hostSeq) return;
        saving.set(false);
        modelBusyId.set(null);
        void refreshAll(true);
      });
    } else {
      queueMicrotask(() => {
        if (disposed || seq !== hostSeq) return;
        saving.set(false);
        modelBusyId.set(null);
        config.set(null);
        models.set([]);
        configError.set(null);
        saveError.set(null);
        saveNotice.set(null);
        modelsError.set(null);
        modelsNotice.set(null);
        modelErrors.set({});
        permissionDenied.set(false);
        openaiApiKeyDraft.set("");
      });
    }
  });

  const applyPatch = async (patch: SpeechConfigPatchInputDto, customNotice?: string) => {
    if (saving() || !hasClientSource() || !speechConfigSupported()) return;
    const seq = hostSeq;
    const prevConfig = config();
    // Optimistically reflect boolean toggle changes immediately, rolling back on RPC error.
    if (
      prevConfig &&
      (typeof patch.dictationEnabled === "boolean" ||
        typeof patch.voiceEnabled === "boolean")
    ) {
      applyConfigSnapshot({
        ...prevConfig,
        ...(typeof patch.dictationEnabled === "boolean"
          ? { dictationEnabled: patch.dictationEnabled }
          : {}),
        ...(typeof patch.voiceEnabled === "boolean"
          ? { voiceEnabled: patch.voiceEnabled }
          : {}),
      });
    }
    saving.set(true);
    saveError.set(null);
    saveNotice.set(null);
    try {
      const updated = await withClient((client) => client.updateSpeechConfig(patch));
      if (!updated || disposed || seq !== hostSeq) return;
      applyConfigSnapshot(updated);
      if (patch.openaiApiKey !== undefined || patch.clearOpenaiApiKey) {
        openaiApiKeyDraft.set("");
      }
      saveNotice.set(customNotice ?? t("voice.settings.savedNotice"));
    } catch (err) {
      if (disposed || seq !== hostSeq) return;
      if (prevConfig) applyConfigSnapshot(prevConfig);
      saveError.set(t("voice.settings.updateFailed", { error: safeSpeechErrorText(err) }));
    } finally {
      if (!disposed && seq === hostSeq) saving.set(false);
    }
  };

  const handleSaveOpenai = async () => {
    if (saving() || !speechConfigSupported()) return;
    const normalizedUrl = validateOpenaiBaseUrl(openaiBaseUrlDraft());
    const sttModel = openaiSttModelDraft().trim();
    const ttsModel = openaiTtsModelDraft().trim();
    const ttsVoice = openaiTtsVoiceDraft().trim();

    let hasValidationError = false;
    if (!normalizedUrl) {
      openaiBaseUrlError.set(t("voice.settings.openaiBaseUrlError"));
      hasValidationError = true;
    } else {
      openaiBaseUrlError.set(null);
    }

    if (!sttModel || !ttsModel || !ttsVoice) {
      openaiModelError.set(t("voice.settings.openaiModelEmptyError"));
      hasValidationError = true;
    } else {
      openaiModelError.set(null);
    }

    if (hasValidationError) return;

    const keyInput = openaiApiKeyDraft().trim();
    const patch: SpeechConfigPatchInputDto = {
      openaiBaseUrl: normalizedUrl,
      openaiSttModel: sttModel,
      openaiTtsModel: ttsModel,
      openaiTtsVoice: ttsVoice,
    };
    if (keyInput.length > 0) {
      patch.openaiApiKey = keyInput;
    }
    await applyPatch(patch);
  };

  const handleClearApiKey = async () => {
    await applyPatch({ clearOpenaiApiKey: true }, t("voice.settings.openaiKeyClearedNotice"));
  };

  const clearModelError = (modelId: string) => {
    modelErrors.update((prev) => {
      if (!prev[modelId]) return prev;
      const next = { ...prev };
      delete next[modelId];
      return next;
    });
  };

  const setModelError = (modelId: string, kind: "download" | "delete", message: string) => {
    modelErrors.update((prev) => ({
      ...prev,
      [modelId]: { kind, message },
    }));
  };

  const handleDownloadModel = async (model: LocalSpeechModelDto) => {
    if (modelBusyId() || permissionDenied() || !hasClientSource()) return;
    const seq = hostSeq;
    modelBusyId.set(model.id);
    modelsNotice.set(null);
    clearModelError(model.id);
    try {
      const res = await withClient((client) => client.downloadLocalSpeechModel(model.id));
      if (!res || disposed || seq !== hostSeq) return;
      if (!res.ok) {
        const rawErr = res.error ?? "download failed";
        if (isPermissionDeniedError(rawErr)) {
          permissionDenied.set(true);
          setModelError(model.id, "download", t("voice.settings.permissionDeniedInline"));
        } else {
          setModelError(
            model.id,
            "download",
            t("voice.settings.downloadFailed", {
              name: model.name,
              error: safeSpeechErrorText(rawErr),
            }),
          );
        }
        return;
      }
      if (res.model) {
        const nextModel = res.model;
        models.update((list) => list.map((item) => (item.id === nextModel.id ? nextModel : item)));
      } else {
        await refreshModels(++loadSeq);
      }
      if (disposed || seq !== hostSeq) return;
      modelsNotice.set(t("voice.settings.downloadSuccessNotice", { name: model.name }));
    } catch (err) {
      if (disposed || seq !== hostSeq) return;
      if (isPermissionDeniedError(err)) {
        permissionDenied.set(true);
        setModelError(model.id, "download", t("voice.settings.permissionDeniedInline"));
      } else {
        setModelError(
          model.id,
          "download",
          t("voice.settings.downloadFailed", {
            name: model.name,
            error: safeSpeechErrorText(err),
          }),
        );
      }
    } finally {
      if (!disposed && seq === hostSeq) modelBusyId.set(null);
    }
  };

  const executeDeleteModel = async (model: LocalSpeechModelDto) => {
    if (modelBusyId() || permissionDenied() || !hasClientSource()) return;
    const seq = hostSeq;
    modelBusyId.set(model.id);
    modelsNotice.set(null);
    clearModelError(model.id);
    try {
      const res = await withClient((client) => client.deleteLocalSpeechModel(model.id));
      if (!res || disposed || seq !== hostSeq) return;
      if (!res.ok) {
        const rawErr = res.error ?? "delete failed";
        if (isPermissionDeniedError(rawErr)) {
          permissionDenied.set(true);
          setModelError(model.id, "delete", t("voice.settings.permissionDeniedInline"));
        } else {
          setModelError(
            model.id,
            "delete",
            t("voice.settings.deleteFailed", {
              name: model.name,
              error: safeSpeechErrorText(rawErr),
            }),
          );
        }
        return;
      }
      if (res.model) {
        const nextModel = res.model;
        models.update((list) => list.map((item) => (item.id === nextModel.id ? nextModel : item)));
      } else {
        models.update((list) =>
          list.map((item) =>
            item.id === model.id
              ? { ...item, status: "not_downloaded", progress: null, error: null }
              : item,
          ),
        );
      }
      modelsNotice.set(t("voice.settings.deleteSuccessNotice", { name: model.name }));
    } catch (err) {
      if (disposed || seq !== hostSeq) return;
      if (isPermissionDeniedError(err)) {
        permissionDenied.set(true);
        setModelError(model.id, "delete", t("voice.settings.permissionDeniedInline"));
      } else {
        setModelError(
          model.id,
          "delete",
          t("voice.settings.deleteFailed", {
            name: model.name,
            error: safeSpeechErrorText(err),
          }),
        );
      }
    } finally {
      if (!disposed && seq === hostSeq) modelBusyId.set(null);
    }
  };

  const handleRequestDeleteModel = async (model: LocalSpeechModelDto) => {
    if (modelBusyId() || permissionDenied() || !hasClientSource()) return;
    const seq = hostSeq;
    const result = await AlertDialog.show({
      title: t("voice.settings.deleteConfirmTitle"),
      description: t("voice.settings.deleteConfirmBody", {
        name: model.name,
        id: model.id,
      }),
      actions: [
        { id: "cancel", label: t("voice.settings.cancelAction"), role: "cancel" },
        { id: "delete", label: t("voice.settings.deleteConfirmAction"), role: "destructive" },
      ],
    });
    if (result.action !== "delete" || disposed || seq !== hostSeq) return;
    await executeDeleteModel(model);
  };

  return (
    <Surface
      testID={props.testID ?? "speech-settings-section"}
      variant="card"
      class="gap-4 p-4"
    >
      <View class="flex-row flex-wrap items-start justify-between gap-2">
        <View class="min-w-0 flex-1 gap-0.5">
          <Text role="header" class="text-sm font-semibold text-foreground">
            {t("voice.settings.heading")}
          </Text>
          <Text class="text-xs text-muted-foreground">{t("voice.settings.desc")}</Text>
        </View>
        {() =>
          hasClientSource() ? (
            <Button
              testID="speech-settings-refresh-btn"
              variant="outline"
              size="sm"
              loading={loading() || modelsLoading()}
              onPress={() => void refreshAll(true)}
            >
              {t("voice.settings.refreshAction")}
            </Button>
          ) : null
        }
      </View>

      {() => {
        if (!hasClientSource()) {
          return (
            <Text testID="speech-no-host-note" class="text-xs text-muted-foreground">
              {t("voice.settings.noHostNote")}
            </Text>
          );
        }

        const cfg = config();
        const supported = speechConfigSupported();
        const controlsDisabled = !supported || saving() || loading() || !cfg;

        return (
          <View class="gap-4">
            {() =>
              !supported ? (
                <Surface
                  testID="speech-unsupported-note"
                  variant="muted"
                  class="flex-row items-start gap-2 p-3"
                >
                  <Icon name="info" size="sm" tone="warning" />
                  <Text class="min-w-0 flex-1 text-xs text-warning">
                    {t("voice.settings.unsupportedNote")}
                  </Text>
                </Surface>
              ) : null
            }

            {() =>
              loading() && !cfg ? (
                <View
                  testID="speech-settings-loading"
                  role="status"
                  class="flex-row items-center gap-2 py-2"
                >
                  <Spinner size="sm" />
                  <Text class="text-xs text-muted-foreground">{t("voice.settings.loading")}</Text>
                </View>
              ) : null
            }

            {() =>
              configError() ? (
                <Surface
                  testID="speech-config-error-banner"
                  variant="muted"
                  class="flex-row flex-wrap items-center justify-between gap-2 p-3"
                >
                  <View class="min-w-0 flex-1 flex-row items-center gap-2" role="alert">
                    <Icon name="alert-circle" size="sm" tone="destructive" />
                    <Text class="min-w-0 flex-1 text-xs text-destructive">{configError()}</Text>
                  </View>
                  <Button
                    testID="speech-config-retry-btn"
                    variant="outline"
                    size="sm"
                    onPress={() => void refreshAll(false)}
                  >
                    {t("voice.settings.retryAction")}
                  </Button>
                </Surface>
              ) : null
            }

            {() =>
              cfg ? (
                <View class="gap-4">
                  {/* Dictation configuration */}
                  <View class="gap-3">
                    <Text role="header" class="text-xs font-semibold uppercase text-muted-foreground">
                      {t("voice.settings.dictationHeading")}
                    </Text>
                    <Field
                      label={t("voice.settings.dictationEnabledLabel")}
                      description={t("voice.settings.dictationEnabledDesc")}
                      loading={saving()}
                      disabled={!supported}
                    >
                      <Switch
                        testID="speech-dictation-enabled-switch"
                        size="sm"
                        checked={cfg.dictationEnabled}
                        disabled={controlsDisabled}
                        accessibilityLabel={t("voice.settings.dictationEnabledLabel")}
                        onChange={({ checked }) => void applyPatch({ dictationEnabled: checked })}
                      />
                    </Field>
                    <View class="max-w-xs">
                      <Field
                        label={t("voice.settings.dictationProviderLabel")}
                        loading={saving()}
                        disabled={!supported}
                      >
                        <Select
                          testID="speech-dictation-provider-select"
                          size="sm"
                          items={providerItems()}
                          value={normalizeProvider(cfg.dictationProvider)}
                          disabled={controlsDisabled}
                          accessibilityLabel={t("voice.settings.dictationProviderLabel")}
                          onChange={({ value }) => {
                            if (!value || value === normalizeProvider(cfg.dictationProvider)) return;
                            void applyPatch({ dictationProvider: value });
                          }}
                        />
                      </Field>
                    </View>
                  </View>

                  <Separator />

                  {/* Realtime Voice configuration */}
                  <View class="gap-3">
                    <Text role="header" class="text-xs font-semibold uppercase text-muted-foreground">
                      {t("voice.settings.voiceHeading")}
                    </Text>
                    <Field
                      label={t("voice.settings.voiceEnabledLabel")}
                      description={t("voice.settings.voiceEnabledDesc")}
                      loading={saving()}
                      disabled={!supported}
                    >
                      <Switch
                        testID="speech-voice-enabled-switch"
                        size="sm"
                        checked={cfg.voiceEnabled}
                        disabled={controlsDisabled}
                        accessibilityLabel={t("voice.settings.voiceEnabledLabel")}
                        onChange={({ checked }) => void applyPatch({ voiceEnabled: checked })}
                      />
                    </Field>
                    <View class="flex-row flex-wrap gap-3">
                      <View class="min-w-44 flex-1">
                        <Field
                          label={t("voice.settings.voiceTurnDetectionLabel")}
                          loading={saving()}
                          disabled={!supported}
                        >
                          <Select
                            testID="speech-voice-vad-select"
                            size="sm"
                            items={providerItems()}
                            value={normalizeProvider(cfg.voiceTurnDetection)}
                            disabled={controlsDisabled}
                            accessibilityLabel={t("voice.settings.voiceTurnDetectionLabel")}
                            onChange={({ value }) => {
                              if (!value || value === normalizeProvider(cfg.voiceTurnDetection)) return;
                              void applyPatch({ voiceTurnDetection: value });
                            }}
                          />
                        </Field>
                      </View>
                      <View class="min-w-44 flex-1">
                        <Field
                          label={t("voice.settings.voiceSttLabel")}
                          loading={saving()}
                          disabled={!supported}
                        >
                          <Select
                            testID="speech-voice-stt-select"
                            size="sm"
                            items={providerItems()}
                            value={normalizeProvider(cfg.voiceStt)}
                            disabled={controlsDisabled}
                            accessibilityLabel={t("voice.settings.voiceSttLabel")}
                            onChange={({ value }) => {
                              if (!value || value === normalizeProvider(cfg.voiceStt)) return;
                              void applyPatch({ voiceStt: value });
                            }}
                          />
                        </Field>
                      </View>
                      <View class="min-w-44 flex-1">
                        <Field
                          label={t("voice.settings.voiceTtsLabel")}
                          loading={saving()}
                          disabled={!supported}
                        >
                          <Select
                            testID="speech-voice-tts-select"
                            size="sm"
                            items={providerItems()}
                            value={normalizeProvider(cfg.voiceTts)}
                            disabled={controlsDisabled}
                            accessibilityLabel={t("voice.settings.voiceTtsLabel")}
                            onChange={({ value }) => {
                              if (!value || value === normalizeProvider(cfg.voiceTts)) return;
                              void applyPatch({ voiceTts: value });
                            }}
                          />
                        </Field>
                      </View>
                    </View>
                  </View>

                  <Separator />

                  {/* OpenAI provider settings */}
                  <View class="gap-3">
                    <View class="gap-0.5">
                      <Text role="header" class="text-xs font-semibold uppercase text-muted-foreground">
                        {t("voice.settings.openaiHeading")}
                      </Text>
                      <Text class="text-xs text-muted-foreground">
                        {t("voice.settings.openaiDesc")}
                      </Text>
                    </View>

                    <Field
                      label={t("voice.settings.openaiBaseUrlLabel")}
                      error={openaiBaseUrlError() ?? undefined}
                      loading={saving()}
                      disabled={!supported}
                    >
                      <Input
                        testID="speech-openai-base-url-input"
                        size="sm"
                        value={openaiBaseUrlDraft()}
                        placeholder={t("voice.settings.openaiBaseUrlPlaceholder")}
                        disabled={controlsDisabled}
                        onChange={({ value }) => {
                          openaiBaseUrlDraft.set(value);
                          if (openaiBaseUrlError()) openaiBaseUrlError.set(null);
                        }}
                      />
                    </Field>

                    <View class="flex-row flex-wrap gap-3">
                      <View class="min-w-40 flex-1">
                        <Field
                          label={t("voice.settings.openaiSttModelLabel")}
                          error={openaiModelError() ?? undefined}
                          loading={saving()}
                          disabled={!supported}
                        >
                          <Input
                            testID="speech-openai-stt-model-input"
                            size="sm"
                            value={openaiSttModelDraft()}
                            placeholder={t("voice.settings.openaiSttModelPlaceholder")}
                            disabled={controlsDisabled}
                            onChange={({ value }) => {
                              openaiSttModelDraft.set(value);
                              if (openaiModelError()) openaiModelError.set(null);
                            }}
                          />
                        </Field>
                      </View>
                      <View class="min-w-40 flex-1">
                        <Field
                          label={t("voice.settings.openaiTtsModelLabel")}
                          loading={saving()}
                          disabled={!supported}
                        >
                          <Input
                            testID="speech-openai-tts-model-input"
                            size="sm"
                            value={openaiTtsModelDraft()}
                            placeholder={t("voice.settings.openaiTtsModelPlaceholder")}
                            disabled={controlsDisabled}
                            onChange={({ value }) => {
                              openaiTtsModelDraft.set(value);
                              if (openaiModelError()) openaiModelError.set(null);
                            }}
                          />
                        </Field>
                      </View>
                      <View class="min-w-36 flex-1">
                        <Field
                          label={t("voice.settings.openaiTtsVoiceLabel")}
                          loading={saving()}
                          disabled={!supported}
                        >
                          <Input
                            testID="speech-openai-tts-voice-input"
                            size="sm"
                            value={openaiTtsVoiceDraft()}
                            placeholder={t("voice.settings.openaiTtsVoicePlaceholder")}
                            disabled={controlsDisabled}
                            onChange={({ value }) => {
                              openaiTtsVoiceDraft.set(value);
                              if (openaiModelError()) openaiModelError.set(null);
                            }}
                          />
                        </Field>
                      </View>
                    </View>

                    <View class="gap-2">
                      <View class="flex-row flex-wrap items-center gap-2">
                        <Badge
                          testID="speech-openai-key-status-badge"
                          size="sm"
                          variant={cfg.openaiApiKeyConfigured ? "secondary" : "outline"}
                        >
                          {cfg.openaiApiKeyConfigured
                            ? t("voice.settings.openaiApiKeyConfigured")
                            : t("voice.settings.openaiApiKeyNotConfigured")}
                        </Badge>
                      </View>
                      <Field
                        label={t("voice.settings.openaiApiKeyLabel")}
                        description={t("voice.settings.openaiApiKeyDesc")}
                        loading={saving()}
                        disabled={!supported}
                      >
                        <Input
                          testID="speech-openai-api-key-input"
                          size="sm"
                          masked
                          value={openaiApiKeyDraft()}
                          placeholder={t("voice.settings.openaiApiKeyPlaceholder")}
                          disabled={controlsDisabled}
                          onChange={({ value }) => openaiApiKeyDraft.set(value)}
                        />
                      </Field>
                      <View class="flex-row flex-wrap items-center gap-2">
                        <Button
                          testID="speech-openai-save-btn"
                          variant="primary"
                          size="sm"
                          loading={saving()}
                          disabled={controlsDisabled}
                          onPress={() => void handleSaveOpenai()}
                        >
                          {t("voice.settings.openaiSaveAction")}
                        </Button>
                        <Button
                          testID="speech-openai-clear-key-btn"
                          variant="outline"
                          size="sm"
                          disabled={controlsDisabled || !cfg.openaiApiKeyConfigured}
                          onPress={() => void handleClearApiKey()}
                        >
                          {t("voice.settings.openaiClearKeyAction")}
                        </Button>
                      </View>
                    </View>
                  </View>

                  {() =>
                    saveNotice() ? (
                      <Text testID="speech-save-notice" role="status" class="text-xs text-success">
                        {saveNotice()}
                      </Text>
                    ) : null
                  }
                  {() =>
                    saveError() ? (
                      <View
                        testID="speech-save-error"
                        role="alert"
                        class="flex-row items-center gap-1.5"
                      >
                        <Icon name="alert-circle" size="sm" tone="destructive" />
                        <Text class="min-w-0 flex-1 text-xs text-destructive">{saveError()}</Text>
                      </View>
                    ) : null
                  }
                </View>
              ) : null
            }

            <Separator />

            {/* Local speech models management */}
            <View class="gap-3">
              <View class="gap-0.5">
                <Text role="header" class="text-xs font-semibold uppercase text-muted-foreground">
                  {t("voice.settings.modelsHeading")}
                </Text>
                <Text class="text-xs text-muted-foreground">{t("voice.settings.modelsDesc")}</Text>
              </View>

              {() =>
                permissionDenied() ? (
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
                ) : null
              }

              {() =>
                modelsError() ? (
                  <Surface
                    testID="speech-models-error-banner"
                    variant="muted"
                    class="flex-row flex-wrap items-center justify-between gap-2 p-3"
                  >
                    <View class="min-w-0 flex-1 flex-row items-center gap-2" role="alert">
                      <Icon name="alert-circle" size="sm" tone="destructive" />
                      <Text class="min-w-0 flex-1 text-xs text-destructive">{modelsError()}</Text>
                    </View>
                    <Button
                      testID="speech-models-retry-btn"
                      variant="outline"
                      size="sm"
                      onPress={() => void refreshAll(false)}
                    >
                      {t("voice.settings.retryAction")}
                    </Button>
                  </Surface>
                ) : null
              }

              {() => {
                const list = models();
                if (list.length === 0) {
                  return modelsLoading() ? (
                    <View class="flex-row items-center gap-2 py-1" role="status">
                      <Spinner size="sm" />
                      <Text class="text-xs text-muted-foreground">{t("voice.settings.loading")}</Text>
                    </View>
                  ) : (
                    <Text testID="speech-models-empty" class="text-xs text-muted-foreground">
                      {t("voice.settings.modelsEmpty")}
                    </Text>
                  );
                }

                return (
                  <View class="gap-2">
                    {list.map((model) => {
                      const statusMeta = modelStatusMeta(model.status);
                      const rowError = modelErrors()[model.id] ?? null;
                      const isBusy = modelBusyId() === model.id;
                      const isDownloading = model.status === "downloading" || isBusy;
                      const canDownload = model.status !== "ready" && model.status !== "downloading";
                      const canDelete = model.status === "ready" || model.status === "error";
                      const showProgress =
                        model.status === "downloading" &&
                        model.progress !== null &&
                        model.progress !== undefined;

                      return (
                        <View
                          testID={`speech-model-row-${model.id}`}
                          class="gap-2 rounded-(--radius) border border-border bg-muted/40 px-3 py-2.5"
                        >
                          <View class="flex-row flex-wrap items-center justify-between gap-2">
                            <View class="min-w-0 flex-1 gap-1">
                              <View class="flex-row flex-wrap items-center gap-2">
                                <Text class="text-sm font-medium text-foreground">{model.name}</Text>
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
                                <Text class="text-xs text-muted-foreground">{model.id}</Text>
                                <Text
                                  testID={`speech-model-size-${model.id}`}
                                  class="text-xs text-muted-foreground tabular-nums"
                                >
                                  {formatModelSize(model.sizeBytes)}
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

                            <View class="flex-row flex-wrap items-center gap-1.5">
                              {canDownload ? (
                                <Button
                                  testID={`speech-model-download-${model.id}`}
                                  variant="outline"
                                  size="sm"
                                  loading={isBusy}
                                  disabled={Boolean(modelBusyId()) || permissionDenied()}
                                  accessibilityLabel={t("voice.settings.downloadAriaLabel", {
                                    name: model.name,
                                  })}
                                  onPress={() => void handleDownloadModel(model)}
                                >
                                  <View class="flex-row items-center gap-1">
                                    <Icon name="download" size="sm" tone="foreground" />
                                    <Text class="text-xs font-medium text-foreground">
                                      {isDownloading
                                        ? t("voice.settings.downloadingLabel")
                                        : t("voice.settings.downloadAction")}
                                    </Text>
                                  </View>
                                </Button>
                              ) : null}

                              {canDelete ? (
                                <Button
                                  testID={`speech-model-delete-${model.id}`}
                                  variant="destructive"
                                  size="sm"
                                  disabled={Boolean(modelBusyId()) || permissionDenied()}
                                  accessibilityLabel={t("voice.settings.deleteAriaLabel", {
                                    name: model.name,
                                  })}
                                  onPress={() => void handleRequestDeleteModel(model)}
                                >
                                  <View class="flex-row items-center gap-1">
                                    <Icon name="trash" size="sm" tone="primary-foreground" />
                                    <Text class="text-xs font-medium text-primary-foreground">
                                      {t("voice.settings.deleteAction")}
                                    </Text>
                                  </View>
                                </Button>
                              ) : null}
                            </View>
                          </View>

                          {model.status === "error" && model.error ? (
                            <Text
                              testID={`speech-model-daemon-error-${model.id}`}
                              role="alert"
                              class="text-xs text-destructive"
                            >
                              {safeSpeechErrorText(model.error)}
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
                              {!permissionDenied() ? (
                                <Button
                                  testID={`speech-model-retry-${model.id}`}
                                  variant="outline"
                                  size="sm"
                                  disabled={Boolean(modelBusyId())}
                                  onPress={() =>
                                    void (rowError.kind === "download"
                                      ? handleDownloadModel(model)
                                      : executeDeleteModel(model))
                                  }
                                >
                                  {t("voice.settings.retryAction")}
                                </Button>
                              ) : null}
                            </View>
                          ) : null}
                        </View>
                      );
                    })}
                  </View>
                );
              }}

              {() =>
                modelsNotice() ? (
                  <Text testID="speech-models-notice" role="status" class="text-xs text-success">
                    {modelsNotice()}
                  </Text>
                ) : null
              }
            </View>
          </View>
        );
      }}
    </Surface>
  );
}
