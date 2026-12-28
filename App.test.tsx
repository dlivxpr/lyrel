// `nsh test` runs this file in a headless runner it builds with the crate:
// opens the Slice 0 UI Gallery debug route from the app shell and verifies
// the Rust-backed `Counter`, `Format.times`, and `Badge` bridge.
import { expect, open, test } from "nsh/test";

test("opens UI Gallery debug route and counts presses via lyrel-native", async () => {
  const app = await open("./App.tsx", {
    platform: "windows",
    width: 1280,
    height: 800,
    storage: {
      "lyrel.onboarding.state.v1": JSON.stringify({
        status: "skipped",
        currentStep: 0,
        updatedAtMs: 0,
      }),
    },
  });
  await app.press("label:Help & support");
  await app.waitFor("UI Gallery");
  await app.press("UI Gallery");
  await app.waitFor("Not pressed yet");
  await app.press("Press me");
  await app.press("Press me");
  expect(app.texts()).toContain("Pressed twice");
});
