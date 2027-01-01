import { expect, open, test } from "nsh/test";
import { FIXTURE_DICTATION_KEY } from "./DictationFixture";

test("Desktop (windows): default toggle dictation (state machine, caret, cancel, error/retry, insert&send, smart spacing, empty/no-audio & slash commands)", async () => {
  const app = await open("./DictationFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 800,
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

  // 1. Toggle dictation full state machine & caret injection.
  await app.waitFor("id:dictation-mic-btn");
  await app.press("id:drv-seed-caret");
  await app.waitFor("text:draft:before  after");
  await app.press("label:Start dictation");
  await app.waitFor("Requesting microphone access...");
  await app.waitUntil(() =>
    (app.texts().join("\n")).includes("Workspace: lyrel-ade") ||
    (app.texts().join("\n")).includes("prompt:Workspace: lyrel-ade"),
  );
  const promptText = app.texts().find((t) => t.startsWith("prompt:")) ?? "";
  expect(promptText).toContain("Workspace: lyrel-ade");
  expect(promptText).toContain("C:/repo/lyrel");
  expect(promptText).toContain("Agent session");
  expect(promptText).toContain("Composer");
  await app.press("id:drv-resolve-start");
  await app.waitFor("Listening");
  await app.waitFor("id:audio-level-meter-bars");
  expect(app.accessibility("id:audio-level-meter-static-dot")).toBeNull();
  expect(app.texts().find((t) => t.startsWith("start:"))).toContain("meter:1/0");
  await app.press("id:drv-push-level");
  await app.waitFor("id:audio-level-meter-elapsed");
  await app.press("id:drv-emit-partial");
  await app.waitFor("draft dictated words");
  await app.press("label:Stop dictation");
  await app.waitFor("Finalizing transcript...");
  await app.press("id:drv-emit-finish-accepted");
  await app.press("id:drv-emit-final");
  await app.waitUntil(() => app.accessibility("id:dictation-status-panel") === null);
  await app.press("id:drv-read-draft");
  await app.waitFor("text:draft:before spoken after");
  expect(app.texts().find((t) => t.startsWith("start:"))).toContain("meter:1/1");

  // 2. Cancel clears buffer and suppresses late final injection.
  await app.press("label:Start dictation");
  await app.press("id:drv-resolve-start");
  await app.waitFor("Listening");
  await app.press("id:drv-emit-partial");
  await app.waitFor("draft dictated words");
  await app.press("label:Cancel dictation");
  await app.waitUntil(() => app.accessibility("id:dictation-status-panel") === null);
  await app.press("id:drv-emit-final-late");
  await app.press("id:drv-read-draft");
  expect(app.texts().join("\n")).not.toContain("SHOULD_NOT_INJECT");
  expect(app.texts().join("\n")).toContain("can:1");

  // 3. Failure preserves committed segments and retry combines them cleanly.
  await app.press("label:Start dictation");
  await app.press("id:drv-resolve-start");
  await app.waitFor("Listening");
  await app.press("id:drv-emit-error-committed");
  await app.waitFor("Dictation error");
  await app.waitFor("worker exited unexpectedly");
  await app.waitFor("saved part");
  await app.press("label:Retry dictation");
  await app.waitFor("Requesting microphone access...");
  await app.press("id:drv-resolve-start");
  await app.waitFor("Listening");
  await app.waitFor("saved part");
  await app.press("label:Stop dictation");
  await app.press("id:drv-emit-final-retry");
  await app.press("id:drv-read-draft");
  await app.waitUntil(() =>
    app.texts("id:drv-read-draft").length >= 0 &&
    app.texts().some((t) => t.includes("saved part continued part")),
  );

  // 4. Cursor-middle insertion adds smart leading/trailing spaces, replaces selection, and restores output mute.
  await app.press("id:drv-seed-adjacent");
  await app.waitFor("text:draft:beforeafter");
  await app.press("label:Start dictation");
  await app.press("id:drv-resolve-start");
  await app.waitFor("Listening");
  await app.waitUntil(() => app.texts("id:fixture-counts").join("").includes("mute:true"));
  await app.press("label:Stop dictation");
  await app.waitUntil(() => app.texts("id:fixture-counts").join("").includes("mute:false"));
  await app.press("id:drv-emit-final");
  await app.waitUntil(() => app.accessibility("id:dictation-status-panel") === null);
  await app.press("id:drv-read-draft");
  await app.waitFor("text:draft:before spoken after");
  await app.press("id:drv-seed-selection");
  await app.waitFor("text:draft:beforeMIDDLEafter");
  await app.press("label:Start dictation");
  await app.press("id:drv-resolve-start");
  await app.waitFor("Listening");
  await app.press("label:Stop dictation");
  await app.press("id:drv-emit-final");
  await app.waitUntil(() => app.accessibility("id:dictation-status-panel") === null);
  await app.press("id:drv-read-draft");
  await app.waitFor("text:draft:before spoken after");

  // 5. Empty transcript and no-audio recordings show explicit feedback without stray insertion.
  await app.press("id:drv-seed-adjacent");
  await app.waitFor("text:draft:beforeafter");
  await app.press("label:Start dictation");
  await app.press("id:drv-resolve-start");
  await app.waitFor("Listening");
  await app.press("label:Stop dictation");
  await app.press("id:drv-emit-empty-final");
  await app.waitFor("id:dictation-empty-guidance");
  await app.waitFor("No speech detected");
  await app.press("id:drv-read-draft");
  await app.waitFor("text:draft:beforeafter");
  await app.press("id:dictation-cancel-btn");
  await app.waitUntil(() => app.accessibility("id:dictation-status-panel") === null);
  await app.press("id:drv-arm-no-audio");
  await app.press("label:Start dictation");
  await app.press("id:drv-resolve-start");
  await app.waitFor("Listening");
  await app.press("label:Stop dictation");
  await app.waitFor("id:dictation-empty-guidance");
  await app.waitFor("No audio captured");
  await app.press("id:dictation-retry-btn");
  await app.waitFor("Requesting microphone access...");
  await app.press("id:drv-resolve-start");
  await app.waitFor("Listening");

  // 6. Insert and Insert & Send actions.
  await app.waitFor("id:dictation-insert-btn");
  await app.waitFor("id:dictation-insert-send-btn");
  await app.press("id:dictation-insert-send-btn");
  await app.waitFor("Finalizing transcript...");
  await app.press("id:drv-emit-finish-accepted");
  await app.press("id:drv-emit-final");
  await app.waitUntil(() => app.texts("id:fixture-counts").join("").includes("send:1"));

  // 7. Push-to-talk mode switches gesture mode cleanly.
  await app.waitFor("id:dictation-mode-ptt-btn");
  await app.press("id:dictation-mode-ptt-btn");
  await app.waitFor("label:Hold to dictate");
  await app.dragAndHold("id:dictation-mic-btn", { x: 0, y: 0 }, { hold: 50 });
  await app.waitFor("Requesting microphone access...");
  await app.press("id:drv-resolve-start");
  await app.waitFor("Listening");
  await app.drop();
  await app.waitFor("Finalizing transcript...");
  await app.press("id:drv-emit-final");
  await app.press("id:drv-read-draft");
  await app.waitUntil(() => app.texts().some((t) => t.includes("spoken")));
});

test("Desktop (windows): plugin slash commands (global & workspace-scoped)", async () => {
  const app = await open("./DictationFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 800,
    locale: "en-US",
    storage: {
      [FIXTURE_DICTATION_KEY]: JSON.stringify({
        forceDesktop: true,
        initialMode: "toggle",
      }),
    },
  });

  await app.waitFor("id:drv-seed-plugin-slash");
  await app.press("id:drv-seed-plugin-slash");
  await app.waitFor("text:draft:/echo hello world");
  await app.press("id:composer-send-btn");
  await app.waitUntil(() =>
    app.texts("id:fixture-counts").join("").includes("slash:host_dict_fx|hello world"),
  );
  expect(app.texts("id:fixture-counts").join("")).toContain("send:0");
  await app.press("id:drv-read-draft");
  await app.waitFor("text:draft:");

  await app.waitFor("id:drv-seed-workspace-slash");
  await app.press("id:drv-seed-workspace-slash");
  await app.waitFor("text:draft:/git-status --short");
  await app.press("id:composer-send-btn");
  await app.waitUntil(() =>
    app.texts("id:fixture-counts").join("").includes("slash:ws:workspace|host_dict_fx|--short"),
  );
  expect(app.texts("id:fixture-counts").join("")).toContain("send:0");
  await app.press("id:drv-read-draft");
  await app.waitFor("text:draft:");
});

test("Desktop (windows) permission denied hides mobile Open Settings button and shows desktop guidance", async () => {
  const app = await open("./DictationFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 800,
    locale: "en-US",
    storage: {
      [FIXTURE_DICTATION_KEY]: JSON.stringify({
        forceDesktop: true,
        appSettingsAvailable: false,
      }),
    },
  });

  await app.waitFor("id:dictation-mic-btn");
  await app.press("label:Start dictation");
  await app.press("id:drv-reject-denied");
  await app.waitFor("Microphone access denied");
  await app.waitFor("Allow microphone access in your system privacy settings, then retry.");
  expect(app.accessibility("id:dictation-open-settings-btn")).toBeNull();
});

test("Mobile (ios) enforces >=44x44 touch target and shows Open Settings on permission denied", async () => {
  const app = await open("./DictationFixture.tsx", {
    platform: "ios",
    width: 390,
    height: 844,
    locale: "en-US",
    storage: {
      [FIXTURE_DICTATION_KEY]: JSON.stringify({
        forceDesktop: false,
        appSettingsAvailable: true,
      }),
    },
  });

  await app.waitFor("id:dictation-mic-btn");
  const micLayout = app.layout("id:dictation-mic-btn");
  expect(micLayout).not.toBeNull();
  expect(micLayout!.width).toBeGreaterThanOrEqual(44);
  expect(micLayout!.height).toBeGreaterThanOrEqual(44);

  await app.press("label:Start dictation");
  await app.press("id:drv-reject-denied");
  await app.waitFor("id:dictation-open-settings-btn");
  await app.waitFor("Microphone access denied");
  await app.press("label:Open Settings");
  await app.waitUntil(() => (app.texts().find((t) => t.startsWith("start:")) ?? "").includes("set:1"));
});

test("Mobile (ios) push-to-talk press-and-hold starts and release finishes", async () => {
  const app = await open("./DictationFixture.tsx", {
    platform: "ios",
    width: 390,
    height: 844,
    locale: "en-US",
    storage: {
      [FIXTURE_DICTATION_KEY]: JSON.stringify({
        forceDesktop: false,
        initialMode: "pushToTalk",
      }),
    },
  });

  await app.waitFor("label:Hold to dictate");
  await app.dragAndHold("id:dictation-mic-btn", { x: 0, y: 0 }, { hold: 50 });
  await app.waitFor("Requesting microphone access...");

  await app.press("id:drv-resolve-start");
  await app.waitFor("Listening");

  await app.drop();
  await app.waitFor("Finalizing transcript...");
  await app.press("id:drv-emit-final");
  await app.press("id:drv-read-draft");
  await app.waitFor("text:draft:spoken");
});

test("Mobile (android) Reduced Motion degrades waveform to static semantic recording dot and tabular-nums timer", async () => {
  const app = await open("./DictationFixture.tsx", {
    platform: "android",
    width: 412,
    height: 915,
    reducedMotion: true,
    locale: "en-US",
    storage: {
      [FIXTURE_DICTATION_KEY]: JSON.stringify({
        forceDesktop: false,
        reducedMotion: true,
      }),
    },
  });

  await app.waitFor("id:dictation-mic-btn");
  const micLayout = app.layout("id:dictation-mic-btn");
  expect(micLayout).not.toBeNull();
  expect(micLayout!.width).toBeGreaterThanOrEqual(48);
  expect(micLayout!.height).toBeGreaterThanOrEqual(48);

  await app.press("label:Start dictation");
  await app.press("id:drv-resolve-start");
  await app.waitFor("Listening");

  // Reduced motion MUST degrade to static dot + elapsed timer (NO waveform bars).
  await app.waitFor("id:audio-level-meter-static-dot");
  await app.waitFor("00:00");
  expect(app.accessibility("id:audio-level-meter-bars")).toBeNull();
});

test("Paseo compact mode renders inline full-width DictationOverlay bar and restores toolbar on cancel", async () => {
  const app = await open("./DictationFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 800,
    locale: "en-US",
    storage: {
      [FIXTURE_DICTATION_KEY]: JSON.stringify({
        forceDesktop: true,
        paseoCompact: true,
        initialMode: "toggle",
      }),
    },
  });

  await app.waitFor("id:dictation-mic-btn");
  await app.waitFor("id:composer-focus-hint");
  await app.waitFor("No daemon providers loaded");
  await app.press("id:dictation-mic-btn");
  await app.press("id:drv-resolve-start");
  await app.waitFor("id:dictation-status-panel");
  // In full-card DictationOverlay mode, placeholder/focus-hint and AgentControls are cleanly covered
  expect(app.shows("No daemon providers loaded")).toBe(false);
  expect(app.shows("id:composer-focus-hint")).toBe(false);
  await app.waitFor("id:audio-level-meter-bars");
  await app.waitFor("id:dictation-cancel-btn");
  await app.waitFor("id:dictation-insert-btn");
  await app.waitFor("id:dictation-insert-send-btn");

  await app.press("id:dictation-cancel-btn");
  await app.waitUntil(() => !app.shows("id:dictation-status-panel"));
  await app.waitFor("id:composer-focus-hint");
  await app.waitFor("No daemon providers loaded");
});
