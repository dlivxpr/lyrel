/**
 * On-demand visual baseline capture for the god-module and naming refactor.
 * Intentionally NOT named `*.test.tsx` so headless `nsh test` stays fast and deterministic.
 *
 * NOTE: `nsh test` only executes `test()` blocks in `*.test.tsx` files, and `app.screenshot()`
 * requires the output directory to already exist. To run on Windows (offscreen):
 *   New-Item -ItemType Directory -Force -Path ".scratch/god-module-and-naming-refactor/visual-baseline" | Out-Null
 *   Copy-Item ".scratch/god-module-and-naming-refactor/visual_baseline_capture.tsx" ".scratch/god-module-and-naming-refactor/visual_baseline_capture.test.tsx" -Force
 *   try { nsh test ".scratch/god-module-and-naming-refactor/visual_baseline_capture.test.tsx" --target windows --headless }
 *   finally { Remove-Item ".scratch/god-module-and-naming-refactor/visual_baseline_capture.test.tsx" -Force -ErrorAction SilentlyContinue }
 *
 * Daemon-backed fixtures (`EditorBranchFixture`, `ExplorerFixture`, `TracksFixture`) cannot call
 * `TestGitFixture.createTempRepo` / `HostRuntime` directly from the `--target windows` test script
 * because native modules execute inside the app host, not the test runner.
 */
import { open, test } from "nsh/test";

const OUT_DIR = ".scratch/god-module-and-naming-refactor/visual-baseline";

interface Scene {
  fixture: string;
  name: string;
  ready: string;
  storage?: Record<string, string>;
  width?: number;
  height?: number;
  waitMs?: number;
}

const STANDALONE_SCENES: Scene[] = [
  {
    fixture: "../../App.tsx",
    name: "welcome-shell",
    ready: "id:app-shell-root",
    waitMs: 400,
  },
  {
    fixture: "../../src/workspace/DesktopShellInteractionsFixture.tsx",
    name: "workspace-sidebar",
    ready: "id:workspace-shell-root",
    storage: { "lyrel.desktopShellFixture.mode": "workspace-shell" },
    waitMs: 400,
  },
  {
    fixture: "../../src/workspace/DesktopShellInteractionsFixture.tsx",
    name: "timeline",
    ready: "id:btn-stream-chunk",
    storage: { "lyrel.desktopShellFixture.mode": "timeline" },
    waitMs: 300,
  },
  {
    fixture: "../../src/components/AgentTimelineFixture.tsx",
    name: "timeline-indicators",
    ready: "id:fixture-root",
    waitMs: 300,
  },
  {
    fixture: "../../src/workspace/DesktopShellInteractionsFixture.tsx",
    name: "composer",
    ready: "id:test-composer",
    storage: { "lyrel.desktopShellFixture.mode": "composer-enter" },
    waitMs: 300,
  },
  {
    fixture: "../../src/composer/RichComposerFixture.tsx",
    name: "composer-controls",
    ready: "id:composer-fixture-root",
    waitMs: 300,
  },
  {
    fixture: "../../src/diff/DiffReviewFixture.tsx",
    name: "diff-review",
    ready: "id:diff-fixture-root",
    storage: {
      "lyrel.fixture.diff_review": JSON.stringify({
        hostId: "local",
        serverId: "srv_visual",
        cwd: "/tmp/demo-project",
        wsA: "ws-a",
        wsB: "ws-b",
        agentA: "agent-a",
        agentB: "agent-b",
        forceDesktop: true,
        mode: "focus_and_handoff",
      }),
    },
    waitMs: 300,
  },
  {
    fixture: "../../src/components/TerminalPaneFixture.tsx",
    name: "terminal",
    ready: "id:terminal-pane",
    storage: {
      "lyrel.fixture.terminal.t11": JSON.stringify({
        hostId: "mock",
        cwd: "/tmp/mock",
        mockMode: true,
        reducedMotion: false,
        preseededTerminals: [
          {
            terminalId: "term-visual-1",
            title: "PowerShell",
            profileId: "powershell",
            alive: true,
            replayOutput:
              "PS C:\\lyrel> git status\r\nOn branch refactor/god-module-and-naming\r\nnothing to commit, working tree clean\r\n",
          },
        ],
      }),
    },
    waitMs: 400,
  },
  {
    fixture: "../../src/browser/BrowserTestFixture.tsx",
    name: "browser",
    ready: "id:browser-fixture-root",
    waitMs: 300,
  },
  {
    fixture: "../../src/pages/SettingsPageFixture.tsx",
    name: "settings-general",
    ready: "id:settings-fixture-root",
    waitMs: 400,
  },
  {
    fixture: "../../src/devices/DevicesTestFixture.tsx",
    name: "settings-devices",
    ready: "id:fixture-audit-log",
    waitMs: 300,
  },
  {
    fixture: "../../src/mcp-server/ExternalMcpTestFixture.tsx",
    name: "settings-mcp",
    ready: "id:mcp-fixture-scroll",
    waitMs: 300,
  },
  {
    fixture: "../../src/plugins/ui/PluginsUiFixture.tsx",
    name: "plugins-settings",
    ready: "id:plugins-ui-fixture",
    waitMs: 300,
  },
  {
    fixture: "../../src/onboarding/OnboardingFixture.tsx",
    name: "onboarding",
    ready: "id:onboarding-fixture-root",
    waitMs: 300,
  },
  {
    fixture: "../../src/ui/gallery/GalleryFixture.tsx",
    name: "gallery",
    ready: "id:gallery-root",
    waitMs: 300,
  },
];

for (const scene of STANDALONE_SCENES) {
  test(`visual baseline: ${scene.name} (light & dark)`, async () => {
    for (const colorScheme of ["light", "dark"] as const) {
      const app = await open(scene.fixture, {
        platform: "windows",
        width: scene.width ?? 1280,
        height: scene.height ?? 800,
        colorScheme,
        reducedMotion: colorScheme === "dark",
        locale: "en-US",
        ...(scene.storage ? { storage: scene.storage } : {}),
      });
      await app.waitFor(scene.ready, { timeout: 15_000 });
      if (scene.waitMs && scene.waitMs > 0) {
        await new Promise((r) => setTimeout(r, scene.waitMs));
      }
      await app.screenshot(`${OUT_DIR}/${scene.name}-${colorScheme}.png`);
      console.log(`CAPTURE_OK ${scene.name}-${colorScheme}`);
    }
  });
}
