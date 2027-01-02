/**
 * Reusable test & visual-capture fixture for the five-step Onboarding wizard (`OnboardingWizard`).
 */
import { colorScheme, effect, mount, reduceMotion, setColorScheme, signal, Storage, Text, View, type JSX } from "nsh";
import { setLocale } from "nsh/i18n";
import { Button, Surface } from "../ui";
import type { ProviderCliDetector } from "./detectors";
import { OnboardingWizard } from "./OnboardingWizard";
import { resetOnboardingMemoryState } from "./storage";

export const ONBOARDING_FIXTURE_MODE_KEY = "lyrel.test.onboarding.mode";
export const ONBOARDING_FIXTURE_THEME_KEY = "lyrel.test.onboarding.theme";
export const ONBOARDING_FIXTURE_REDUCED_KEY = "lyrel.test.onboarding.reduced";

function parseInitialStep(raw: string | null): 0 | 1 | 2 | 3 | 4 {
  switch (raw) {
    case "providers":
      return 1;
    case "projects":
      return 2;
    case "orchestration":
      return 3;
    case "mobile":
      return 4;
    default:
      return 0;
  }
}

export function OnboardingFixture(): JSX.Element {
  setLocale("en");
  resetOnboardingMemoryState();

  const ready = signal(false);
  const initialStep = signal<0 | 1 | 2 | 3 | 4>(0);
  const open = signal(true);
  const reopened = signal(false);
  const reducedOverride = signal(false);
  const eventLog = signal("idle");

  const providerDetector: ProviderCliDetector = {
    async detect() {
      return {
        source: "daemon",
        items: [
          {
            id: "claude",
            displayName: "Claude Code",
            state: "available",
            version: "1.0.28",
            installHint: "npm install -g @anthropic-ai/claude-code",
          },
          {
            id: "codex",
            displayName: "Codex",
            state: "unavailable",
            detail: "Binary not found on PATH",
            installHint: "npm install -g @openai/codex",
          },
          {
            id: "opencode",
            displayName: "OpenCode",
            state: "available",
            version: "0.9.4",
            installHint: "npm install -g opencode-ai",
          },
        ],
      };
    },
  };

  effect(() => {
    void Promise.all([
      Storage.getItem(ONBOARDING_FIXTURE_MODE_KEY),
      Storage.getItem(ONBOARDING_FIXTURE_THEME_KEY),
      Storage.getItem(ONBOARDING_FIXTURE_REDUCED_KEY),
    ]).then(([rawMode, rawTheme, rawReduced]) => {
      initialStep.set(parseInitialStep(rawMode));
      if (rawTheme === "dark" || rawTheme === "light") {
        setColorScheme(rawTheme);
      }
      if (rawReduced === "true") {
        reducedOverride.set(true);
      }
      ready.set(true);
    });
  });

  return (
    <View testID="onboarding-fixture-root" class="flex-1 bg-background p-6">
      <Surface variant="card" class="gap-3 border border-border p-4">
        <Text testID="onboarding-fixture-event" class="text-xs text-foreground">
          {() =>
            `event=${eventLog()};scheme=${colorScheme()};reduced=${String(reducedOverride() || reduceMotion())}`
          }
        </Text>
        <View class="flex-row flex-wrap gap-2">
          <Button
            testID="onboarding-fixture-reopen-btn"
            variant="outline"
            size="sm"
            onPress={() => {
              reopened.set(true);
              open.set(true);
            }}
          >
            Re-open onboarding
          </Button>
          <Button
            testID="onboarding-fixture-toggle-theme-btn"
            variant="ghost"
            size="sm"
            onPress={() => setColorScheme(colorScheme() === "dark" ? "light" : "dark")}
          >
            Toggle theme
          </Button>
        </View>
      </Surface>

      {() =>
        ready() && open() ? (
          <OnboardingWizard
            open={open()}
            initialStep={initialStep()}
            reopened={reopened()}
            reducedMotion={reducedOverride()}
            providerDetector={providerDetector}
            onOpenChange={(next) => open.set(next)}
            onAddProject={() => eventLog.set("project-picker-opened")}
            onSkipped={() => {
              eventLog.set("skipped");
              open.set(false);
            }}
            onCompleted={() => {
              eventLog.set("completed");
              open.set(false);
            }}
          />
        ) : null
      }
    </View>
  );
}

mount(OnboardingFixture);
