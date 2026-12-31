import { expect, open, test } from "nsh/test";
import os from "os";
import process from "process";
import { FIXTURE_DICTATION_KEY } from "./DictationFixture";
import { VOICE_FIXTURE_MODE_KEY } from "./RealtimeVoiceTestFixture";
import { SPEECH_FIXTURE_MODE_KEY } from "./SpeechSettingsTestFixture";

function shotDir(): string {
  return process.env.LYREL_VISUAL_CAPTURE_DIR || ".nsh/slice7-screenshots";
}

function sep(): string {
  return os.platform() === "windows" ? "\\" : "/";
}

async function captureIfGraphical(
  app: Awaited<ReturnType<typeof open>>,
  fileName: string,
): Promise<boolean> {
  const dir = shotDir();
  try {
    const bytes = await app.screenshot(`${dir}${sep()}${fileName}`);
    return bytes.byteLength > 0;
  } catch (err) {
    const msg = String(err);
    if (msg.includes("needs a real platform")) {
      return false;
    }
    if (msg.includes("os error 3") || msg.includes("os error 2")) {
      // Directory not pre-created: capture in memory to verify rendering without failing.
      const bytes = await app.screenshot();
      return bytes.byteLength > 0;
    }
    throw err;
  }
}

test("Visual capture: Composer Dictation (Light/Normal recording, Dark/Reduced static dot, Light/Normal error+retry)", async () => {
  const appLight = await open("./DictationFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 760,
    colorScheme: "light",
    reducedMotion: false,
    locale: "en-US",
    storage: {
      [FIXTURE_DICTATION_KEY]: JSON.stringify({
        forceDesktop: true,
        reducedMotion: false,
        initialMode: "toggle",
        workspaceLabel: "lyrel-ade",
        cwd: "C:/repo/lyrel",
        dictationTerms: ["Agent session", "Composer", "Worktree"],
      }),
    },
  });
  await appLight.waitFor("id:dictation-mic-btn");
  await appLight.press("id:drv-seed-caret");
  await appLight.waitFor("text:draft:before  after");
  await appLight.press("id:dictation-mic-btn");
  await appLight.waitFor("id:dictation-status-panel");
  await appLight.press("id:drv-resolve-start");
  await appLight.waitFor("id:audio-level-meter-bars");
  await appLight.press("id:drv-push-level");
  await appLight.press("id:drv-emit-partial");
  await appLight.waitFor("id:dictation-partial-preview");
  await captureIfGraphical(appLight, "composer-dictation-light-normal.png");
  expect(appLight.shows("id:audio-level-meter-bars")).toBe(true);

  const appDarkReduced = await open("./DictationFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 760,
    colorScheme: "dark",
    reducedMotion: true,
    locale: "en-US",
    storage: {
      [FIXTURE_DICTATION_KEY]: JSON.stringify({
        forceDesktop: true,
        reducedMotion: true,
        initialMode: "toggle",
        workspaceLabel: "lyrel-ade",
        cwd: "C:/repo/lyrel",
        dictationTerms: ["Agent session", "Composer", "Worktree"],
      }),
    },
  });
  await appDarkReduced.waitFor("id:dictation-mic-btn");
  await appDarkReduced.press("id:dictation-mic-btn");
  await appDarkReduced.waitFor("id:dictation-status-panel");
  await appDarkReduced.press("id:drv-resolve-start");
  await appDarkReduced.waitFor("id:audio-level-meter-static-dot");
  await appDarkReduced.press("id:drv-emit-partial");
  await appDarkReduced.waitFor("id:dictation-partial-preview");
  await captureIfGraphical(appDarkReduced, "composer-dictation-dark-reduced.png");
  expect(appDarkReduced.shows("id:audio-level-meter-static-dot")).toBe(true);

  const appError = await open("./DictationFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 760,
    colorScheme: "light",
    reducedMotion: false,
    locale: "en-US",
    storage: {
      [FIXTURE_DICTATION_KEY]: JSON.stringify({
        forceDesktop: true,
        reducedMotion: false,
        initialMode: "toggle",
        appSettingsAvailable: true,
        workspaceLabel: "lyrel-ade",
        cwd: "C:/repo/lyrel",
      }),
    },
  });
  await appError.waitFor("id:dictation-mic-btn");
  await appError.press("id:dictation-mic-btn");
  await appError.waitFor("id:dictation-status-panel");
  await appError.press("id:drv-resolve-start");
  await appError.waitFor("id:audio-level-meter-bars");
  await appError.press("id:drv-emit-error-committed");
  await appError.waitFor("id:dictation-error-guidance");
  await appError.waitFor("id:dictation-committed-preview");
  await captureIfGraphical(appError, "composer-dictation-error-light-normal.png");
  expect(appError.shows("id:dictation-retry-btn")).toBe(true);
});

test("Visual capture: Realtime Voice floating panel (Light/Normal speaking, Dark/Reduced barge-in)", async () => {
  const appLight = await open("./RealtimeVoiceTestFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 820,
    colorScheme: "light",
    reducedMotion: false,
    locale: "en-US",
    storage: { [VOICE_FIXTURE_MODE_KEY]: "ready" },
  });
  await appLight.waitUntil(() =>
    appLight.texts("id:fixture-mode").join("").includes("ready=true"),
  );
  await appLight.press("id:fixture-open-voice-btn");
  await appLight.waitFor("id:realtime-voice-panel");
  await appLight.waitFor("id:voice-level-bars");
  await appLight.press("id:fixture-emit-transcript-btn");
  await appLight.press("id:fixture-emit-assistant-btn");
  await appLight.press("id:fixture-emit-speaking-btn");
  await appLight.press("id:fixture-pulse-level-btn");
  await appLight.waitUntil(() =>
    appLight.texts("id:voice-assistant-excerpt").join("").includes("voiceSessionStore"),
  );
  await captureIfGraphical(appLight, "realtime-voice-light-normal.png");
  expect(appLight.shows("id:voice-level-bars")).toBe(true);

  const appDarkReduced = await open("./RealtimeVoiceTestFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 820,
    colorScheme: "dark",
    reducedMotion: true,
    locale: "en-US",
    storage: { [VOICE_FIXTURE_MODE_KEY]: "ready" },
  });
  await appDarkReduced.waitUntil(() =>
    appDarkReduced.texts("id:fixture-mode").join("").includes("ready=true"),
  );
  await appDarkReduced.press("id:fixture-open-voice-btn");
  await appDarkReduced.waitFor("id:realtime-voice-panel");
  await appDarkReduced.waitFor("id:voice-level-reduced-indicator");
  await appDarkReduced.press("id:fixture-emit-transcript-btn");
  await appDarkReduced.press("id:fixture-emit-assistant-btn");
  await appDarkReduced.press("id:fixture-emit-interrupted-btn");
  await appDarkReduced.waitFor("id:voice-barge-in-banner");
  await captureIfGraphical(appDarkReduced, "realtime-voice-bargein-dark-reduced.png");
  expect(appDarkReduced.shows("id:voice-level-static-dot")).toBe(true);
  expect(appDarkReduced.shows("id:voice-barge-in-banner")).toBe(true);
});

test("Visual capture: SpeechSettingsSection (Light/Normal and Dark/Reduced)", async () => {
  const appLight = await open("./SpeechSettingsTestFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 1120,
    colorScheme: "light",
    reducedMotion: false,
    locale: "en-US",
    storage: { [SPEECH_FIXTURE_MODE_KEY]: "default" },
  });
  await appLight.waitFor("id:speech-settings-section");
  await appLight.waitFor("id:speech-dictation-enabled-switch");
  await appLight.waitFor("id:speech-mute-audio-switch");
  await appLight.waitFor("id:speech-site-dictation-stt");
  await appLight.waitFor("id:speech-site-voice-stt");
  await appLight.waitFor("id:speech-site-voice-tts");
  await captureIfGraphical(appLight, "speech-settings-light-normal.png");
  expect(appLight.shows("id:speech-site-dictation-stt")).toBe(true);

  await appLight.press("id:speech-site-dictation-stt");
  await appLight.waitFor("id:speech-model-row-parakeet-stt");
  await appLight.waitFor("id:speech-model-row-silero-vad");
  expect(appLight.shows("id:speech-model-row-silero-vad")).toBe(true);
  await appLight.press("id:speech-provider-cancel-btn");
  await appLight.waitUntil(() => !appLight.shows("id:speech-model-row-parakeet-stt"));

  await appLight.press("id:speech-site-voice-tts");
  await appLight.waitFor("id:speech-model-row-sherpa-tts");
  await appLight.press("id:speech-provider-cancel-btn");
  await appLight.waitUntil(() => !appLight.shows("id:speech-model-row-sherpa-tts"));

  const appDarkReduced = await open("./SpeechSettingsTestFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 1120,
    colorScheme: "dark",
    reducedMotion: true,
    locale: "en-US",
    storage: { [SPEECH_FIXTURE_MODE_KEY]: "default" },
  });
  await appDarkReduced.waitFor("id:speech-settings-section");
  await appDarkReduced.waitFor("id:speech-dictation-enabled-switch");
  await appDarkReduced.waitFor("id:speech-mute-audio-switch");
  await appDarkReduced.waitFor("id:speech-site-dictation-stt");
  await appDarkReduced.waitFor("id:speech-site-voice-stt");
  await appDarkReduced.waitFor("id:speech-site-voice-tts");
  await captureIfGraphical(appDarkReduced, "speech-settings-dark-reduced.png");
  expect(appDarkReduced.shows("id:speech-site-dictation-stt")).toBe(true);

  await appDarkReduced.press("id:speech-site-dictation-stt");
  await appDarkReduced.waitFor("id:speech-model-row-parakeet-stt");
  await appDarkReduced.waitFor("id:speech-model-row-silero-vad");
  expect(appDarkReduced.shows("id:speech-model-row-silero-vad")).toBe(true);
  await appDarkReduced.press("id:speech-provider-cancel-btn");
  await appDarkReduced.waitUntil(() => !appDarkReduced.shows("id:speech-model-row-parakeet-stt"));

  await appDarkReduced.press("id:speech-site-voice-tts");
  await appDarkReduced.waitFor("id:speech-model-row-sherpa-tts");
  await appDarkReduced.press("id:speech-provider-cancel-btn");
  await appDarkReduced.waitUntil(() => !appDarkReduced.shows("id:speech-model-row-sherpa-tts"));
});
