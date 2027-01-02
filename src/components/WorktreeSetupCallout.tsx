import { cleanup, effect, signal, Storage, Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import { HostRuntime } from "lyrel-native";
import { Button, IconButton } from "../ui";
import { projectsMirror, type DirectoryWorkspaceView } from "../store/workspace_catalog_store";

const DISMISSED_KEY = "lyrel.worktree_setup_callout.dismissed.v1";

function hasWorktreeSetupCommands(configJson: string | null | undefined): boolean {
  if (!configJson) return false;
  try {
    const parsed = JSON.parse(configJson) as {
      worktree?: { setup?: string | string[] };
    };
    const setup = parsed?.worktree?.setup;
    if (typeof setup === "string") return setup.trim().length > 0;
    if (Array.isArray(setup)) {
      return setup.some((cmd) => typeof cmd === "string" && cmd.trim().length > 0);
    }
    return false;
  } catch {
    return false;
  }
}

export interface WorktreeSetupCalloutProps {
  readonly activeWorkspace: () => DirectoryWorkspaceView | null;
  readonly onOpenProjectSettings: (hostId: string, projectId: string) => void;
}

/**
 * Sidebar callout prompting users to configure worktree setup scripts
 * when viewing a Git workspace whose project has none configured yet.
 */
export function WorktreeSetupCallout(props: WorktreeSetupCalloutProps): JSX.Element {
  const missingForProject = signal<{ hostId: string; projectId: string } | null>(null);
  const dismissedKeys = signal<ReadonlySet<string>>(new Set());
  let disposed = false;
  let checkSeq = 0;

  void Storage.getItem(DISMISSED_KEY).then((raw) => {
    if (disposed || !raw) return;
    try {
      const list = JSON.parse(raw) as unknown;
      if (Array.isArray(list)) {
        dismissedKeys.set(new Set(list.filter((item): item is string => typeof item === "string")));
      }
    } catch {
      // Ignore malformed storage.
    }
  });

  cleanup(() => {
    disposed = true;
    checkSeq += 1;
  });

  effect(() => {
    const ws = props.activeWorkspace();
    const projectId = ws?.projectId ?? null;
    const isGit = Boolean(ws && (ws.kind === "worktree" || ws.branch));
    const project = projectId
      ? projectsMirror().find((p) => p.hostId === ws?.hostId && p.projectId === projectId)
      : null;

    if (!ws || !project || !isGit) {
      queueMicrotask(() => {
        if (!disposed) missingForProject.set(null);
      });
      return;
    }

    const calloutKey = `worktree-setup-missing:${ws.hostId}:${project.projectId}`;
    if (dismissedKeys().has(calloutKey)) {
      queueMicrotask(() => {
        if (!disposed) missingForProject.set(null);
      });
      return;
    }

    const seq = ++checkSeq;
    const hostId = ws.hostId;
    const repoRoot = project.rootPath;
    const pid = project.projectId;
    queueMicrotask(() => {
      if (disposed || seq !== checkSeq) return;
      let api;
      try {
        api = HostRuntime.getApi(hostId);
      } catch {
        return;
      }
      void api
        .readProjectConfig(repoRoot)
        .then((res) => {
          if (disposed || seq !== checkSeq) return;
          if (res.ok && !hasWorktreeSetupCommands(res.configJson)) {
            missingForProject.set({ hostId, projectId: pid });
          } else {
            missingForProject.set(null);
          }
        })
        .catch(() => {
          if (!disposed && seq === checkSeq) missingForProject.set(null);
        })
        .finally(() => api.dispose());
    });
  });

  const dismiss = (hostId: string, projectId: string) => {
    const calloutKey = `worktree-setup-missing:${hostId}:${projectId}`;
    const next = new Set(dismissedKeys());
    next.add(calloutKey);
    dismissedKeys.set(next);
    missingForProject.set(null);
    void Storage.setItem(DISMISSED_KEY, JSON.stringify([...next])).catch(() => {});
  };

  return (
    <>
      {() => {
        const target = missingForProject();
        if (!target) return null;
        return (
          <View
            testID={`worktree-setup-callout-${target.projectId}`}
            class="gap-1.5 border-t border-border px-3 py-2"
          >
            <View class="flex-row items-center justify-between gap-1.5">
              <Text class="min-w-0 flex-1 truncate text-xs font-medium text-foreground">
                {t("sidebar.worktreeSetup.title")}
              </Text>
              <IconButton
                testID={`worktree-setup-dismiss-${target.projectId}`}
                icon="x"
                size="sm"
                variant="ghost"
                accessibilityLabel={t("ui.dismiss")}
                onPress={() => dismiss(target.hostId, target.projectId)}
              />
            </View>
            <Text class="text-xs leading-snug text-muted-foreground">
              {t("sidebar.worktreeSetup.description")}
            </Text>
            <Button
              testID={`worktree-setup-open-${target.projectId}`}
              variant="ghost"
              size="sm"
              class="w-full justify-center rounded-full bg-foreground hover:opacity-90 active:opacity-80"
              onPress={() => props.onOpenProjectSettings(target.hostId, target.projectId)}
            >
              <Text class="text-xs font-medium text-background">
                {t("sidebar.worktreeSetup.openProjectSettings")}
              </Text>
            </Button>
          </View>
        );
      }}
    </>
  );
}
