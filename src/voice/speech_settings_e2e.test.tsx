import { availableLocales, t, type TranslationKey } from "nsh/i18n";
import { expect, open, test } from "nsh/test";
import type { App } from "nsh/test";
import {
  formatModelSize,
  isPermissionDeniedError,
  resolveSpeechSettingsSupported,
  safeSpeechErrorText,
  validateOpenaiBaseUrl,
} from "./SpeechSettingsSection";
import { SPEECH_FIXTURE_MODE_KEY } from "./SpeechSettingsTestFixture";

function textOf(app: App, selector: string): string {
  return app.texts(selector).join("");
}

const VOICE_SETTINGS_CHECKS: ReadonlyArray<{
  key: TranslationKey;
  render: (locale: "en" | "zh-CN") => string;
}> = [
  { key: "voice.settings.heading", render: (locale) => t("voice.settings.heading", { locale }) },
  { key: "voice.settings.desc", render: (locale) => t("voice.settings.desc", { locale }) },
  { key: "voice.settings.noHostNote", render: (locale) => t("voice.settings.noHostNote", { locale }) },
  { key: "voice.settings.loading", render: (locale) => t("voice.settings.loading", { locale }) },
  { key: "voice.settings.retryAction", render: (locale) => t("voice.settings.retryAction", { locale }) },
  { key: "voice.settings.refreshAction", render: (locale) => t("voice.settings.refreshAction", { locale }) },
  { key: "voice.settings.loadFailed", render: (locale) => t("voice.settings.loadFailed", { locale, error: "E_TEST" }) },
  { key: "voice.settings.updateFailed", render: (locale) => t("voice.settings.updateFailed", { locale, error: "E_TEST" }) },
  { key: "voice.settings.savedNotice", render: (locale) => t("voice.settings.savedNotice", { locale }) },
  { key: "voice.settings.unsupportedNote", render: (locale) => t("voice.settings.unsupportedNote", { locale }) },
  { key: "voice.settings.dictationHeading", render: (locale) => t("voice.settings.dictationHeading", { locale }) },
  { key: "voice.settings.dictationEnabledLabel", render: (locale) => t("voice.settings.dictationEnabledLabel", { locale }) },
  { key: "voice.settings.dictationEnabledDesc", render: (locale) => t("voice.settings.dictationEnabledDesc", { locale }) },
  { key: "voice.settings.dictationProviderLabel", render: (locale) => t("voice.settings.dictationProviderLabel", { locale }) },
  { key: "voice.settings.voiceHeading", render: (locale) => t("voice.settings.voiceHeading", { locale }) },
  { key: "voice.settings.voiceEnabledLabel", render: (locale) => t("voice.settings.voiceEnabledLabel", { locale }) },
  { key: "voice.settings.voiceEnabledDesc", render: (locale) => t("voice.settings.voiceEnabledDesc", { locale }) },
  { key: "voice.settings.voiceTurnDetectionLabel", render: (locale) => t("voice.settings.voiceTurnDetectionLabel", { locale }) },
  { key: "voice.settings.voiceSttLabel", render: (locale) => t("voice.settings.voiceSttLabel", { locale }) },
  { key: "voice.settings.voiceTtsLabel", render: (locale) => t("voice.settings.voiceTtsLabel", { locale }) },
  { key: "voice.settings.providerLocal", render: (locale) => t("voice.settings.providerLocal", { locale }) },
  { key: "voice.settings.providerOpenai", render: (locale) => t("voice.settings.providerOpenai", { locale }) },
  { key: "voice.settings.openaiHeading", render: (locale) => t("voice.settings.openaiHeading", { locale }) },
  { key: "voice.settings.openaiDesc", render: (locale) => t("voice.settings.openaiDesc", { locale }) },
  { key: "voice.settings.openaiBaseUrlLabel", render: (locale) => t("voice.settings.openaiBaseUrlLabel", { locale }) },
  { key: "voice.settings.openaiBaseUrlPlaceholder", render: (locale) => t("voice.settings.openaiBaseUrlPlaceholder", { locale }) },
  { key: "voice.settings.openaiBaseUrlError", render: (locale) => t("voice.settings.openaiBaseUrlError", { locale }) },
  { key: "voice.settings.openaiSttModelLabel", render: (locale) => t("voice.settings.openaiSttModelLabel", { locale }) },
  { key: "voice.settings.openaiSttModelPlaceholder", render: (locale) => t("voice.settings.openaiSttModelPlaceholder", { locale }) },
  { key: "voice.settings.openaiTtsModelLabel", render: (locale) => t("voice.settings.openaiTtsModelLabel", { locale }) },
  { key: "voice.settings.openaiTtsModelPlaceholder", render: (locale) => t("voice.settings.openaiTtsModelPlaceholder", { locale }) },
  { key: "voice.settings.openaiTtsVoiceLabel", render: (locale) => t("voice.settings.openaiTtsVoiceLabel", { locale }) },
  { key: "voice.settings.openaiTtsVoicePlaceholder", render: (locale) => t("voice.settings.openaiTtsVoicePlaceholder", { locale }) },
  { key: "voice.settings.openaiModelEmptyError", render: (locale) => t("voice.settings.openaiModelEmptyError", { locale }) },
  { key: "voice.settings.openaiApiKeyLabel", render: (locale) => t("voice.settings.openaiApiKeyLabel", { locale }) },
  { key: "voice.settings.openaiApiKeyPlaceholder", render: (locale) => t("voice.settings.openaiApiKeyPlaceholder", { locale }) },
  { key: "voice.settings.openaiApiKeyConfigured", render: (locale) => t("voice.settings.openaiApiKeyConfigured", { locale }) },
  { key: "voice.settings.openaiApiKeyNotConfigured", render: (locale) => t("voice.settings.openaiApiKeyNotConfigured", { locale }) },
  { key: "voice.settings.openaiApiKeyDesc", render: (locale) => t("voice.settings.openaiApiKeyDesc", { locale }) },
  { key: "voice.settings.openaiSaveAction", render: (locale) => t("voice.settings.openaiSaveAction", { locale }) },
  { key: "voice.settings.openaiClearKeyAction", render: (locale) => t("voice.settings.openaiClearKeyAction", { locale }) },
  { key: "voice.settings.openaiKeyClearedNotice", render: (locale) => t("voice.settings.openaiKeyClearedNotice", { locale }) },
  { key: "voice.settings.modelsHeading", render: (locale) => t("voice.settings.modelsHeading", { locale }) },
  { key: "voice.settings.modelsDesc", render: (locale) => t("voice.settings.modelsDesc", { locale }) },
  { key: "voice.settings.modelsEmpty", render: (locale) => t("voice.settings.modelsEmpty", { locale }) },
  { key: "voice.settings.modelsLoadFailed", render: (locale) => t("voice.settings.modelsLoadFailed", { locale, error: "E_TEST" }) },
  { key: "voice.settings.modelKindStt", render: (locale) => t("voice.settings.modelKindStt", { locale }) },
  { key: "voice.settings.modelKindTts", render: (locale) => t("voice.settings.modelKindTts", { locale }) },
  { key: "voice.settings.modelKindVad", render: (locale) => t("voice.settings.modelKindVad", { locale }) },
  { key: "voice.settings.modelStatusNotDownloaded", render: (locale) => t("voice.settings.modelStatusNotDownloaded", { locale }) },
  { key: "voice.settings.modelStatusDownloading", render: (locale) => t("voice.settings.modelStatusDownloading", { locale }) },
  { key: "voice.settings.modelStatusReady", render: (locale) => t("voice.settings.modelStatusReady", { locale }) },
  { key: "voice.settings.modelStatusError", render: (locale) => t("voice.settings.modelStatusError", { locale }) },
  { key: "voice.settings.modelProgress", render: (locale) => t("voice.settings.modelProgress", { locale, percent: 42 }) },
  { key: "voice.settings.downloadAction", render: (locale) => t("voice.settings.downloadAction", { locale }) },
  { key: "voice.settings.downloadingLabel", render: (locale) => t("voice.settings.downloadingLabel", { locale }) },
  { key: "voice.settings.downloadAriaLabel", render: (locale) => t("voice.settings.downloadAriaLabel", { locale, name: "Parakeet STT" }) },
  { key: "voice.settings.downloadFailed", render: (locale) => t("voice.settings.downloadFailed", { locale, name: "Parakeet STT", error: "E_TEST" }) },
  { key: "voice.settings.downloadSuccessNotice", render: (locale) => t("voice.settings.downloadSuccessNotice", { locale, name: "Parakeet STT" }) },
  { key: "voice.settings.deleteAction", render: (locale) => t("voice.settings.deleteAction", { locale }) },
  { key: "voice.settings.deleteAriaLabel", render: (locale) => t("voice.settings.deleteAriaLabel", { locale, name: "Parakeet STT" }) },
  { key: "voice.settings.deleteConfirmTitle", render: (locale) => t("voice.settings.deleteConfirmTitle", { locale }) },
  { key: "voice.settings.deleteConfirmBody", render: (locale) => t("voice.settings.deleteConfirmBody", { locale, name: "Parakeet STT", id: "parakeet-stt" }) },
  { key: "voice.settings.deleteConfirmAction", render: (locale) => t("voice.settings.deleteConfirmAction", { locale }) },
  { key: "voice.settings.cancelAction", render: (locale) => t("voice.settings.cancelAction", { locale }) },
  { key: "voice.settings.deleteFailed", render: (locale) => t("voice.settings.deleteFailed", { locale, name: "Parakeet STT", error: "E_TEST" }) },
  { key: "voice.settings.deleteSuccessNotice", render: (locale) => t("voice.settings.deleteSuccessNotice", { locale, name: "Parakeet STT" }) },
  { key: "voice.settings.permissionDeniedNote", render: (locale) => t("voice.settings.permissionDeniedNote", { locale }) },
  { key: "voice.settings.permissionDeniedInline", render: (locale) => t("voice.settings.permissionDeniedInline", { locale }) },
  { key: "voice.settings.sizeUnknown", render: (locale) => t("voice.settings.sizeUnknown", { locale }) },
];

const SHARED_TECH_KEYS = new Set<string>([
  "voice.settings.providerOpenai",
  "voice.settings.openaiBaseUrlLabel",
  "voice.settings.openaiBaseUrlPlaceholder",
  "voice.settings.openaiSttModelPlaceholder",
  "voice.settings.openaiTtsModelPlaceholder",
  "voice.settings.openaiTtsVoicePlaceholder",
  "voice.settings.modelKindStt",
  "voice.settings.modelKindTts",
  "voice.settings.modelKindVad",
  "voice.settings.modelProgress",
  "voice.settings.sizeUnknown",
]);

test("Pure helpers: formatModelSize, validateOpenaiBaseUrl, permission detection, secret redaction", () => {
  expect(formatModelSize(null)).toBe("—");
  expect(formatModelSize(512)).toBe("512 B");
  expect(formatModelSize(2048)).toBe("2.0 KB");
  expect(formatModelSize(2 * 1024 * 1024)).toBe("2.0 MB");
  expect(formatModelSize(1.5 * 1024 * 1024 * 1024)).toBe("1.50 GB");

  expect(validateOpenaiBaseUrl("https://api.openai.com/v1/")).toBe("https://api.openai.com/v1");
  expect(validateOpenaiBaseUrl("http://127.0.0.1:8080/v1")).toBe("http://127.0.0.1:8080/v1");
  expect(validateOpenaiBaseUrl("ftp://invalid.example")).toBe(null);
  expect(validateOpenaiBaseUrl("")).toBe(null);

  expect(isPermissionDeniedError(new Error("unauthorized: DaemonManage required"))).toBe(true);
  expect(isPermissionDeniedError("forbidden: missing permission daemon.manage")).toBe(true);
  expect(isPermissionDeniedError("ERR_ACCESS_DENIED")).toBe(true);
  expect(isPermissionDeniedError("network timeout")).toBe(false);

  const scrubbed = safeSpeechErrorText("rejected Bearer abc.def.ghi and sk-secretvalue987654");
  expect(scrubbed).not.toContain("sk-secretvalue987654");
  expect(scrubbed).not.toContain("abc.def.ghi");
  expect(scrubbed).toContain("[redacted]");

  expect(resolveSpeechSettingsSupported(null)).toBe(true);
  expect(resolveSpeechSettingsSupported({
    mcpServer: true,
    mcpServerOauth: true,
    tunnelProviders: true,
    usageSetting: true,
    usageSources: true,
    usageReportUpdates: true,
    providerUsageList: true,
    workspaceScriptManagement: true,
    workspaceScriptTunnels: true,
    speechSettings: false,
    workflows: true,
    tailscale: false,
    connectedClients: false,
    daemonPasswordManagement: false,
    daemonStatusRpc: false,
    terminalsSurviveRestart: false,
  })).toBe(false);
});

test("i18n parity: every voice.settings.* key resolves cleanly in en and zh-CN with matching parameters", () => {
  const locales = availableLocales();
  expect(locales).toContain("en");
  expect(locales).toContain("zh-CN");

  for (const entry of VOICE_SETTINGS_CHECKS) {
    const enVal = entry.render("en");
    const zhVal = entry.render("zh-CN");
    expect(enVal.length).toBeGreaterThan(0);
    expect(zhVal.length).toBeGreaterThan(0);
    expect(enVal).not.toBe(`en.${entry.key}`);
    expect(zhVal).not.toBe(`zh-CN.${entry.key}`);
    if (!SHARED_TECH_KEYS.has(entry.key)) {
      expect(zhVal).not.toBe(enVal);
    }
  }
});

test("Desktop (windows): loading state, toggles, muteAudioWhileDictating, and SpeechProviderSheet hot-switching", async () => {
  const loadingApp = await open("./SpeechSettingsTestFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 900,
    storage: { [SPEECH_FIXTURE_MODE_KEY]: "loading" },
  });
  await loadingApp.waitFor("id:speech-settings-loading");

  const app = await open("./SpeechSettingsTestFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 900,
  });
  await app.waitFor("id:speech-dictation-enabled-switch");
  await app.waitFor("id:speech-mute-audio-switch");
  await app.waitFor("id:speech-site-dictation-stt");
  await app.waitFor("id:speech-voice-enabled-switch");
  await app.waitFor("id:speech-site-voice-stt");
  await app.waitFor("id:speech-site-voice-tts");
  // No outer refresh button or inline model list on the main settings card
  expect(app.shows("id:speech-settings-refresh-btn")).toBe(false);
  expect(app.shows("id:speech-model-row-parakeet-stt")).toBe(false);
  expect(textOf(app, "id:speech-site-dictation-stt")).toContain("Local · Parakeet STT");

  // Toggle Dictation off, Mute audio while dictating off, and Voice mode on.
  await app.press("id:speech-dictation-enabled-switch");
  await app.waitUntil(() =>
    textOf(app, "id:audit-updates").includes('"dictationEnabled":false'),
  );

  await app.press("id:speech-mute-audio-switch");

  await app.press("id:speech-voice-enabled-switch");
  await app.waitUntil(() =>
    textOf(app, "id:audit-updates").includes('"voiceEnabled":true'),
  );

  // Hot-switch Dictation provider from local -> openai via SpeechProviderSheet.
  await app.press("id:speech-site-dictation-stt");
  await app.waitFor("id:speech-model-row-parakeet-stt");
  await app.waitFor("OpenAI");
  await app.press("OpenAI");
  await app.waitFor("id:speech-openai-base-url-input");
  await app.press("id:speech-openai-save-btn");
  await app.waitUntil(() =>
    textOf(app, "id:audit-updates").includes('"dictationProvider":"openai"'),
  );
  await app.waitUntil(() => !app.shows("id:speech-openai-base-url-input"));

  // Hot-switch Voice STT provider from local -> openai via Listening sheet.
  await app.press("id:speech-site-voice-stt");
  await app.waitFor("OpenAI");
  await app.press("OpenAI");
  await app.waitFor("id:speech-openai-base-url-input");
  await app.press("id:speech-openai-save-btn");
  await app.waitUntil(() =>
    textOf(app, "id:audit-updates").includes('"voiceStt":"openai"'),
  );
  await app.waitFor("text:Voice settings updated.");
});

test("Desktop (windows): double-submit guard during slow config update", async () => {
  const app = await open("./SpeechSettingsTestFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 900,
    storage: { [SPEECH_FIXTURE_MODE_KEY]: "slow_save" },
  });
  await app.waitFor("id:speech-voice-enabled-switch");

  await app.press("id:speech-voice-enabled-switch");
  await app.press("id:speech-voice-enabled-switch").catch(() => {});
  await app.waitFor("text:Voice settings updated.");
  expect(textOf(app, "id:audit-updates")).toContain("COUNT=1");
});

test("Desktop (windows): OpenAI validation, write-only API key save, and clear API key", async () => {
  const app = await open("./SpeechSettingsTestFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 900,
  });
  await app.waitFor("id:speech-site-dictation-stt");
  await app.press("id:speech-site-dictation-stt");
  await app.waitFor("id:speech-dictation-provider-select");
  await app.press("OpenAI");
  await app.waitFor("id:speech-openai-base-url-input");
  await app.waitFor("text:No API key configured");

  // Invalid base URL rejected inline without sending RPC.
  await app.clear("id:speech-openai-base-url-input");
  await app.type("id:speech-openai-base-url-input", "ftp://bad.local");
  await app.press("id:speech-openai-save-btn");
  await app.waitFor("text:Enter a valid HTTP or HTTPS base URL.");
  expect(textOf(app, "id:audit-updates")).toContain("COUNT=0");

  // Valid base URL + write-only API key saves cleanly and updates badge.
  const secretKey = "sk-live-write-only-example-999";
  await app.clear("id:speech-openai-base-url-input");
  await app.type("id:speech-openai-base-url-input", "https://proxy.example.com/v1/");
  await app.type("id:speech-openai-api-key-input", secretKey);
  await app.press("id:speech-openai-save-btn");
  await app.waitUntil(() => textOf(app, "id:audit-key-configured").includes("KEY_CFG=true"));
  // Secret key must never appear anywhere in visible settings copy.
  expect(textOf(app, "id:speech-settings-section")).not.toContain(secretKey);

  // Re-open sheet -> verify badge updated and Clear API key sends explicit clearOpenaiApiKey: true.
  await app.press("id:speech-site-dictation-stt");
  await app.waitFor("text:API key configured");
  await app.press("id:speech-openai-clear-key-btn");
  await app.waitUntil(() =>
    textOf(app, "id:audit-updates").includes('"clearOpenaiApiKey":true'),
  );
  await app.waitFor("text:OpenAI API key cleared.");
});

test("Desktop (windows): fetch retry, redacted inline update error, and COMPAT(speechSettings)", async () => {
  const fetchRetryApp = await open("./SpeechSettingsTestFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 900,
    storage: { [SPEECH_FIXTURE_MODE_KEY]: "fetch_error_then_ok" },
  });
  await fetchRetryApp.waitFor("id:speech-config-error-banner");
  await fetchRetryApp.press("id:speech-config-retry-btn");
  await fetchRetryApp.waitFor("id:speech-dictation-enabled-switch");

  const errApp = await open("./SpeechSettingsTestFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 900,
    storage: { [SPEECH_FIXTURE_MODE_KEY]: "update_error" },
  });
  await errApp.waitFor("id:speech-dictation-enabled-switch");
  await errApp.press("id:speech-dictation-enabled-switch");
  await errApp.waitFor("id:speech-save-error");
  expect(textOf(errApp, "id:speech-save-error")).toContain("[redacted]");
  expect(textOf(errApp, "id:speech-save-error")).not.toContain("sk-testsecretkey1234567890");

  // COMPAT(speechSettings): false disables config controls while keeping disclosure summary rows disabled cleanly.
  const legacyApp = await open("./SpeechSettingsTestFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 900,
    storage: { [SPEECH_FIXTURE_MODE_KEY]: "legacy_host" },
  });
  await legacyApp.waitFor("id:speech-unsupported-note");
  await legacyApp.press("id:speech-dictation-enabled-switch").catch(() => {});
  expect(textOf(legacyApp, "id:audit-updates")).toContain("COUNT=0");
});

test("Desktop (windows): local models status/progress, download, delete AlertDialog cancel & confirm, retry", async () => {
  const app = await open("./SpeechSettingsTestFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 900,
  });
  await app.waitFor("id:speech-site-dictation-stt");
  await app.press("id:speech-site-dictation-stt");
  await app.waitFor("id:speech-model-row-parakeet-stt");
  await app.waitFor("id:speech-model-row-silero-vad");
  expect(textOf(app, "id:speech-model-size-silero-vad")).toContain("2.0 MB");

  // Download parakeet-stt.
  await app.press("id:speech-model-download-parakeet-stt");
  await app.waitUntil(() => textOf(app, "id:audit-downloads").includes("parakeet-stt"));
  await app.waitFor("text:Downloaded Parakeet STT.");
  expect(textOf(app, "id:speech-model-status-parakeet-stt")).toContain("Ready");

  // Delete silero-vad -> Cancel first (must NOT delete).
  const seenDialogs: Array<{ title: string; answer: string }> = [];
  app.onDialog((dialog) => {
    const answer = seenDialogs.length === 0 ? "Cancel" : "Delete model";
    seenDialogs.push({ title: dialog.title ?? "", answer });
    return answer;
  });
  await app.press("id:speech-model-delete-silero-vad");
  await app.waitUntil(() => seenDialogs.length >= 1);
  expect(seenDialogs[0].title).toBe("Delete local speech model?");
  expect(textOf(app, "id:audit-deletes")).toBe("DEL=");

  // Delete silero-vad -> Confirm deletion.
  await app.press("id:speech-model-delete-silero-vad");
  await app.waitUntil(() => textOf(app, "id:audit-deletes").includes("silero-vad"));
  expect(seenDialogs.length).toBe(2);
  expect(seenDialogs[1].title).toBe("Delete local speech model?");
  await app.waitFor("text:Deleted Silero VAD.");
  expect(textOf(app, "id:speech-model-status-silero-vad")).toContain("Not downloaded");

  // Verify TTS sheet displays sherpa-tts download progress cleanly.
  await app.press("id:speech-provider-cancel-btn");
  await app.press("id:speech-site-voice-tts");
  await app.waitFor("id:speech-model-row-sherpa-tts");
  expect(textOf(app, "id:speech-model-progress-sherpa-tts")).toContain("45%");

  // Transient download failure displays Retry button and succeeds on retry.
  const retryApp = await open("./SpeechSettingsTestFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 900,
    storage: { [SPEECH_FIXTURE_MODE_KEY]: "model_error_then_ok" },
  });
  await retryApp.waitFor("id:speech-site-dictation-stt");
  await retryApp.press("id:speech-site-dictation-stt");
  await retryApp.waitFor("id:speech-model-download-parakeet-stt");
  await retryApp.press("id:speech-model-download-parakeet-stt");
  await retryApp.waitFor("id:speech-model-retry-parakeet-stt");
  await retryApp.press("id:speech-model-retry-parakeet-stt");
  await retryApp.waitFor("text:Downloaded Parakeet STT.");
});

test("Desktop (windows): DaemonManage permission denied guidance and disabled actions", async () => {
  const app = await open("./SpeechSettingsTestFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 900,
    storage: { [SPEECH_FIXTURE_MODE_KEY]: "permission_denied" },
  });
  await app.waitFor("id:speech-site-dictation-stt");
  await app.press("id:speech-site-dictation-stt");
  await app.waitFor("id:speech-model-download-parakeet-stt");
  await app.press("id:speech-model-download-parakeet-stt");
  await app.waitFor("id:speech-permission-denied-banner");
  expect(textOf(app, "id:speech-permission-denied-banner")).toContain(
    "DaemonManage permission is required to download or delete local speech models.",
  );
  // Subsequent click on delete should be blocked while permissionDenied is active.
  await app.press("id:speech-model-delete-silero-vad").catch(() => {});
  expect(textOf(app, "id:audit-deletes")).toBe("DEL=");
});

test("Mobile (ios & android): responsive toggles, Sheet Select, download, and delete AlertDialog", async () => {
  const iosApp = await open("./SpeechSettingsTestFixture.tsx", {
    platform: "ios",
    width: 390,
    height: 844,
  });
  await iosApp.waitFor("id:speech-dictation-enabled-switch");
  await iosApp.press("id:speech-voice-enabled-switch");
  await iosApp.waitUntil(() =>
    textOf(iosApp, "id:audit-updates").includes('"voiceEnabled":true'),
  );
  await iosApp.press("id:speech-site-dictation-stt");
  await iosApp.waitFor("id:speech-dictation-provider-select");
  await iosApp.press("OpenAI");
  await iosApp.waitFor("id:speech-openai-save-btn");
  await iosApp.press("id:speech-openai-save-btn");
  await iosApp.waitUntil(() =>
    textOf(iosApp, "id:audit-updates").includes('"dictationProvider":"openai"'),
  );

  const androidApp = await open("./SpeechSettingsTestFixture.tsx", {
    platform: "android",
    width: 412,
    height: 915,
  });
  await androidApp.waitFor("id:speech-site-dictation-stt");
  await androidApp.press("id:speech-site-dictation-stt");
  await androidApp.waitFor("id:speech-model-download-parakeet-stt");
  await androidApp.press("id:speech-model-download-parakeet-stt");
  await androidApp.waitFor("text:Downloaded Parakeet STT.");
  let androidDialogTitle = "";
  androidApp.onDialog((dialog) => {
    androidDialogTitle = dialog.title ?? "";
    return "Delete model";
  });
  await androidApp.press("id:speech-model-delete-silero-vad");
  await androidApp.waitUntil(() => textOf(androidApp, "id:audit-deletes").includes("silero-vad"));
  expect(androidDialogTitle).toBe("Delete local speech model?");
  await androidApp.waitFor("text:Deleted Silero VAD.");
});

test("Desktop (windows): custom OpenAI-compatible local STT endpoint summarizes cleanly without requiring API key", async () => {
  const app = await open("./SpeechSettingsTestFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 900,
  });
  await app.waitFor("id:speech-site-dictation-stt");
  await app.press("id:speech-site-dictation-stt");
  await app.waitFor("id:speech-dictation-provider-select");
  await app.press("OpenAI");
  await app.waitFor("id:speech-openai-base-url-input");

  await app.clear("id:speech-openai-base-url-input");
  await app.type("id:speech-openai-base-url-input", "http://127.0.0.1:8080/v1");
  await app.clear("id:speech-openai-stt-model-input");
  await app.type("id:speech-openai-stt-model-input", "whisper-local-v3");
  await app.press("id:speech-openai-save-btn");

  await app.waitUntil(() =>
    textOf(app, "id:audit-updates").includes('"openaiBaseUrl":"http://127.0.0.1:8080/v1"'),
  );
  await app.waitUntil(() =>
    textOf(app, "id:speech-site-dictation-stt").includes("OpenAI-compatible · whisper-local-v3"),
  );
  expect(textOf(app, "id:speech-site-dictation-stt")).not.toContain("API key missing");
});
