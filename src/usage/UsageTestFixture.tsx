import { effect, mount, reduceMotion, Scroll, signal, Storage, Text, View, type JSX } from "nsh";
import { setLocale } from "nsh/i18n";
import type {
  DaemonUsageSettingDto,
  HostServerFeaturesDto,
  UsageListReportsInputDto,
  UsageReportEntryDto,
} from "lyrel-native";
import { Button, Separator, Surface } from "../ui";
import {
  AgentSessionUsageCard,
  openUsageModal,
  replaceUsageReports,
  resetUsageStore,
  setSummaryLines,
  setUsageLoading,
  setUsagePins,
  setUsageSetting,
  UsageModal,
  UsageSettingsSection,
  UsageSidebarItem,
  usageModalOpen,
  usageReports,
  usageSetting,
  type UsageClient,
} from "./index";

export const USAGE_FIXTURE_MODE_KEY = "lyrel.fixture.usage.mode";
export const USAGE_FIXTURE_NOW_MS = Date.parse("2026-12-27T12:00:00.000Z");

/** Deterministic sample **Usage reports** covering every state for tests & Ticket 11 visual captures. */
export function buildSampleUsageReports(): UsageReportEntryDto[] {
  const now = USAGE_FIXTURE_NOW_MS;
  const isoPlus = (ms: number) => new Date(now + ms).toISOString();

  return [
    {
      id: "rep_claude_work",
      accountLabel: "Work",
      fetchedAt: isoPlus(-60_000),
      sourceId: "claude",
      sourceLabel: "Claude",
      icon: "claude",
      defaultEnabled: true,
      providerInstances: [
        { id: "claude-main", label: "Claude Personal" },
        { id: "claude-work", label: "Claude Work" },
      ],
      refresh: "automatic",
      status: "available",
      planLabel: "Max",
      observedAt: isoPlus(-60_000),
      windows: [
        {
          id: "5h",
          label: "5-hour window",
          shortLabel: "5h",
          summary: true,
          usedPct: 42,
          remainingPct: 58,
          resetsAt: isoPlus((4 * 60 + 59) * 60_000),
          durationSeconds: 18_000,
          tone: "ok",
        },
        {
          id: "wk",
          label: "Weekly window",
          shortLabel: "wk",
          summary: true,
          usedPct: 84,
          remainingPct: 16,
          resetsAt: isoPlus(((2 * 24 + 23) * 60 + 10) * 60_000),
          durationSeconds: 604_800,
          tone: "warning",
        },
      ],
      balances: [
        {
          id: "extra",
          label: "Extra usage",
          shortLabel: "extra",
          used: 0.0123,
          remaining: 14,
          limit: 50,
          unit: "usd",
          tone: "default",
        },
      ],
      details: [
        { id: "tier", label: "Plan tier", value: "Max 5x", tone: "default" },
      ],
      problem: null,
      error: null,
      retryAt: null,
      successfulAt: isoPlus(-60_000),
      refreshDeferred: null,
      lastSuccessful: null,
      loginErrors: [],
    },
    {
      id: "rep_openrouter",
      accountLabel: "API",
      fetchedAt: isoPlus(-120_000),
      sourceId: "openrouter-host",
      sourceLabel: "OpenRouter",
      icon: "generic",
      defaultEnabled: true,
      providerInstances: [],
      refresh: "automatic",
      status: "available",
      planLabel: "Credits",
      observedAt: isoPlus(-120_000),
      windows: [],
      balances: [
        {
          id: "credits",
          label: "Credit balance",
          shortLabel: "bal",
          used: 12.5,
          remaining: 1200,
          limit: 1212.5,
          unit: "usd",
          tone: "ok",
        },
      ],
      details: [],
      problem: null,
      error: null,
      retryAt: null,
      successfulAt: isoPlus(-120_000),
      refreshDeferred: null,
      lastSuccessful: null,
      loginErrors: [],
    },
    {
      id: "rep_codex_deferred",
      accountLabel: "Team",
      fetchedAt: isoPlus(-30_000),
      sourceId: "codex",
      sourceLabel: "Codex",
      icon: "codex",
      defaultEnabled: true,
      providerInstances: [{ id: "codex-team", label: "Codex Team" }],
      refresh: "automatic",
      status: "available",
      planLabel: "Pro",
      observedAt: isoPlus(-15 * 60_000),
      windows: [],
      balances: [],
      details: [],
      problem: null,
      error: null,
      retryAt: null,
      successfulAt: isoPlus(-15 * 60_000),
      refreshDeferred: {
        reason: "rate_limited",
        retryAt: isoPlus(4 * 60_000 + 12_000),
      },
      lastSuccessful: {
        fetchedAt: isoPlus(-15 * 60_000),
        planLabel: "Pro",
        observedAt: isoPlus(-15 * 60_000),
        windows: [
          {
            id: "primary",
            label: "Primary window",
            shortLabel: "5h",
            summary: true,
            usedPct: 96,
            remainingPct: 4,
            resetsAt: isoPlus(24 * 60 * 60_000),
            tone: "danger",
          },
        ],
        balances: [],
        details: [],
      },
      loginErrors: [],
    },
    {
      id: "rep_cursor_rejected",
      accountLabel: "Local",
      fetchedAt: isoPlus(-10_000),
      sourceId: "cursor",
      sourceLabel: "Cursor",
      icon: "generic",
      defaultEnabled: false,
      providerInstances: [],
      refresh: "automatic",
      status: "unavailable",
      planLabel: null,
      observedAt: null,
      windows: [],
      balances: [],
      details: [],
      problem: {
        kind: "rejected",
        expiresAt: null,
        status: 401,
        refreshedBy: "cursor login",
        detail: null,
      },
      error: null,
      retryAt: null,
      successfulAt: null,
      refreshDeferred: null,
      lastSuccessful: null,
      loginErrors: [],
    },
    {
      id: "rep_antigravity_manual",
      accountLabel: "Google",
      fetchedAt: isoPlus(-5_000),
      sourceId: "antigravity",
      sourceLabel: "Antigravity",
      icon: "antigravity",
      defaultEnabled: false,
      providerInstances: [{ id: "agy", label: "Antigravity" }],
      refresh: "manual",
      status: "not_fetched",
      planLabel: null,
      observedAt: null,
      windows: [],
      balances: [],
      details: [],
      problem: null,
      error: null,
      retryAt: null,
      successfulAt: null,
      refreshDeferred: null,
      lastSuccessful: null,
      loginErrors: [],
    },
    {
      id: "rep_minimax_error",
      accountLabel: "CN",
      fetchedAt: isoPlus(-5_000),
      sourceId: "minimax",
      sourceLabel: "MiniMax",
      icon: "generic",
      defaultEnabled: false,
      providerInstances: [],
      refresh: "automatic",
      status: "error",
      planLabel: null,
      observedAt: null,
      windows: [],
      balances: [],
      details: [],
      problem: null,
      error: "Upstream timeout after 15s",
      retryAt: isoPlus(120_000),
      successfulAt: null,
      refreshDeferred: null,
      lastSuccessful: null,
      loginErrors: [],
    },
  ];
}

export interface UsageFixtureProps {
  /** Initial fixture scenario (`"default" | "cold_start_2lines" | "narrow" | "legacy_host" | "disabled" | "modal_open"`). */
  mode?: string;
  /** Optional presentation override for modal verification. */
  forcePresentation?: "dialog" | "sheet";
  /** Optional explicit reduced motion override. */
  reducedMotion?: boolean;
}

/**
 * Reusable Usage verification fixture component consumed by both
 * headless `usage_surface.test.tsx` and Ticket 11's live Windows 11 screenshot run.
 */
export function UsageFixtureSurface(props: UsageFixtureProps): JSX.Element {
  const mode = () => props.mode ?? "default";
  const subscribeCalls = signal<string[]>([]);
  const lastRefreshPayload = signal<string>("none");
  const mockEnabled = signal(mode() !== "disabled");

  const features = (): HostServerFeaturesDto => ({
    mcpServer: true,
    mcpServerOauth: true,
    tunnelProviders: true,
    usageSetting: mode() !== "legacy_host",
    usageSources: true,
    usageReportUpdates: true,
    providerUsageList: true,
    workspaceScriptManagement: true,
    workspaceScriptTunnels: true,
    speechSettings: true,
    workflows: true,
    tailscale: true,
    connectedClients: true,
    daemonPasswordManagement: true,
    daemonStatusRpc: true,
    terminalsSurviveRestart: true,
  });

  const sampleReports = buildSampleUsageReports();

  const mockClient: UsageClient = {
    getServerFeatures: () => features(),
    async usageListReports(input?: UsageListReportsInputDto | null) {
      lastRefreshPayload.set(JSON.stringify(input ?? {}));
      if (mode() === "cold_start_2lines") {
        // Hold cold-start loading state deterministically for Skeleton checks & screenshots.
        return await new Promise(() => {});
      }
      return {
        requestId: input?.requestId ?? "req_fixture",
        error: null,
        reports: mode() === "empty" ? [] : sampleReports,
      };
    },
    async usageSubscribeReports(enabled: boolean) {
      subscribeCalls.update((prev) => [...prev, String(enabled)]);
      return true;
    },
    async usageGetEnabled(): Promise<DaemonUsageSettingDto> {
      return {
        enabled: mockEnabled(),
        supported: features().usageSetting,
      };
    },
    async usageSetEnabled(enabled: boolean): Promise<DaemonUsageSettingDto> {
      mockEnabled.set(enabled);
      return {
        enabled,
        supported: features().usageSetting,
      };
    },
  };

  resetUsageStore();
  if (mode() === "cold_start_2lines") {
    setSummaryLines(2);
    setUsageLoading(true);
    setUsageSetting({ enabled: true, supported: true });
  } else if (mode() === "disabled") {
    setUsageSetting({ enabled: false, supported: true });
    replaceUsageReports([]);
  } else if (mode() === "legacy_host") {
    setUsageSetting({ enabled: true, supported: false });
    replaceUsageReports(sampleReports);
    setUsagePins([
      { sourceId: "claude", windowId: "5h" },
      { sourceId: "claude", windowId: "wk" },
      { sourceId: "openrouter-host", balanceId: "credits" },
    ]);
  } else if (mode() === "default_unmodified_pins") {
    setUsageSetting({ enabled: true, supported: true });
    replaceUsageReports(sampleReports);
  } else if (mode() === "empty") {
    setUsageSetting({ enabled: true, supported: true });
    replaceUsageReports([]);
  } else {
    setUsageSetting({ enabled: true, supported: true });
    replaceUsageReports(sampleReports);
    setUsagePins([
      { sourceId: "claude", windowId: "5h" },
      { sourceId: "claude", windowId: "wk" },
      { sourceId: "openrouter-host", balanceId: "credits" },
    ]);
    if (mode() === "modal_open") {
      openUsageModal("host_fixture");
    }
  }

  return (
    <Scroll class="flex-1 bg-background">
      <View class="gap-4 p-4">
        <UsageSettingsSection client={mockClient} />

        <Surface variant="card" class="gap-2 p-3">
          <Text role="header" class="text-xs font-semibold text-muted-foreground">
            Sidebar Footer Preview
          </Text>
          <View
            class="border-t border-border pt-2"
            style={{ width: mode() === "narrow" ? 116 : 320 }}
          >
            <UsageSidebarItem
              availableWidth={mode() === "narrow" ? 116 : 320}
              reducedMotion={props.reducedMotion}
            />
          </View>
        </Surface>

        <Surface variant="card" class="gap-2 p-3">
          <Text role="header" class="text-xs font-semibold text-muted-foreground">
            Agent Session Context Card
          </Text>
          <AgentSessionUsageCard
            providerId={mode() === "no_agent_report" ? "unknown-provider" : "claude"}
            nowMs={USAGE_FIXTURE_NOW_MS}
          />
          <Separator />
          <View class="flex-row items-center gap-2">
            <Button
              testID="fixture-open-modal-btn"
              variant="outline"
              size="sm"
              onPress={() => openUsageModal("host_fixture")}
            >
              Open Usage Modal
            </Button>
          </View>
        </Surface>

        <View testID="usage-fixture-audit" class="gap-0.5">
          <Text testID="audit-enabled" class="text-xs text-muted-foreground">{() => `ENABLED=${usageSetting().enabled}|SUPPORTED=${usageSetting().supported}`}</Text>
          <Text testID="audit-modal" class="text-xs text-muted-foreground">{() => `MODAL=${usageModalOpen()}`}</Text>
          <Text testID="audit-subscribes" class="text-xs text-muted-foreground">{() => `SUB=${subscribeCalls().join(",")}`}</Text>
          <Text testID="audit-refresh" class="text-xs text-muted-foreground">{() => `REFRESH=${lastRefreshPayload()}`}</Text>
          <Text testID="audit-count" class="text-xs text-muted-foreground">{() => `REPORTS=${usageReports().length}`}</Text>
        </View>

        <UsageModal
          client={mockClient}
          forcePresentation={props.forcePresentation}
          nowMs={USAGE_FIXTURE_NOW_MS}
          reducedMotion={props.reducedMotion}
        />
      </View>
    </Scroll>
  );
}

function UsageFixtureApp(): JSX.Element {
  const mode = signal<string | null>(null);
  effect(() => {
    void Storage.getItem(USAGE_FIXTURE_MODE_KEY).then((val) => {
      setLocale("en");
      mode.set(val ?? "default");
    });
  });

  return (
    <View class="flex-1 bg-background">
      {() =>
        mode() === null ? null : (
          <UsageFixtureSurface mode={mode()!} reducedMotion={reduceMotion()} />
        )
      }
    </View>
  );
}

mount(() => UsageFixtureApp);
