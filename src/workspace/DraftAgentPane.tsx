import { cleanup, effect, signal, Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import { HostRuntime, type HostApi } from "lyrel-native";
import {
  parseProviderSnapshots,
  resolveAvailableModels,
  RichComposer,
  type DraftOptionSelection,
} from "../composer";
import type { RichComposerHandle } from "../composer/RichComposer";
import { ArchivedAgentsLauncherList } from "../components/ArchivedAgents";
import type { ArchivedAgentSummary } from "../store/archived_agents_store";
import { openImportSessionSheet } from "../store/shell_navigation_store";
import type { DirectoryWorkspaceView } from "../store/workspace_catalog_store";
import { Button, Icon } from "../ui";

export interface DraftAgentPaneProps {
  workspace: DirectoryWorkspaceView;
  draftId: string;
  initialProvider?: string;
  initialModel?: string;
  initialThinking?: string;
  composerHandle?: (handle: RichComposerHandle) => void;
  onOpenArchivedAgent?: (agent: ArchivedAgentSummary) => void;
  onAgentCreated: (created: {
    agentId: string;
    title: string;
    providerId: string;
    modelId?: string;
    thinkingId?: string;
  }) => void;
  testID?: string;
}

/**
 * Draft **Agent session** pane shown before the first prompt creates a durable
 * agent session and promotes this tab in place.
 */
export function DraftAgentPane(props: DraftAgentPaneProps): JSX.Element {
  const initialHost = HostRuntime.listHosts().find((h) => h.hostId === props.workspace.hostId);
  const connected = signal(initialHost?.state === "connected");
  const apiReady = signal(false);
  let activeApi: HostApi | null = null;
  let disposed = false;

  effect(() => {
    const hostId = props.workspace.hostId;
    let stopEvents: (() => void) | null = null;
    disposed = false;

    try {
      activeApi = HostRuntime.getApi(hostId);
    } catch {
      activeApi = null;
    }
    const readyNow = activeApi !== null;
    queueMicrotask(() => {
      if (!disposed) {
        apiReady.set(readyNow);
      }
    });

    void HostRuntime.onEvent((evt) => {
      if (evt.hostId !== hostId || disposed) return;
      if (evt.kind === "connected" || evt.kind === "subscriptionsRestored") {
        connected.set(true);
      } else if (evt.kind === "disconnected") {
        connected.set(false);
      }
    }).then((stop) => {
      if (disposed) stop();
      else stopEvents = stop;
    });

    cleanup(() => {
      disposed = true;
      stopEvents?.();
      activeApi?.dispose();
      activeApi = null;
    });
  });

  const handleFirstSend = async (
    text: string,
    clientMessageId: string,
    attachments: Array<Record<string, unknown>>,
    selectedOpts: DraftOptionSelection,
  ): Promise<unknown> => {
    if (!activeApi) {
      throw new Error(t("composer.disconnected"));
    }
    let provider = selectedOpts.provider || props.initialProvider || "pi";
    let model = selectedOpts.model ?? props.initialModel;
    let thinking = selectedOpts.thinking ?? props.initialThinking;

    if (!selectedOpts.model) {
      try {
        const snapRaw = await activeApi.getProvidersSnapshot(props.workspace.cwd ?? null, null, null);
        const cats = parseProviderSnapshots(snapRaw);
        const targetCat =
          cats.find((c) => c.provider === provider && c.available) ??
          cats.find((c) => c.provider === "pi" && c.available) ??
          cats.find((c) => c.provider !== "mock" && c.available) ??
          cats.find((c) => c.available);
        if (targetCat) {
          provider = targetCat.provider;
          const models = resolveAvailableModels(cats, provider);
          const chosen = models.find((m) => m.isDefault) ?? models[0];
          model = model ?? chosen?.id;
          thinking = thinking ?? chosen?.defaultThinkingOptionId ?? undefined;
        }
      } catch {
        // Fallback to provider defaults.
      }
    }

    const title = props.workspace.title ?? props.workspace.displayName;
    const resp = (await activeApi.createAgent({
      provider,
      model,
      modelId: model,
      mode: selectedOpts.mode,
      modeId: selectedOpts.mode,
      thinking,
      thinkingOptionId: thinking,
      options: selectedOpts.options,
      providerOptions: selectedOpts.options,
      cwd: props.workspace.cwd,
      workspaceId: props.workspace.workspaceId,
      title,
    })) as { payload?: { agent?: { id?: string; title?: string; provider?: string } } };

    const agentId = resp?.payload?.agent?.id;
    if (!agentId) {
      throw new Error("Failed to create agent session");
    }

    const sendResp = await activeApi.sendPrompt(agentId, {
      text,
      clientMessageId,
      attachments,
    });

    props.onAgentCreated({
      agentId,
      title: resp?.payload?.agent?.title ?? title,
      providerId: resp?.payload?.agent?.provider ?? provider,
      modelId: model ?? undefined,
      thinkingId: thinking ?? undefined,
    });
    return sendResp;
  };

  return (
    <View testID={props.testID ?? "workspace-draft-pane"} class="min-h-0 flex-1 bg-background">
      <View class="flex-1 items-center justify-center gap-3 px-6">
        <Text class="text-sm font-medium text-foreground">
          {props.workspace.title ?? props.workspace.displayName}
        </Text>
        <Text class="text-xs text-muted-foreground">
          {props.workspace.cwd}
        </Text>
        <Button
          testID="draft-agent-import-session-btn"
          variant="outline"
          size="sm"
          class="rounded-full border-border-accent bg-surface-1 px-3.5"
          onPress={() => openImportSessionSheet()}
        >
          <View class="flex-row items-center gap-1.5">
            <Icon name="download" size="sm" tone="muted-foreground" />
            <Text class="text-xs font-medium text-foreground">
              {t("newWorkspace.importSession")}
            </Text>
          </View>
        </Button>
        {props.onOpenArchivedAgent ? (
          <ArchivedAgentsLauncherList
            hostId={props.workspace.hostId}
            workspaceId={props.workspace.workspaceId}
            onSelectAgent={props.onOpenArchivedAgent}
          />
        ) : null}
      </View>

      <RichComposer
        hostId={props.workspace.hostId}
        workspaceId={props.workspace.workspaceId}
        draftId={props.draftId}
        cwd={props.workspace.cwd}
        getApi={() => activeApi}
        apiReady={apiReady()}
        connected={connected()}
        isRunning={false}
        initialProvider={props.initialProvider}
        initialModel={props.initialModel}
        initialThinking={props.initialThinking}
        compact
        onSend={handleFirstSend}
        composerHandle={props.composerHandle}
      />
    </View>
  );
}
