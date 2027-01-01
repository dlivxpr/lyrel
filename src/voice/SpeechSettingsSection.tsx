import { cleanup, effect, signal, Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import {
  getMuteAudioWhileDictatingPref,
  hydrateMuteAudioWhileDictatingPref,
  setMuteAudioWhileDictatingPref,
} from "./outputMute";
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
  Alert,
  AlertDialog,
  Button,
  SettingsCard,
  SettingsDetailRow,
  SettingsSection,
  SettingsSwitch,
  Spinner,
} from "../ui";
import {
  SpeechProviderSheet,
  type ModelActionError,
  type SpeechSiteId,
} from "./SpeechProviderSheet";

const FALLBACK_SPEECH_CONFIG: SpeechConfigDto = {
  dictationEnabled: true,
  dictationProvider: "local",
  voiceEnabled: false,
  voiceTurnDetection: "local",
  voiceStt: "local",
  voiceTts: "local",
  openaiBaseUrl: "https://api.openai.com/v1",
  openaiSttModel: "whisper-1",
  openaiTtsModel: "tts-1",
  openaiTtsVoice: "alloy",
  openaiApiKeyConfigured: false,
};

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
  /** Optional controlled override for `Mute audio while dictating` app preference. */
  muteAudioWhileDictating?: boolean;
  /** Optional callback when `Mute audio while dictating` changes. */
  onChangeMuteAudioWhileDictating?: (enabled: boolean) => void;
  /** Optional stable test identifier. */
  testID?: string;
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

function siteLabel(siteId: SpeechSiteId): string {
  switch (siteId) {
    case "dictation.stt":
      return t("settings.voice.sites.dictationStt");
    case "voiceMode.stt":
      return t("settings.voice.sites.voiceModeStt");
    case "voiceMode.tts":
      return t("settings.voice.sites.voiceModeTts");
  }
}

function resolveDefaultLocalModelLabel(
  siteId: SpeechSiteId,
  models: readonly LocalSpeechModelDto[],
): string | null {
  const targetKind = siteId === "voiceMode.tts" ? "tts" : "stt";
  const matching = models.filter((m) => m.kind.toLowerCase() === targetKind);
  const ready = matching.find((m) => m.status === "ready");
  return ready?.name ?? matching[0]?.name ?? null;
}

function isOfficialOpenAiBaseUrl(rawUrl: string): boolean {
  const normalized = rawUrl.trim().replace(/\/+$/, "").toLowerCase();
  return (
    normalized === "https://api.openai.com/v1" ||
    normalized === "https://api.openai.com" ||
    normalized.startsWith("https://api.openai.com/")
  );
}

function summarizeSpeechSite(
  siteId: SpeechSiteId,
  cfg: SpeechConfigDto,
  models: readonly LocalSpeechModelDto[],
): string {
  const rawProvider =
    siteId === "dictation.stt"
      ? cfg.dictationProvider
      : siteId === "voiceMode.stt"
        ? cfg.voiceStt
        : cfg.voiceTts;
  const provider = rawProvider.trim().toLowerCase();
  if (provider === "openai") {
    if (siteId === "voiceMode.tts") {
      return `${t("settings.voice.providers.openaiCompatible")} · ${cfg.openaiTtsModel}`;
    }
    if (!isOfficialOpenAiBaseUrl(cfg.openaiBaseUrl)) {
      return `${t("settings.voice.providers.openaiCompatible")} · ${cfg.openaiSttModel}`;
    }
    return `${t("settings.voice.providers.openai")} · ${
      cfg.openaiApiKeyConfigured ? cfg.openaiSttModel : t("settings.voice.openai.missingKey")
    }`;
  }
  if (provider === "local" || !provider) {
    const modelLabel = resolveDefaultLocalModelLabel(siteId, models);
    return modelLabel
      ? `${t("settings.voice.providers.local")} · ${modelLabel}`
      : t("settings.voice.providers.local");
  }
  return t("settings.voice.unknownProvider", { provider: rawProvider });
}

/**
 * Paseo-aligned `SpeechSettingsSection` (Dictation card with `Dictation`,
 * `Mute audio while dictating`, and `Speech-to-text` disclosure row + Voice mode
 * card with `Voice mode`, `Listening`, and `Speaking` disclosure rows opening
 * `SpeechProviderSheet`).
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
  const activeSheetSite = signal<SpeechSiteId | null>(null);
  const muteAudioPref = signal(
    props.muteAudioWhileDictating ?? getMuteAudioWhileDictatingPref(),
  );

  void hydrateMuteAudioWhileDictatingPref()
    .then((enabled) => {
      muteAudioPref.set(enabled);
    })
    .catch(() => {});

  const muteAudioWhileDictating = () =>
    props.muteAudioWhileDictating ?? muteAudioPref();

  const handleMuteAudioChange = async (enabled: boolean) => {
    muteAudioPref.set(enabled);
    props.onChangeMuteAudioWhileDictating?.(enabled);
    await setMuteAudioWhileDictatingPref(enabled);
  };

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

  let loadSeq = 0;
  let hostSeq = 0;
  let disposed = false;

  cleanup(() => {
    disposed = true;
    loadSeq += 1;
    hostSeq += 1;
  });

  const refreshConfig = async (seq: number) => {
    if (!hasClientSource()) return;
    loading.set(true);
    configError.set(null);
    try {
      const next = await withClient((client) => client.getSpeechConfig());
      if (!next || disposed || seq !== loadSeq) return;
      config.set(next);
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
      });
    }
  });

  const applyPatch = async (
    patch: SpeechConfigPatchInputDto,
    customNotice?: string,
  ): Promise<boolean> => {
    if (saving() || !hasClientSource() || !speechConfigSupported()) return false;
    const seq = hostSeq;
    const prevConfig = config();
    if (
      prevConfig &&
      (typeof patch.dictationEnabled === "boolean" ||
        typeof patch.voiceEnabled === "boolean")
    ) {
      config.set({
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
      if (!updated || disposed || seq !== hostSeq) return false;
      config.set(updated);
      saveNotice.set(customNotice ?? t("voice.settings.savedNotice"));
      return true;
    } catch (err) {
      if (disposed || seq !== hostSeq) return false;
      if (prevConfig) config.set(prevConfig);
      saveError.set(t("voice.settings.updateFailed", { error: safeSpeechErrorText(err) }));
      return false;
    } finally {
      if (!disposed && seq === hostSeq) saving.set(false);
    }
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
    <View testID={props.testID ?? "speech-settings-section"} class="gap-4">
      {() => {
        if (!hasClientSource()) {
          return (
            <View class="gap-4">
              <SettingsSection title={t("settings.voice.dictation.title")}>
                <SettingsCard testID="voice-dictation-card">
                  <SettingsSwitch
                    testID="speech-mute-audio-switch"
                    label={t("settings.voice.dictation.muteAudio")}
                    checked={muteAudioWhileDictating()}
                    onChange={({ checked }) => void handleMuteAudioChange(checked)}
                  />
                </SettingsCard>
              </SettingsSection>
              <Alert
                testID="speech-no-host-note"
                variant="warning"
                title={t("settings.voice.offline")}
              />
            </View>
          );
        }

        const cfg = config();
        const supported = speechConfigSupported();
        const controlsDisabled = !supported || saving() || loading() || !cfg;

        return (
          <View class="gap-4">
            {!supported ? (
              <Alert
                testID="speech-unsupported-note"
                variant="warning"
                title={t("settings.voice.updateHost")}
              />
            ) : null}

            {loading() && !cfg ? (
              <View
                testID="speech-settings-loading"
                role="status"
                class="flex-row items-center gap-2 py-4"
              >
                <Spinner size="sm" />
                <Text class="text-xs text-muted-foreground">{t("voice.settings.loading")}</Text>
              </View>
            ) : null}

            {configError() ? (
              <View
                testID="speech-config-error-banner"
                role="alert"
                class="flex-row flex-wrap items-center justify-between gap-2 rounded-lg border border-destructive/40 bg-destructive/10 p-3"
              >
                <Text class="min-w-0 flex-1 text-xs text-destructive">{configError()}</Text>
                <Button
                  testID="speech-config-retry-btn"
                  variant="outline"
                  size="sm"
                  onPress={() => void refreshAll(false)}
                >
                  {t("settings.voice.retry")}
                </Button>
              </View>
            ) : null}

            {cfg ? (
              <>
                <SettingsSection title={t("settings.voice.dictation.title")} testID="voice-dictation-section">
                  <SettingsCard testID="voice-dictation-card">
                    <SettingsSwitch
                      testID="speech-dictation-enabled-switch"
                      label={t("settings.voice.dictation.enabled")}
                      hint={t("settings.voice.dictation.enabledHint")}
                      checked={cfg.dictationEnabled}
                      disabled={controlsDisabled}
                      accessibilityLabel={t("settings.voice.dictation.enabled")}
                      onChange={({ checked }) => void applyPatch({ dictationEnabled: checked })}
                    />
                    <SettingsSwitch
                      testID="speech-mute-audio-switch"
                      label={t("settings.voice.dictation.muteAudio")}
                      checked={muteAudioWhileDictating()}
                      accessibilityLabel={t("settings.voice.dictation.muteAudio")}
                      onChange={({ checked }) => void handleMuteAudioChange(checked)}
                    />
                    <SettingsDetailRow
                      testID="speech-site-dictation-stt"
                      label={t("settings.voice.sites.dictationStt")}
                      summary={summarizeSpeechSite("dictation.stt", cfg, models())}
                      disabled={!supported || loading()}
                      onPress={() => activeSheetSite.set("dictation.stt")}
                    />
                  </SettingsCard>
                </SettingsSection>

                <SettingsSection
                  title={t("settings.voice.voiceMode.title")}
                  info={t("settings.voice.voiceMode.info")}
                  testID="voice-mode-section"
                >
                  <SettingsCard testID="voice-mode-card">
                    <SettingsSwitch
                      testID="speech-voice-enabled-switch"
                      label={t("settings.voice.voiceMode.enabled")}
                      hint={t("settings.voice.voiceMode.enabledHint")}
                      checked={cfg.voiceEnabled}
                      disabled={controlsDisabled}
                      accessibilityLabel={t("settings.voice.voiceMode.enabled")}
                      onChange={({ checked }) => void applyPatch({ voiceEnabled: checked })}
                    />
                    <SettingsDetailRow
                      testID="speech-site-voice-stt"
                      label={t("settings.voice.sites.voiceModeStt")}
                      summary={summarizeSpeechSite("voiceMode.stt", cfg, models())}
                      disabled={!supported || loading()}
                      onPress={() => activeSheetSite.set("voiceMode.stt")}
                    />
                    <SettingsDetailRow
                      testID="speech-site-voice-tts"
                      label={t("settings.voice.sites.voiceModeTts")}
                      summary={summarizeSpeechSite("voiceMode.tts", cfg, models())}
                      disabled={!supported || loading()}
                      onPress={() => activeSheetSite.set("voiceMode.tts")}
                    />
                  </SettingsCard>
                </SettingsSection>
              </>
            ) : null}

            {saveNotice() ? (
              <Text testID="speech-save-notice" role="status" class="text-xs text-success">
                {saveNotice()}
              </Text>
            ) : null}
          </View>
        );
      }}

      {() =>
        saveError() && !activeSheetSite() ? (
          <Text testID="speech-save-error" role="alert" class="text-xs text-destructive">
            {saveError()}
          </Text>
        ) : null
      }

      <SpeechProviderSheet
        open={Boolean(config()) && activeSheetSite() !== null}
        siteId={activeSheetSite() ?? "dictation.stt"}
        title={siteLabel(activeSheetSite() ?? "dictation.stt")}
        config={config() ?? FALLBACK_SPEECH_CONFIG}
        models={models()}
        modelsLoading={modelsLoading()}
        modelsError={modelsError()}
        modelsNotice={modelsNotice()}
        modelBusyId={modelBusyId()}
        modelErrors={modelErrors()}
        permissionDenied={permissionDenied()}
        isOffline={!hasClientSource()}
        supported={speechConfigSupported()}
        saving={saving()}
        saveError={saveError()}
        formatSize={formatModelSize}
        validateBaseUrl={validateOpenaiBaseUrl}
        safeErrorText={safeSpeechErrorText}
        onClose={() => activeSheetSite.set(null)}
        onSave={applyPatch}
        onDownloadModel={handleDownloadModel}
        onRequestDeleteModel={handleRequestDeleteModel}
        onRetryModel={(model, kind) =>
          kind === "download"
            ? handleDownloadModel(model)
            : executeDeleteModel(model)
        }
      />
    </View>
  );
}
