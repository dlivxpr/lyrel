/**
 * Reusable test & Ticket 11 visual-capture fixture for Slice 9 Ticket 09
 * Onboarding wizard (`OnboardingWizard`).
 *
 * Modes (via `Storage` key `ONBOARDING_FIXTURE_MODE_KEY`):
 * - `desktop_normal` (default): Step 1 live Provider detection + Step 2 stopped managed Daemon + Step 3 Relay
 * - `desktop_daemon_step`: Opens directly at Step 2 with stopped managed Daemon
 * - `desktop_external_daemon`: Opens directly at Step 2 showing external attach-only Daemon protection
 * - `desktop_relay_step`: Opens directly at Step 3 optional Relay pairing panel
 * - `mobile_unavailable`: Mobile-style unavailable local Daemon notice
 */
import { colorScheme, effect, mount, platform, reduceMotion, setColorScheme, signal, Storage, Text, View, type JSX } from "nsh";
import { setLocale } from "nsh/i18n";
import type { LocalDaemonProbeDto } from "lyrel-native";
import type { PairingClient } from "../devices";
import { Button, Surface } from "../ui";
import type { LocalDaemonController, ProviderCliDetector } from "./detectors";
import { OnboardingWizard } from "./OnboardingWizard";
import { resetOnboardingMemoryState } from "./storage";

export const ONBOARDING_FIXTURE_MODE_KEY = "lyrel.test.onboarding.mode";
export const ONBOARDING_FIXTURE_THEME_KEY = "lyrel.test.onboarding.theme";
export const ONBOARDING_FIXTURE_REDUCED_KEY = "lyrel.test.onboarding.reduced";

type FixtureMode =
  | "desktop_normal"
  | "desktop_daemon_step"
  | "desktop_external_daemon"
  | "desktop_relay_step"
  | "mobile_unavailable"
  | "modern_five_step";

function parseMode(raw: string | null): FixtureMode {
  switch (raw) {
    case "modern_five_step":
    case "desktop_daemon_step":
    case "desktop_external_daemon":
    case "desktop_relay_step":
    case "mobile_unavailable":
      return raw;
    default:
      return "desktop_normal";
  }
}

export function OnboardingFixture(): JSX.Element {
  setLocale("en");
  resetOnboardingMemoryState();

  const ready = signal(false);
  const mode = signal<FixtureMode>("desktop_normal");
  const open = signal(true);
  const reopened = signal(false);
  const reducedOverride = signal(false);
  const eventLog = signal("idle");
  const daemonState = signal<LocalDaemonProbeDto>({
    found: false,
    desktopManaged: false,
    attachOnly: false,
    pid: null,
    listen: null,
    serverId: null,
    ownerEndpoint: null,
    version: null,
  });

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

  const daemonController: LocalDaemonController = {
    isSupported: () => mode() !== "mobile_unavailable" && platform.desktop && platform.os !== "web",
    defaultListen: () => "127.0.0.1:6789",
    probe: async () => daemonState(),
    startManaged: async (listen: string) => {
      const started: LocalDaemonProbeDto = {
        found: true,
        desktopManaged: true,
        attachOnly: false,
        pid: 4242,
        listen,
        serverId: "srv_local_onboard",
        ownerEndpoint: "pipe://lyrel-test",
        version: "0.1.0",
      };
      daemonState.set(started);
      return started;
    },
    stopManaged: async () => {
      daemonState.set({
        found: false,
        desktopManaged: false,
        attachOnly: false,
        pid: null,
        listen: null,
        serverId: null,
        ownerEndpoint: null,
        version: null,
      });
      return "stopped";
    },
  };

  const pairingClient: PairingClient = {
    parsePairingLink: (raw: string) => ({
      kind: "relay",
      scheme: raw.toLowerCase().startsWith("paseo://") ? "paseo" : "lyrel",
      recommendedTransport: "relay",
      minimumSecurityMode: "protected",
      serverId: "srv_relay_demo",
      endpoint: "wss://relay.lyrel.example",
      connectUrl: raw,
      hasInvite: true,
      hasPassword: false,
    }),
    pairAndConnect: async (_hostId, label) => ({
      hostId: "host_relay_demo",
      label,
      transport: "relay",
      serverId: "srv_relay_demo",
      state: "connected",
      linkKind: "relay",
    }),
    pickQrImageBase64: async () => null,
    decodeQrImageBase64: () => "lyrel://pair?relay=demo",
    isScannerAvailable: () => false,
    scanPairingQr: async () => {
      throw new Error("ERR_FEATURE_UNAVAILABLE_ON_PLATFORM: scanner unavailable");
    },
    copyText: async () => true,
  };

  effect(() => {
    void Promise.all([
      Storage.getItem(ONBOARDING_FIXTURE_MODE_KEY),
      Storage.getItem(ONBOARDING_FIXTURE_THEME_KEY),
      Storage.getItem(ONBOARDING_FIXTURE_REDUCED_KEY),
    ]).then(([rawMode, rawTheme, rawReduced]) => {
      const parsed = parseMode(rawMode);
      mode.set(parsed);
      if (rawTheme === "dark" || rawTheme === "light") {
        setColorScheme(rawTheme);
      }
      if (rawReduced === "true") {
        reducedOverride.set(true);
      }
      if (parsed === "desktop_external_daemon") {
        daemonState.set({
          found: true,
          desktopManaged: false,
          attachOnly: true,
          pid: 9876,
          listen: "127.0.0.1:6789",
          serverId: "srv_external_01",
          ownerEndpoint: null,
          version: "0.9.9",
        });
      }
      ready.set(true);
    });
  });

  const initialStep = (): 0 | 1 | 2 => {
    const m = mode();
    if (m === "desktop_daemon_step" || m === "desktop_external_daemon" || m === "mobile_unavailable") {
      return 1;
    }
    if (m === "desktop_relay_step") {
      return 2;
    }
    return 0;
  };

  return (
    <View testID="onboarding-fixture-root" class="flex-1 bg-background p-6">
      <Surface variant="card" class="gap-3 border border-border p-4">
        <Text testID="onboarding-fixture-event" class="text-xs text-foreground">
          {() => `event=${eventLog()};scheme=${colorScheme()};reduced=${String(reducedOverride() || reduceMotion())}`}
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
          legacyThreeStep={mode() !== "modern_five_step"}
          initialStep={mode() === "modern_five_step" ? 0 : initialStep()}
          reopened={reopened()}
            reducedMotion={reducedOverride()}
            providerDetector={providerDetector}
            daemonController={daemonController}
            pairingClient={pairingClient}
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
