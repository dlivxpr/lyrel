import { cleanup, colorScheme, effect, signal, Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import { HostRuntime, type DiscoveredWorktreeDto, type HostApi } from "lyrel-native";
import { RichComposer } from "../composer";
import {
  AdaptiveModalSheet,
  deriveIdentityColorId,
  identityForeground,
  identityTint,
  Input,
  Select,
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
  const baseRef = signal("");
  const branchAction = signal<"branchOff" | "checkOut">("branchOff");
  const branchName = signal("");
  const branchOptions = signal<string[]>([]);
  const worktreeOptions = signal<DiscoveredWorktreeDto[]>([]);
  const branchValidating = signal(false);
  const branchValid = signal<boolean | null>(null);
  const branchValidationError = signal<string | null>(null);
  const branchCollisionWarning = signal<string | null>(null);
  let disposed = false;
  let fetchSeq = 0;
  let validationSeq = 0;
  let validationTimer: ReturnType<typeof setTimeout> | null = null;

  cleanup(() => {
    disposed = true;
    fetchSeq += 1;
    validationSeq += 1;
    if (validationTimer) {
      clearTimeout(validationTimer);
      validationTimer = null;
    }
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

  const validateBranchLive = (rawName: string) => {
    if (validationTimer) {
      clearTimeout(validationTimer);
      validationTimer = null;
    }
    const pending = props.pending;
    const trimmed = rawName.trim();
    const seq = ++validationSeq;
    if (
      !props.open ||
      !pending ||
      pending.creationMethod !== "create_worktree" ||
      branchAction() !== "branchOff" ||
      !trimmed
    ) {
      branchValidating.set(false);
      branchValid.set(null);
      branchValidationError.set(null);
      branchCollisionWarning.set(null);
      return;
    }

    const collision =
      worktreeOptions().some((w) => w.branch === trimmed) ||
      branchOptions().includes(trimmed);
    branchCollisionWarning.set(
      collision ? t("newWorkspace.baseRefCheckedOutWarning", { ref: trimmed }) : null,
    );

    branchValidating.set(true);
    validationTimer = setTimeout(() => {
      validationTimer = null;
      if (disposed || seq !== validationSeq) return;
      const api = resolveApi(pending.hostId);
      if (!api) {
        branchValidating.set(false);
        return;
      }
      void api
        .validateBranch(pending.sourceDirectory, trimmed)
        .then((res) => {
          if (disposed || seq !== validationSeq) return;
          branchValid.set(Boolean(res.valid));
          branchValidationError.set(
            res.valid ? null : t("composerDeep.worktreeBranchInvalid"),
          );
        })
        .catch((err) => {
          if (disposed || seq !== validationSeq) return;
          branchValid.set(false);
          branchValidationError.set(String(err));
        })
        .finally(() => {
          api.dispose();
          if (!disposed && seq === validationSeq) {
            branchValidating.set(false);
          }
        });
    }, 180);
  };

  let lastPendingKey = "";
  effect(() => {
    const open = props.open;
    const pending = props.pending;
    if (!open || !pending) {
      lastPendingKey = "";
      return;
    }
    const key = `${pending.creationId ?? ""}:${pending.hostId}:${pending.sourceDirectory}:${pending.creationMethod}`;
    if (key === lastPendingKey) return;
    lastPendingKey = key;

    const seq = ++fetchSeq;
    queueMicrotask(() => {
      if (disposed || seq !== fetchSeq) return;
      errorText.set(null);
      branchAction.set("branchOff");
      branchName.set(pending.worktreeSlug ?? "");
      baseRef.set("");
      branchValid.set(null);
      branchValidationError.set(null);
      branchCollisionWarning.set(null);

      if (pending.creationMethod !== "create_worktree") {
        branchOptions.set([]);
        worktreeOptions.set([]);
        return;
      }

      const api = resolveApi(pending.hostId);
      if (!api) return;
      void Promise.all([
        api.listBranchSuggestions(pending.sourceDirectory, null).catch(() => ({ branches: [] })),
        api.listWorktrees(pending.sourceDirectory).catch(() => [] as DiscoveredWorktreeDto[]),
      ])
        .then(([branchRes, worktreeList]) => {
          if (disposed || seq !== fetchSeq) return;
          const list = branchRes.branches ?? [];
          branchOptions.set(list);
          worktreeOptions.set(worktreeList);
          if (!baseRef() && list.length > 0) {
            baseRef.set(list[0]);
          }
          if (branchName().trim()) {
            validateBranchLive(branchName());
          }
        })
        .finally(() => {
          api.dispose();
        });
    });
  });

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
        const chosenAction = branchAction();
        const chosenBase = baseRef().trim() || "HEAD";
        const candidateBranch = branchName().trim() || pending.worktreeSlug?.trim() || "";
        if (chosenAction === "branchOff" && candidateBranch) {
          const check = await api.validateBranch(pending.sourceDirectory, candidateBranch);
          if (!check.valid) {
            branchValid.set(false);
            branchValidationError.set(t("composerDeep.worktreeBranchInvalid"));
            throw new Error(t("composerDeep.worktreeBranchInvalid"));
          }
          if (
            worktreeOptions().some((w) => w.branch === candidateBranch) ||
            branchOptions().includes(candidateBranch)
          ) {
            const msg = t("newWorkspace.baseRefCheckedOutWarning", {
              ref: candidateBranch,
            });
            branchCollisionWarning.set(msg);
            throw new Error(msg);
          }
        }
        wsResp = await api.createWorktreeWorkspace({
          repoRoot: pending.sourceDirectory,
          projectId: pending.projectId ?? undefined,
          title,
          baseRef: chosenBase,
          branchAction: chosenAction,
          branchName:
            chosenAction === "branchOff"
              ? candidateBranch || undefined
              : chosenBase !== "HEAD"
                ? chosenBase
                : undefined,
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
              {pending.creationMethod === "create_worktree" ? (
                <View testID="workspace-setup-worktree-options" class="gap-2 rounded-md border border-border bg-surface-1 p-2.5">
                  <View class="flex-row flex-wrap items-center gap-2">
                    {() => {
                      const opts = branchOptions();
                      const currentBase = baseRef() || opts[0] || "HEAD";
                      const items = Array.from(new Set([currentBase, ...opts])).map((b) => ({
                        value: b,
                        title: b,
                      }));
                      return (
                        <Select
                          testID="workspace-setup-base-ref-select"
                          size="sm"
                          searchable
                          value={currentBase}
                          accessibilityLabel={t("composerDeep.worktreeBaseBranchLabel")}
                          items={items}
                          class="min-w-36 flex-1"
                          onChange={({ value }) => {
                            if (value) baseRef.set(value);
                          }}
                        />
                      );
                    }}
                    <Select
                      testID="workspace-setup-branch-action-select"
                      size="sm"
                      value={branchAction()}
                      accessibilityLabel={t("composerDeep.worktreeBranchActionLabel")}
                      items={[
                        { value: "branchOff", title: t("composerDeep.worktreeBranchOff") },
                        { value: "checkOut", title: t("composerDeep.worktreeCheckOut") },
                      ]}
                      onChange={({ value }) => {
                        if (value === "branchOff" || value === "checkOut") {
                          branchAction.set(value);
                          validateBranchLive(branchName());
                        }
                      }}
                    />
                  </View>

                  {() =>
                    branchAction() === "branchOff" ? (
                      <View class="gap-1">
                        <Input
                          testID="workspace-setup-branch-name-input"
                          size="sm"
                          invalid={branchValid() === false}
                          value={branchName()}
                          placeholder={t("composerDeep.worktreeBranchNamePlaceholder")}
                          accessibilityLabel={t("composerDeep.worktreeBranchNameLabel")}
                          onChange={({ value }) => {
                            branchName.set(value);
                            validateBranchLive(value);
                          }}
                        />
                        {branchValidating() ? (
                          <Text
                            testID="workspace-setup-branch-validation"
                            class="text-xs text-muted-foreground"
                          >
                            {t("editorPanel.branchSwitcher.validating")}
                          </Text>
                        ) : branchValid() === false ? (
                          <Text
                            testID="workspace-setup-branch-validation"
                            role="alert"
                            class="text-xs text-destructive"
                          >
                            {branchValidationError() ??
                              t("composerDeep.worktreeBranchInvalid")}
                          </Text>
                        ) : branchCollisionWarning() ? (
                          <Text
                            testID="workspace-setup-branch-collision-warning"
                            role="alert"
                            class="text-xs text-warning"
                          >
                            {branchCollisionWarning()}
                          </Text>
                        ) : branchName().trim() && branchValid() === true ? (
                          <Text
                            testID="workspace-setup-branch-validation"
                            class="text-xs text-success"
                          >
                            {t("composerDeep.worktreeBranchValid")}
                          </Text>
                        ) : null}
                      </View>
                    ) : baseRef() && worktreeOptions().some((w) => w.branch === baseRef()) ? (
                      <Text
                        testID="workspace-setup-base-ref-warning"
                        role="alert"
                        class="text-xs text-warning"
                      >
                        {t("newWorkspace.baseRefCheckedOutWarning", { ref: baseRef() })}
                      </Text>
                    ) : null
                  }
                </View>
              ) : null}
              {() =>
                errorText() ? (
                  <View role="alert" class="rounded-md border border-destructive/40 bg-destructive/10 px-3 py-2">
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
