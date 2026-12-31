import { cleanup, colorScheme, signal, Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import { HostRuntime, type HostApi } from "lyrel-native";
import { RichComposer } from "../composer";
import {
  AdaptiveModalSheet,
  deriveIdentityColorId,
  identityForeground,
  identityTint,
} from "../ui";
import { projectInitials } from "./ProjectEditSheet";
import type { DirectoryWorkspaceView } from "./directory_state";

export interface WorkspaceSetupPendingRequest {
  readonly hostId: string;
  readonly projectId?: string | null;
  readonly sourceDirectory: string;
  readonly displayName?: string;
  readonly creationMethod: "create_worktree" | "open_project";
  readonly worktreeSlug?: string;
  readonly creationId?: string;
}

export interface WorkspaceSetupDialogProps {
  readonly open: boolean;
  readonly pending: WorkspaceSetupPendingRequest | null;
  readonly getApi?: (hostId: string) => HostApi | null;
  readonly onOpenChange: (open: boolean) => void;
  readonly onCreated?: (result: {
    workspace: DirectoryWorkspaceView;
    agentId?: string;
    provider?: string;
    model?: string;
    thinking?: string;
  }) => void;
}

/**
 * Adaptive modal sheet for creating a Workspace (worktree or project directory)
 * and immediately launching an initial Agent session from a compact `RichComposer`.
 */
export function WorkspaceSetupDialog(props: WorkspaceSetupDialogProps): JSX.Element {
  const submitting = signal(false);
  const errorText = signal<string | null>(null);
  let disposed = false;

  cleanup(() => {
    disposed = true;
  });

  const resolveTitle = (pending: WorkspaceSetupPendingRequest) => {
    if (pending.displayName?.trim()) return pending.displayName.trim();
    const parts = pending.sourceDirectory.split(/[\\/]/).filter(Boolean);
    return parts.at(-1) ?? pending.sourceDirectory;
  };

  const resolveApi = (hostId: string): HostApi | null => {
    try {
      return props.getApi ? props.getApi(hostId) : HostRuntime.getApi(hostId);
    } catch {
      return null;
    }
  };

  const handleSubmit = async (
    text: string,
    clientMessageId: string,
    attachments: Array<Record<string, unknown>>,
    options?: {
      provider?: string;
      model?: string | null;
      mode?: string | null;
      thinking?: string | null;
      options?: Record<string, unknown>;
    },
  ) => {
    const pending = props.pending;
    if (!pending || submitting()) return;
    const api = resolveApi(pending.hostId);
    if (!api) {
      errorText.set(t("workspaceSetup.errors.hostDisconnected"));
      return;
    }
    submitting.set(true);
    errorText.set(null);

    const title = text.trim().slice(0, 48) || resolveTitle(pending);
    const idemKey = pending.creationId ?? `ws_setup_${Date.now()}`;
    try {
      let wsResp: unknown;
      if (pending.creationMethod === "create_worktree") {
        wsResp = await api.createWorktreeWorkspace({
          repoRoot: pending.sourceDirectory,
          projectId: pending.projectId ?? undefined,
          title,
          baseRef: "HEAD",
          branchAction: "branchOff",
          branchName: pending.worktreeSlug,
          idempotencyKey: idemKey,
        });
      } else {
        wsResp = await api.createDirectoryWorkspace(
          pending.sourceDirectory,
          pending.projectId ?? null,
          title,
          idemKey,
        );
      }

      const rawWs = (wsResp as {
        payload?: {
          workspace?: {
            workspaceId?: string;
            id?: string;
            cwd?: string;
            displayName?: string;
            title?: string | null;
          };
        };
      })?.payload?.workspace;
      const workspaceId = rawWs?.workspaceId ?? rawWs?.id;
      if (!workspaceId) {
        throw new Error(
          pending.creationMethod === "create_worktree"
            ? t("workspaceSetup.errors.failedCreateWorktree")
            : t("workspaceSetup.errors.failedOpenProject"),
        );
      }

      const wsView: DirectoryWorkspaceView = {
        hostId: pending.hostId,
        hostLabel: pending.hostId,
        workspaceId,
        projectId: pending.projectId ?? null,
        displayName: rawWs?.displayName ?? title,
        title: rawWs?.title ?? title,
        cwd: rawWs?.cwd ?? pending.sourceDirectory,
        labels: [],
        pinned: false,
        fromCache: false,
        serviceHealth: "idle",
        updatedAt: new Date().toISOString(),
        lastUserMessageAt: new Date().toISOString(),
      };

      const provider = options?.provider || "pi";
      const agentResp = (await api.createAgent({
        provider,
        model: options?.model ?? undefined,
        modelId: options?.model ?? undefined,
        mode: options?.mode ?? undefined,
        modeId: options?.mode ?? undefined,
        thinking: options?.thinking ?? undefined,
        thinkingOptionId: options?.thinking ?? undefined,
        options: options?.options,
        providerOptions: options?.options,
        cwd: wsView.cwd,
        workspaceId: wsView.workspaceId,
        title,
      })) as { payload?: { agent?: { id?: string } } };

      const agentId = agentResp?.payload?.agent?.id;
      if (agentId && text.trim()) {
        await api.sendPrompt(agentId, {
          text: text.trim(),
          clientMessageId,
          ...(attachments.length > 0 ? { attachments } : {}),
        });
      }

      if (!disposed) {
        props.onOpenChange(false);
        props.onCreated?.({
          workspace: wsView,
          agentId,
          provider,
          model: options?.model ?? undefined,
          thinking: options?.thinking ?? undefined,
        });
      }
    } catch (err) {
      if (!disposed) errorText.set(String(err));
    } finally {
      api.dispose();
      if (!disposed) submitting.set(false);
    }
  };

  return (
    <>
      {() => {
        const pending = props.pending;
        if (!props.open || !pending) return null;
        const workspaceTitle = resolveTitle(pending);
        const colorId = deriveIdentityColorId(`${pending.hostId}:${pending.projectId ?? pending.sourceDirectory}`);
        return (
          <AdaptiveModalSheet
            testID="workspace-setup-dialog"
            open={props.open}
            title={t("workspaceSetup.title")}
            maxWidth={640}
            onOpenChange={({ open }) => props.onOpenChange(open)}
            leading={
              <View
                class="size-5 items-center justify-center rounded"
                style={{ backgroundColor: identityTint(colorId, colorScheme()) }}
              >
                <Text
                  class="text-[10px] font-semibold"
                  style={{ color: identityForeground(colorId, colorScheme()) }}
                >
                  {projectInitials(workspaceTitle).slice(0, 1)}
                </Text>
              </View>
            }
            description={workspaceTitle}
          >
            <View class="gap-3">
              {() =>
                errorText() ? (
                  <View class="rounded-md border border-destructive/40 bg-destructive/10 px-3 py-2">
                    <Text class="text-xs text-destructive">{errorText()}</Text>
                  </View>
                ) : null
              }
              <RichComposer
                testID="workspace-setup-composer"
                draftId={`workspace-setup:${pending.hostId}:${pending.sourceDirectory}`}
                paseoCompact
                flush
                autoFocus
                cwd={pending.sourceDirectory}
                getApi={() => resolveApi(pending.hostId)}
                apiReady
                connected
                isRunning={submitting()}
                onSend={handleSubmit}
              />
            </View>
          </AdaptiveModalSheet>
        );
      }}
    </>
  );
}
