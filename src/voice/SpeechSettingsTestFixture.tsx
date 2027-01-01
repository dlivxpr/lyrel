import { effect, mount, Scroll, signal, Storage, Text, View, type JSX } from "nsh";
import { setLocale } from "nsh/i18n";
import type {
  HostServerFeaturesDto,
  LocalSpeechModelDto,
  SpeechConfigDto,
  SpeechConfigPatchInputDto,
} from "lyrel-native";
import {
  SpeechSettingsSection,
  type SpeechSettingsClient,
} from "./SpeechSettingsSection";

export const SPEECH_FIXTURE_MODE_KEY = "lyrel.fixture.speech.mode";

function defaultConfig(keyConfigured: boolean): SpeechConfigDto {
  return {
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
    openaiApiKeyConfigured: keyConfigured,
  };
}

function defaultModels(mode: string): LocalSpeechModelDto[] {
  return [
    {
      id: "parakeet-stt",
      name: "Parakeet STT",
      kind: "stt",
      status: mode === "model_daemon_error" ? "error" : "not_downloaded",
      sizeBytes: 620 * 1024 * 1024,
      progress: null,
      error: mode === "model_daemon_error" ? "checksum mismatch" : null,
    },
    {
      id: "sherpa-tts",
      name: "Sherpa TTS",
      kind: "tts",
      status: "downloading",
      sizeBytes: 120 * 1024 * 1024,
      progress: 45,
      error: null,
    },
    {
      id: "silero-vad",
      name: "Silero VAD",
      kind: "vad",
      status: "ready",
      sizeBytes: 2 * 1024 * 1024,
      progress: 100,
      error: null,
    },
  ];
}

export interface SpeechFixtureSurfaceProps {
  mode: string;
}

/**
 * Self-contained fixture surface for `speech_settings_e2e.test.tsx`.
 * Records every mock RPC payload in visible audit nodes so headless tests verify
 * exact wire-level mutations without reaching into component internals.
 */
export function SpeechFixtureSurface(props: SpeechFixtureSurfaceProps): JSX.Element {
  const mode = () => props.mode;
  const configState = signal<SpeechConfigDto>(
    defaultConfig(mode() === "key_configured"),
  );
  const modelsState = signal<LocalSpeechModelDto[]>(defaultModels(mode()));

  const updateCalls = signal<string[]>([]);
  const downloadCalls = signal<string[]>([]);
  const deleteCalls = signal<string[]>([]);
  let configAttempts = 0;
  let downloadAttempts = 0;

  const features = (): HostServerFeaturesDto => ({
    mcpServer: true,
    mcpServerOauth: true,
    tunnelProviders: true,
    usageSetting: true,
    usageSources: true,
    usageReportUpdates: true,
    providerUsageList: true,
    workspaceScriptManagement: true,
    workspaceScriptTunnels: true,
    speechSettings: mode() !== "legacy_host",
    workflows: true,
    tailscale: true,
    connectedClients: true,
    daemonPasswordManagement: true,
    daemonStatusRpc: true,
    terminalsSurviveRestart: true,
  });

  const mockClient: SpeechSettingsClient = {
    getServerFeatures: () => features(),
    getVoiceCapabilities: () => ({
      dictation: configState().dictationEnabled,
      voice: configState().voiceEnabled,
    }),
    async getSpeechConfig(): Promise<SpeechConfigDto> {
      if (mode() === "loading") {
        return await new Promise(() => {});
      }
      configAttempts += 1;
      if (mode() === "fetch_error_then_ok" && configAttempts === 1) {
        throw new Error("network timeout");
      }
      return { ...configState() };
    },
    async updateSpeechConfig(patch: SpeechConfigPatchInputDto): Promise<SpeechConfigDto> {
      updateCalls.update((prev) => [...prev, JSON.stringify(patch)]);
      if (mode() === "slow_save") {
        await new Promise((resolve) => setTimeout(resolve, 500));
      }
      if (mode() === "update_error") {
        throw new Error("upstream rejected key sk-testsecretkey1234567890");
      }
      const prev = configState();
      const next: SpeechConfigDto = {
        ...prev,
        dictationEnabled:
          patch.dictationEnabled !== undefined && patch.dictationEnabled !== null
            ? patch.dictationEnabled
            : prev.dictationEnabled,
        dictationProvider: patch.dictationProvider ?? prev.dictationProvider,
        voiceEnabled:
          patch.voiceEnabled !== undefined && patch.voiceEnabled !== null
            ? patch.voiceEnabled
            : prev.voiceEnabled,
        voiceTurnDetection: patch.voiceTurnDetection ?? prev.voiceTurnDetection,
        voiceStt: patch.voiceStt ?? prev.voiceStt,
        voiceTts: patch.voiceTts ?? prev.voiceTts,
        openaiBaseUrl: patch.openaiBaseUrl ?? prev.openaiBaseUrl,
        openaiSttModel: patch.openaiSttModel ?? prev.openaiSttModel,
        openaiTtsModel: patch.openaiTtsModel ?? prev.openaiTtsModel,
        openaiTtsVoice: patch.openaiTtsVoice ?? prev.openaiTtsVoice,
        openaiApiKeyConfigured:
          patch.clearOpenaiApiKey === true
            ? false
            : patch.openaiApiKey && patch.openaiApiKey.length > 0
              ? true
              : prev.openaiApiKeyConfigured,
      };
      configState.set(next);
      return { ...next };
    },
    async listLocalSpeechModels() {
      if (mode() === "loading") {
        return await new Promise(() => {});
      }
      return {
        requestId: "req_models_list",
        models: modelsState().map((m) => ({ ...m })),
        error: null,
      };
    },
    async downloadLocalSpeechModel(modelId: string) {
      downloadCalls.update((prev) => [...prev, modelId]);
      downloadAttempts += 1;
      if (mode() === "permission_denied") {
        return {
          requestId: "req_dl_denied",
          modelId,
          ok: false,
          model: null,
          error: "unauthorized: DaemonManage permission required",
        };
      }
      if (mode() === "model_error_then_ok" && downloadAttempts === 1) {
        return {
          requestId: "req_dl_err",
          modelId,
          ok: false,
          model: null,
          error: "temporary mirror timeout",
        };
      }
      let updatedModel: LocalSpeechModelDto | null = null;
      modelsState.update((list) =>
        list.map((m) => {
          if (m.id !== modelId) return m;
          updatedModel = { ...m, status: "ready", progress: 100, error: null };
          return updatedModel;
        }),
      );
      return {
        requestId: "req_dl_ok",
        modelId,
        ok: true,
        model: updatedModel,
        error: null,
      };
    },
    async deleteLocalSpeechModel(modelId: string) {
      deleteCalls.update((prev) => [...prev, modelId]);
      if (mode() === "permission_denied") {
        return {
          requestId: "req_del_denied",
          modelId,
          ok: false,
          model: null,
          error: "forbidden: missing permission daemon.manage",
        };
      }
      let updatedModel: LocalSpeechModelDto | null = null;
      modelsState.update((list) =>
        list.map((m) => {
          if (m.id !== modelId) return m;
          updatedModel = { ...m, status: "not_downloaded", progress: null, error: null };
          return updatedModel;
        }),
      );
      return {
        requestId: "req_del_ok",
        modelId,
        ok: true,
        model: updatedModel,
        error: null,
      };
    },
  };

  return (
    <Scroll class="flex-1 bg-background">
      <View class="max-w-3xl gap-4 p-4">
        <SpeechSettingsSection client={mockClient} />

        <View testID="speech-fixture-audit" class="gap-0.5">
          <Text testID="audit-updates" class="text-xs text-muted-foreground">
            {() => `COUNT=${updateCalls().length}|CALLS=${updateCalls().join(";")}`}
          </Text>
          <Text testID="audit-downloads" class="text-xs text-muted-foreground">
            {() => `DL=${downloadCalls().join(",")}`}
          </Text>
          <Text testID="audit-deletes" class="text-xs text-muted-foreground">
            {() => `DEL=${deleteCalls().join(",")}`}
          </Text>
          <Text testID="audit-key-configured" class="text-xs text-muted-foreground">
            {() => `KEY_CFG=${configState().openaiApiKeyConfigured}`}
          </Text>
        </View>
      </View>
    </Scroll>
  );
}

function SpeechFixtureApp(): JSX.Element {
  const mode = signal<string | null>(null);
  effect(() => {
    void Storage.getItem(SPEECH_FIXTURE_MODE_KEY).then((val) => {
      setLocale("en");
      mode.set(val ?? "default");
    });
  });

  return (
    <View class="flex-1 bg-background">
      {() => (mode() === null ? null : <SpeechFixtureSurface mode={mode()!} />)}
    </View>
  );
}

mount(() => SpeechFixtureApp);
