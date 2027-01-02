import {
  cleanup,
  effect,
  lifecycle,
  platform,
  signal,
  Text,
  View,
  windowSize,
  type JSX,
} from "nsh";
import { t } from "nsh/i18n";
import { BackHandler } from "nsh/mobile";
import { HostRuntime, type HostApi } from "lyrel-native";
import { COMMAND_IDS, commandBus } from "../actions";
import { NewWorkspaceDialog } from "../workspace/NewWorkspaceDialog";
import { registerMobileCommands } from "../mobile/mobile_commands";
import { MobilePhoneShell } from "../mobile/MobilePhoneShell";
import { MobileTabletShell } from "../mobile/MobileTabletShell";
import {
  handleMobileBack,
  isTabletViewport,
  navigateMobile,
  setMobilePanel,
  setShellStatusBanner,
  shellStatusBanner,
} from "../store";
import {
  hostsMirror,
  projectsMirror,
  refreshDirectoryMirror,
  type DirectoryWorkspaceView,
} from "../store/workspace_catalog_store";
import { Button } from "../ui";
import { hydrateUsagePrefs, UsageModal } from "../usage";
import { voiceSessionStore } from "../voice";
import { CommandCenter } from "./CommandCenter";
import { KeyboardShortcutsDialog } from "./KeyboardShortcutsDialog";
import { MobileInputAccessory } from "./MobileInputAccessory";
import { MobileSheetStack } from "./MobileSheetStack";
import { runSafeArchiveWorkspaceFlow } from "./WorkspaceArchiveFlow";

export interface MobileShellProps {
  /** Renders the Settings page inside the mobile workspace panel/column. */
  renderSettings: () => JSX.Element;
  /** Renders the UI Gallery debug view. */
  renderGallery: () => JSX.Element;
}

/**
 * Non-desktop adaptive application shell (`platform.desktop === false`):
 * - Split (`>= 600pt`): native `SplitView` with sidebar / content / detail `NavStack`s
 * - Compact (`< 600pt`): Left (`sidebar`) / Center (`workspace`) / Right (`info`)
 *   3-panel native spring swipe with header panel controls and no fixed bottom bar
 * - Single global **Sheet** stack supporting transient **Sheet tab** views
 * - iOS `InputAccessoryView` keyboard bar (omitted on non-iOS)
 * - Android `BackHandler` popping strictly: top overlay/`Sheet` → center panel → nav stack
 */
export function MobileShell(props: MobileShellProps): JSX.Element {
  void hydrateUsagePrefs();
  const disposeVoiceCallbacks = voiceSessionStore.setCallbacks({
    onOpenSpeechSettings: () => {
      void voiceSessionStore.closePanel("sheet_closed");
      navigateMobile({ kind: "settings", section: "speech" });
      setMobilePanel("workspace");
    },
    onOpenTimeline: ({ hostId, agentId }) => {
      void voiceSessionStore.closePanel("sheet_closed");
      if (!hostId || !agentId) return;
      navigateMobile({ kind: "agent", hostId, agentId });
      setMobilePanel("workspace");
    },
  });
  cleanup(disposeVoiceCallbacks);
  effect(() => {
    const state = lifecycle();
    if (state === "background" || state === "inactive") {
      let alive = true;
      queueMicrotask(() => {
        if (alive) void voiceSessionStore.handleLifecycleChange(state);
      });
      cleanup(() => {
        alive = false;
      });
    }
  });
  const quickDraft = signal("");
  const newWorkspaceOpen = signal(false);
  const statusNotice = signal<string | null>(null);
  const stopCommands = registerMobileCommands();

  const stops: Array<() => void> = [stopCommands];
  if (platform.os === "android") {
    stops.push(BackHandler.on("press", () => handleMobileBack()));
  }

  cleanup(() => {
    for (const stop of stops) stop();
  });

  const activeHost = () =>
    hostsMirror().find((h) => h.state === "connected") ?? hostsMirror()[0] ?? null;

  const resolveActiveHostApi = (): HostApi | null => {
    const target = activeHost();
    if (!target) return null;
    try {
      return HostRuntime.getApi(target.hostId);
    } catch {
      return null;
    }
  };

  const handleOpenNewWorkspace = () => {
    if (activeHost()?.state === "connected") {
      newWorkspaceOpen.set(true);
    } else {
      navigateMobile({ kind: "settings", section: "hosts" });
      setMobilePanel("workspace");
    }
  };

  const handleArchiveWorkspace = (ws: DirectoryWorkspaceView) => {
    void runSafeArchiveWorkspaceFlow({
      hostId: ws.hostId,
      workspaceId: ws.workspaceId,
      workspaceName: ws.title ?? ws.displayName,
      onArchived: async () => {
        await refreshDirectoryMirror();
      },
      onNotice: ({ message }) => statusNotice.set(message),
    });
  };

  const handleOpenWorkspace = (ws: DirectoryWorkspaceView) => {
    navigateMobile({
      kind: "workspace",
      hostId: ws.hostId,
      workspaceId: ws.workspaceId,
    });
    setMobilePanel("workspace");
  };

  return (
    <View testID="mobile-shell-root" class="flex-1 bg-background text-foreground">
      {() => {
        const notice = statusNotice() ?? shellStatusBanner();
        return notice ? (
          <View
            testID="mobile-status-banner"
            class="flex-row items-center justify-between gap-2 border-b border-border bg-muted px-3 py-1.5"
          >
            <Text class="flex-1 text-xs text-muted-foreground">{notice}</Text>
            <Button
              variant="ghost"
              size="sm"
              onPress={() => {
                statusNotice.set(null);
                setShellStatusBanner(null);
              }}
            >
              {t("ui.dismiss")}
            </Button>
          </View>
        ) : null;
      }}

      {() =>
        isTabletViewport(windowSize().width) ? (
          <MobileTabletShell
            renderSettings={props.renderSettings}
            renderGallery={props.renderGallery}
            quickDraft={quickDraft}
            onQuickDraftChange={(next) => quickDraft.set(next)}
            onOpenWorkspace={handleOpenWorkspace}
            onNewWorkspace={handleOpenNewWorkspace}
            onOpenArchived={() => void commandBus.execute(COMMAND_IDS.commandCenterArchived, "button")}
            onArchiveWorkspace={handleArchiveWorkspace}
          />
        ) : (
          <MobilePhoneShell
            renderSettings={props.renderSettings}
            renderGallery={props.renderGallery}
            quickDraft={quickDraft}
            onQuickDraftChange={(next) => quickDraft.set(next)}
            onOpenWorkspace={handleOpenWorkspace}
            onNewWorkspace={handleOpenNewWorkspace}
            onOpenArchived={() => void commandBus.execute(COMMAND_IDS.commandCenterArchived, "button")}
            onArchiveWorkspace={handleArchiveWorkspace}
          />
        )
      }

      <MobileInputAccessory
        onInsertAt={() => quickDraft.update((prev) => `${prev}@`)}
        onInsertSlash={() => quickDraft.update((prev) => `${prev}/`)}
        onDismiss={() => {
          // Focus dismissal is handled natively on iOS keyboard accessory action.
        }}
      />

      <NewWorkspaceDialog
        open={newWorkspaceOpen()}
        projects={
          activeHost()
            ? projectsMirror().filter((p) => p.hostId === activeHost()!.hostId)
            : []
        }
        getApi={resolveActiveHostApi}
        disposeApi
        onOpenChange={(open) => newWorkspaceOpen.set(open)}
        onWorkspaceCreated={({ title, cwd }) => {
          statusNotice.set(
            t("composerControls.newWorkspaceProgressCreated", { name: title ?? cwd }),
          );
          void refreshDirectoryMirror();
        }}
      />

      <MobileSheetStack />
      <CommandCenter onOpenWorkspace={handleOpenWorkspace} />
      <KeyboardShortcutsDialog />
      <UsageModal />
    </View>
  );
}
