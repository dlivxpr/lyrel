import { effect, mount, Scroll, signal, Storage, Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import { HostRuntime, type HostApi } from "lyrel-native";
import {
  ArchivedWorkspacesDialog,
  runSafeArchiveWorkspaceFlow,
} from "../components/WorkspaceArchiveFlow";
import {
  AgentControls,
  type DraftOptionSelection,
  type ProviderCatalogSnapshot,
} from "../composer";
import { ProvidersListAndItem } from "../pages/settings/providers/ProvidersListAndItem";
import {
  NewWorkspaceDialog,
  type ProjectOptionItem,
} from "./NewWorkspaceDialog";
import { refreshDirectoryMirror } from "../store/workspace_catalog_store";
import { Button, Surface } from "../ui";

const FIXTURE_STORAGE_KEY = "lyrel.fixture.worktree_and_providers";

interface FixtureConfig {
  hostId: string;
  projectId: string;
  projectName: string;
  repoRoot: string;
}

export function WorktreeAndProvidersFixture(): JSX.Element {
  const cfg = signal<FixtureConfig | null>(null);
  const newWsOpen = signal(false);
  const archivedOpen = signal(false);
  const selectedProviderId = signal<string | null>(null);
  const statusText = signal("");
  const lastCreatedWsId = signal("");
  const lastCreatedCwd = signal("");
  const lastKeptRef = signal("");

  const selection = signal<DraftOptionSelection>({
    provider: "mock",
    model: "five-minute-stream",
    mode: "load-test",
    thinking: "low",
    options: {},
  });
  const catalogs = signal<ProviderCatalogSnapshot[]>([
    {
      provider: "mock",
      available: true,
      capabilities: {
        supportsStreaming: true,
        supportsReasoningStream: true,
        supportsToolInvocations: true,
        supportsRewindConversation: true,
        supportsSteer: true,
      },
      models: [
        {
          provider: "mock",
          id: "five-minute-stream",
          label: "Five minute stream",
          isDefault: true,
          isSelectable: true,
          thinkingOptions: [{ id: "low", label: "Low", isDefault: true }],
          defaultThinkingOptionId: "low",
        },
      ],
      modes: [{ id: "load-test", label: "Load test" }],
      slashCommands: [],
      controls: [],
    },
    {
      provider: "offline-acp",
      available: false,
      extends: "acp",
      displayName: "Offline ACP",
      error: "CLI binary not found",
      capabilities: {
        supportsStreaming: false,
        supportsReasoningStream: false,
        supportsToolInvocations: false,
        supportsRewindConversation: false,
        supportsSteer: false,
      },
      models: [],
      modes: [],
      slashCommands: [],
      controls: [],
    },
  ]);

  effect(() => {
    void Storage.getItem(FIXTURE_STORAGE_KEY).then((raw) => {
      if (!raw) return;
      try {
        cfg.set(JSON.parse(raw) as FixtureConfig);
        void refreshDirectoryMirror({ subscribe: false });
      } catch {
        // Ignore malformed test fixture config.
      }
    });
  });

  const getApi = (): HostApi | null => {
    const c = cfg();
    if (!c) return null;
    try {
      return HostRuntime.getApi(c.hostId);
    } catch {
      return null;
    }
  };

  const projects = (): ProjectOptionItem[] => {
    const c = cfg();
    return c
      ? [
          {
            projectId: c.projectId,
            displayName: c.projectName,
            rootPath: c.repoRoot,
          },
        ]
      : [];
  };

  const handleArchiveCreated = async () => {
    const c = cfg();
    if (!c || !lastCreatedWsId()) return;
    await runSafeArchiveWorkspaceFlow({
      hostId: c.hostId,
      workspaceId: lastCreatedWsId(),
      workspaceName: lastCreatedWsId(),
      onNotice: ({ message, keptRef }) => {
        statusText.set(message);
        if (keptRef) lastKeptRef.set(keptRef);
      },
    });
  };

  const handleRefreshAgentControls = async () => {
    const api = getApi();
    if (!api) return;
    try {
      await api.refreshProvidersSnapshot(cfg()?.repoRoot ?? null, ["mock"]);
      statusText.set(t("shell.providers.snapshotRefreshed"));
    } catch (err) {
      statusText.set(String(err));
    } finally {
      api.dispose();
    }
  };

  return (
    <Scroll testID="wt-providers-fixture-scroll" class="flex-1 bg-background">
      <View testID="wt-providers-fixture-root" class="gap-3 p-4">
        <View class="flex-row flex-wrap items-center gap-2">
          <Button
            testID="wt-open-new-workspace"
            variant="primary"
            size="sm"
            onPress={() => newWsOpen.set(true)}
          >
            Open New Workspace
          </Button>
          <Button
            testID="wt-archive-last-created"
            variant="destructive"
            size="sm"
            onPress={() => void handleArchiveCreated()}
          >
            Archive Created
          </Button>
          <Button
            testID="wt-open-archived"
            variant="outline"
            size="sm"
            onPress={() => archivedOpen.set(true)}
          >
            Open Archived
          </Button>
        </View>

        <Surface variant="muted" class="gap-1 border border-border p-2">
          <Text testID="wt-status-text" class="text-xs text-foreground">
            {statusText()}
          </Text>
          <Text testID="wt-last-ws-id" class="font-mono text-xs text-muted-foreground">
            {lastCreatedWsId()}
          </Text>
          <Text testID="wt-last-ws-cwd" class="font-mono text-xs text-muted-foreground">
            {lastCreatedCwd()}
          </Text>
          <Text testID="wt-last-kept-ref" class="font-mono text-xs text-muted-foreground">
            {lastKeptRef()}
          </Text>
        </Surface>

        <Surface variant="card" class="gap-2 border border-border p-3">
          <AgentControls
            testID="wt-agent-controls"
            catalogs={catalogs()}
            selection={selection()}
            onChangeSelection={(next) => selection.set(next)}
            onRefreshCatalogs={() => void handleRefreshAgentControls()}
          />
        </Surface>

        <View class="min-h-[480px]">
          <ProvidersListAndItem
            hostId={cfg()?.hostId ?? null}
            selectedProviderId={selectedProviderId()}
            onOpenProvider={(pid) => selectedProviderId.set(pid)}
            onBack={() => selectedProviderId.set(null)}
          />
        </View>

        <NewWorkspaceDialog
          open={newWsOpen()}
          projects={projects()}
          getApi={getApi}
          disposeApi
          onOpenChange={(open) => newWsOpen.set(open)}
          onWorkspaceCreated={({ workspaceId, cwd, title }) => {
            if (workspaceId) lastCreatedWsId.set(workspaceId);
            lastCreatedCwd.set(cwd);
            statusText.set(
              t("composerControls.newWorkspaceProgressCreated", { name: title ?? cwd }),
            );
          }}
        />

        <ArchivedWorkspacesDialog
          open={archivedOpen()}
          hostId={cfg()?.hostId ?? null}
          onOpenChange={(open) => archivedOpen.set(open)}
          onRestored={(_id, name) => {
            statusText.set(t("shell.archive.undoSuccess", { name }));
          }}
        />
      </View>
    </Scroll>
  );
}

mount(() => <WorktreeAndProvidersFixture />);
