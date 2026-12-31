/**
 * Reusable test & Ticket 11 visual-capture fixture for Slice 9 Ticket 09
 * Settings → About, Changelog, Diagnostics Center, and Desktop `nsh/updater`.
 *
 * Modes (via `Storage` key `ABOUT_FIXTURE_MODE_KEY`):
 * - `desktop_release_update` (default): Release desktop build with available update + sidecar ready
 * - `desktop_sidecar_mismatch`: Release desktop build with `sidecarMismatch` warning
 * - `desktop_dev`: Development build (install controls hidden)
 * - `web_mode`: Web runtime (install controls hidden, preview/copy only)
 * - `diag_cancel`: Save dialog returns `null` (cancelled state)
 * - `diag_error`: Export throws generic failure (error + retry state)
 * - `diag_clipboard_denied`: Clipboard throws `ERR_ACCESS_DENIED` (`PermissionGuidance`)
 * - `daemon_offline`: Diagnostics export succeeds with client-only summary
 */
import { colorScheme, effect, mount, platform, Scroll, setColorScheme, signal, Storage, Text, View, type JSX } from "nsh";
import { setLocale } from "nsh/i18n";
import { DiagnosticsExporter, type SidecarUpdateCoordinationDto } from "lyrel-native";
import type { AppSettingsAdapter } from "../components/PermissionGuidance";
import { Button, Surface } from "../ui";
import { AboutSettingsSection } from "./AboutSettingsSection";
import type { DiagnosticsAdapter } from "./diagnostics";
import type { AboutUpdaterAdapter } from "./updater";

export const ABOUT_FIXTURE_MODE_KEY = "lyrel.test.about.mode";
export const ABOUT_FIXTURE_THEME_KEY = "lyrel.test.about.theme";
export const ABOUT_FIXTURE_REDUCED_KEY = "lyrel.test.about.reduced";

export const ADVERSARIAL_SECRETS = {
  pmcp: "pmcp_0123456789abcdef_ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789_-abcde",
  bearer: "eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.SUPER_SECRET_SIG_999",
  hostsPassword: "SENTINEL_HOSTS_PASSWORD_LEAK_XYZ",
  clientKeypair: "SENTINEL_CLIENT_KEYPAIR_PRIV_XYZ",
  apiKey: "sk-live-9876543210abcdefABCDEF123456",
  pemBody: "MIIEvQIBADANBgkqhkiG9w0BAQEFAASCBKcwggSjAgEAAoIBAQ",
} as const;

type FixtureMode =
  | "desktop_release_update"
  | "desktop_sidecar_mismatch"
  | "desktop_dev"
  | "web_mode"
  | "ota_flush_error"
  | "ota_up_to_date"
  | "ota_missing_download"
  | "ota_missing_restart"
  | "diag_cancel"
  | "diag_error"
  | "diag_clipboard_denied"
  | "daemon_offline";

function parseMode(raw: string | null): FixtureMode {
  switch (raw) {
    case "desktop_sidecar_mismatch":
    case "desktop_dev":
    case "web_mode":
    case "ota_flush_error":
    case "ota_up_to_date":
    case "ota_missing_download":
    case "ota_missing_restart":
    case "diag_cancel":
    case "diag_error":
    case "diag_clipboard_denied":
    case "daemon_offline":
      return raw;
    default:
      return "desktop_release_update";
  }
}

export function AboutDiagnosticsFixture(): JSX.Element {
  setLocale("en");
  const ready = signal(false);
  const mode = signal<FixtureMode>("desktop_release_update");
  const audioPlays = signal(0);
  const lastExportAction = signal("none");
  const lastCheckChannel = signal("none");
  const lastPromptChannel = signal("none");
  const sidecarCalls = signal(0);
  const otaRestarts = signal(0);
  const otaFlow = signal("none");
  const failOnce = signal(true);

  const appSettingsStub: AppSettingsAdapter = {
    available: async () => platform.os === "ios" || platform.os === "android",
    open: async () => ({ opened: true }),
  };

  effect(() => {
    void Promise.all([
      Storage.getItem(ABOUT_FIXTURE_MODE_KEY),
      Storage.getItem(ABOUT_FIXTURE_THEME_KEY),
    ]).then(([rawMode, rawTheme]) => {
      mode.set(parseMode(rawMode));
      if (rawTheme === "dark" || rawTheme === "light") {
        setColorScheme(rawTheme);
      }
      ready.set(true);
    });
  });

  const updaterAdapter: AboutUpdaterAdapter = {
    appInfo: () => ({
      id: "io.github.dlivxpr.lyrel",
      name: "Lyrel",
      version: "0.1.0",
      build: 100,
      development: mode() === "desktop_dev",
    }),
    shellInfo: () => ({
      version: "0.1.0",
      build: 100,
      nshVersion: "0.12.0",
      packages: true,
    }),
    runningPackage: () =>
      mode() === "desktop_dev" || mode() === "web_mode" || mode() === "ota_up_to_date"
        ? null
        : { version: "0.1.2", build: 120 },
    checkForPackage: async () =>
      mode() === "ota_up_to_date"
        ? null
        : {
            version: "0.1.3",
            build: 130,
            notes: "Faster composer rendering and refined sheet layout.",
            size: 2048,
          },
    downloadPackage: async (onProgress) => {
      onProgress?.({ received: 1024, total: 2048 });
      await new Promise((r) => setTimeout(r, 20));
      onProgress?.({ received: 2048, total: 2048 });
    },
    restartToPackage: async () => {
      otaRestarts.update((n) => n + 1);
      otaFlow.update((prev) => (prev === "flush" ? "flush->restart" : "restart"));
    },
    platform: () =>
      mode() === "web_mode"
        ? { desktop: false, os: "web" }
        : { desktop: platform.desktop, os: platform.os },
    checkForUpdate: async (opts) => {
      lastCheckChannel.set(opts?.channel ?? "default");
      return {
        version: "0.2.0",
        notes: "Improved Terminal worker reconnection and faster Diagnostics export.",
        url: "https://example.invalid/lyrel-0.2.0",
        canInstall: true,
        shell: false,
      };
    },
    downloadUpdate: async (onProgress) => {
      onProgress({ received: 500, total: 1000 });
      await new Promise((r) => setTimeout(r, 20));
      onProgress({ received: 1000, total: 1000 });
    },
    promptForUpdate: async (opts) => {
      lastPromptChannel.set(opts?.channel ?? "default");
      lastExportAction.set("prompted");
    },
    installAndRestart: async () => {
      lastExportAction.set("install_restart");
    },
    installOnQuit: async () => {
      lastExportAction.set("install_on_quit");
    },
    inspectSidecarUpdate: async (expectedVersion): Promise<SidecarUpdateCoordinationDto> => {
      sidecarCalls.update((n) => n + 1);
      if (mode() === "desktop_sidecar_mismatch") {
        return {
          sidecar: {
            found: true,
            path: "C:\\Program Files\\Lyrel\\lyrel.exe",
            binaryName: "lyrel.exe",
            source: "bundled",
            reportedVersion: "0.9.5",
            expectedVersion,
            versionMatches: false,
            guidance: `Sidecar version mismatch: found v0.9.5, expected v${expectedVersion}.`,
          },
          runningDaemon: {
            found: true,
            desktopManaged: true,
            attachOnly: false,
            pid: 4242,
            listen: "127.0.0.1:6789",
            serverId: "srv_local",
            ownerEndpoint: "pipe://lyrel",
            version: "0.9.5",
          },
          action: "sidecarMismatch",
          updateSafeWithoutLocking: false,
          terminalWorkerRoot: "C:\\Users\\test\\.lyrel\\terminal-worker",
          activeWorkerCopies: [
            {
              dirName: "0.9.5-abc123",
              path: "C:\\Users\\test\\.lyrel\\terminal-worker\\0.9.5-abc123",
              executableExists: true,
              hasShellIntegration: true,
              referencedByRecord: true,
            },
          ],
          staleWorkerCopyCount: 1,
          usesDetachedLauncher: false,
          guidance: "Replace the bundled sidecar binary before upgrading.",
        };
      }
      return {
        sidecar: {
          found: true,
          path: "C:\\Program Files\\Lyrel\\lyrel.exe",
          binaryName: "lyrel.exe",
          source: "bundled",
          reportedVersion: expectedVersion,
          expectedVersion,
          versionMatches: true,
          guidance: `Bundled sidecar matches v${expectedVersion}.`,
        },
        runningDaemon: {
          found: true,
          desktopManaged: true,
          attachOnly: false,
          pid: 4242,
          listen: "127.0.0.1:6789",
          serverId: "srv_local",
          ownerEndpoint: "pipe://lyrel",
          version: expectedVersion,
        },
        action: "ready",
        updateSafeWithoutLocking: true,
        terminalWorkerRoot: "C:\\Users\\test\\.lyrel\\terminal-worker",
        activeWorkerCopies: [
          {
            dirName: "0.1.0-def456",
            path: "C:\\Users\\test\\.lyrel\\terminal-worker\\0.1.0-def456",
            executableExists: true,
            hasShellIntegration: true,
            referencedByRecord: true,
          },
        ],
        staleWorkerCopyCount: 0,
        usesDetachedLauncher: true,
        guidance: "Sidecar and running daemon match the expected version.",
      };
    },
  };

  const diagnosticsAdapter: DiagnosticsAdapter = {
    canSaveToFile: () => mode() !== "web_mode" && platform.desktop && platform.os !== "web",
    buildClientSummaryJson: () =>
      JSON.stringify({
        app: { name: "Lyrel", version: "0.1.0" },
        note: `Authorization: Bearer ${ADVERSARIAL_SECRETS.bearer}`,
      }),
    fetchDaemonDiagnostics: async () => {
      if (mode() === "daemon_offline") {
        return { json: null, note: "offline" };
      }
      return {
        json: JSON.stringify({
          serverId: "srv_diag_fixture",
          token: ADVERSARIAL_SECRETS.pmcp,
          password: ADVERSARIAL_SECRETS.hostsPassword,
          apiKey: ADVERSARIAL_SECRETS.apiKey,
          pem: `-----BEGIN RSA PRIVATE KEY-----\n${ADVERSARIAL_SECRETS.pemBody}\n-----END RSA PRIVATE KEY-----`,
        }),
      };
    },
    collectExtraLogs: async () => [
      `INFO mcp token=${ADVERSARIAL_SECRETS.pmcp}`,
      `WARN Authorization: Bearer ${ADVERSARIAL_SECRETS.bearer}`,
      `DEBUG key=${ADVERSARIAL_SECRETS.apiKey}`,
    ],
    collectLocalFilesJson: async () =>
      JSON.stringify({
        "hosts.json": { password: ADVERSARIAL_SECRETS.hostsPassword },
        "client-keypair.json": { seedB64: ADVERSARIAL_SECRETS.clientKeypair },
        "config.json": { theme: "dark" },
      }),
    pickSavePath: async (suggested) => {
      if (mode() === "diag_cancel") return null;
      return `C:\\temp\\${suggested}`;
    },
    writeReportFile: async (outputPath, input) => {
      if (mode() === "diag_error" && failOnce()) {
        failOnce.set(false);
        throw new Error("Simulated disk write failure");
      }
      const report = DiagnosticsExporter.buildReport({
        clientSummaryJson: input.clientSummaryJson,
        daemonDiagnosticsJson: input.daemonDiagnosticsJson ?? null,
        extraLogs: input.extraLogs ?? null,
        localFilesJson: input.localFilesJson ?? null,
      });
      lastExportAction.set("saved");
      return {
        outputPath,
        bytesWritten: report.reportJson.length,
        report,
      };
    },
    buildRedactedReport: (input) =>
      DiagnosticsExporter.buildReport({
        clientSummaryJson: input.clientSummaryJson,
        daemonDiagnosticsJson: input.daemonDiagnosticsJson ?? null,
        extraLogs: input.extraLogs ?? null,
        localFilesJson: input.localFilesJson ?? null,
      }),
    copyText: async () => {
      if (mode() === "diag_clipboard_denied") {
        throw Object.assign(new Error("Clipboard denied"), {
          code: "ERR_ACCESS_DENIED",
          permission: "clipboard",
        });
      }
      lastExportAction.set("copied");
      return true;
    },
  };

  return (
    <Scroll testID="about-fixture-root" class="flex-1 bg-background">
      <View class="p-4">
      <Surface variant="muted" class="mb-3 flex-row flex-wrap items-center justify-between gap-2 p-3">
        <Text testID="about-fixture-telemetry" class="text-xs text-foreground">
          {() =>
            `audioPlays=${audioPlays()};action=${lastExportAction()};scheme=${colorScheme()};checkCh=${lastCheckChannel()};promptCh=${lastPromptChannel()};sidecarCalls=${sidecarCalls()};otaRestarts=${otaRestarts()};otaFlow=${otaFlow()}`
          }
        </Text>
        <Button
          testID="about-fixture-toggle-theme-btn"
          variant="ghost"
          size="sm"
          onPress={() => setColorScheme(colorScheme() === "dark" ? "light" : "dark")}
        >
          Toggle theme
        </Button>
      </Surface>

      {() => {
        if (!ready()) return null;
        const resolvedUpdater: AboutUpdaterAdapter = {
          ...updaterAdapter,
          downloadPackage:
            mode() === "ota_missing_download" ? undefined : updaterAdapter.downloadPackage,
          restartToPackage:
            mode() === "ota_missing_restart" ? undefined : updaterAdapter.restartToPackage,
        };
        return (
          <AboutSettingsSection
            updaterAdapter={resolvedUpdater}
            diagnosticsAdapter={diagnosticsAdapter}
            appSettings={appSettingsStub}
            onPlayAudioTest={async () => {
              audioPlays.update((n) => n + 1);
              return true;
            }}
            onBeforePackageRestart={async () => {
              if (mode() === "ota_flush_error") {
                throw new Error("Draft flush failed");
              }
              otaFlow.set("flush");
            }}
          />
        );
      }}
      </View>
    </Scroll>
  );
}

mount(AboutDiagnosticsFixture);
