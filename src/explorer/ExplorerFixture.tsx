import { effect, mount, signal, Storage, Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import { COMMAND_IDS, commandBus } from "../actions";
import { MobileSheetStack } from "../components/MobileSheetStack";
import { EditorPanel } from "../editor/EditorPanel";
import { requestActiveEditorSave } from "../store/editor_buffers_store";
import {
  getEditorJumpTarget,
  getExplorerTreeState,
  setEditorJumpTarget,
} from "../store/code_review_store";
import { getWorkspaceTabs } from "../store/editor_buffers_store";
import {
  listPersistentDockPanelIds,
  mobileSheetTabCount,
  pushMobileSheetTab,
} from "../store";
import { Button } from "../ui";
import { ExplorerSidebar, type ExplorerTabMode } from "./ExplorerSidebar";

export const EXPLORER_FIXTURE_KEY = "lyrel.fixture.s3.t08";

interface FixtureConfig {
  hostId: string;
  serverId: string;
  cwd: string;
  wsA: string;
  wsB: string;
  mode?: "desktop" | "mobile";
  defaultTab?: ExplorerTabMode;
  showEditor?: boolean;
}

export default function ExplorerFixture(): JSX.Element {
  const cfg = signal<FixtureConfig | null>(null);
  const activeWs = signal<"A" | "B">("A");
  const popOutCount = signal(0);
  const lastDownloadUrl = signal("");
  const lastResolveConflicts = signal("");
  const lastOpened = signal("");
  const lastAddedToChat = signal("");
  const editorVisible = signal(false);
  const jumpNonce = signal(0);
  const cmdSummary = signal("");
  let unregMockSave: (() => void) | null = null;
  let unregMockFind: (() => void) | null = null;
  let mockSaveDef: unknown = null;
  let mockFindDef: unknown = null;

  const refreshCmdSummary = () => {
    const curSave = commandBus.getCommand(COMMAND_IDS.editorSave);
    const curFind = commandBus.getCommand(COMMAND_IDS.paneFind);
    const saveState = curSave ? (curSave === mockSaveDef ? "mock" : "other") : "none";
    const findState = curFind ? (curFind === mockFindDef ? "mock" : "other") : "none";
    cmdSummary.set(`save:${saveState}|find:${findState}`);
  };

  effect(() => {
    void (async () => {
      const raw = await Storage.getItem(EXPLORER_FIXTURE_KEY);
      if (!raw) return;
      try {
        const parsed = JSON.parse(raw) as FixtureConfig;
        cfg.set(parsed);
        editorVisible.set(Boolean(parsed.showEditor));
        refreshCmdSummary();
      } catch {
        // invalid fixture config
      }
    })();
  });

  const currentWsId = () => {
    const c = cfg();
    if (!c) return "";
    return activeWs() === "A" ? c.wsA : c.wsB;
  };

  const formatTabs = (wsId: string) =>
    getWorkspaceTabs(wsId)
      .map((tab) => `${tab.kind}:${tab.path ?? tab.id}:${tab.pinned ? "pin" : "preview"}`)
      .join(",");

  const formatExplorer = (wsId: string) => {
    const st = getExplorerTreeState(wsId);
    return `exp:${st.expandedPaths.join(",")}|sel:${st.selectedPath ?? "none"}|q:${st.filterQuery}`;
  };

  return (
    <View testID="explorer-fixture-root" class="flex-1 gap-2 bg-background p-2">
      <View class="flex-row flex-wrap items-center gap-2">
        <Button
          testID="fixture-switch-wsa"
          size="sm"
          variant={activeWs() === "A" ? "primary" : "outline"}
          onPress={() => activeWs.set("A")}
        >
          WS-A
        </Button>
        <Button
          testID="fixture-switch-wsb"
          size="sm"
          variant={activeWs() === "B" ? "primary" : "outline"}
          onPress={() => activeWs.set("B")}
        >
          WS-B
        </Button>
        <Text testID="fixture-popout-count" class="text-xs text-muted-foreground">
          {`popout:${popOutCount()}`}
        </Text>
        <Text testID="fixture-download-url" class="text-xs text-muted-foreground">
          {`dl:${lastDownloadUrl()}`}
        </Text>
        <Text testID="fixture-resolve-conflicts" class="text-xs text-muted-foreground">
          {`resolve:${lastResolveConflicts()}`}
        </Text>
        <Text testID="fixture-last-opened" class="text-xs text-muted-foreground">
          {`opened:${lastOpened()}`}
        </Text>
        <Text testID="fixture-added-to-chat" class="text-xs text-muted-foreground">
          {`chat:${lastAddedToChat()}`}
        </Text>
        <Text testID="fixture-sheet-tabs" class="text-xs text-muted-foreground">
          {`sheetTabs:${mobileSheetTabCount()}`}
        </Text>
        <Text testID="fixture-persistent-tabs" class="text-xs text-muted-foreground">
          {`persistentTabs:${listPersistentDockPanelIds().length}`}
        </Text>
        <Text testID="fixture-jump-target" class="text-xs text-muted-foreground">
          {`jump:${getEditorJumpTarget(currentWsId())?.path ?? "none"}`}
        </Text>
        <Text testID="fixture-cmd-summary" class="text-xs text-muted-foreground">
          {`cmds:${cmdSummary()}`}
        </Text>
        {() =>
          cfg()?.showEditor ? (
            <View class="flex-row items-center gap-1">
              <Button
                testID="fixture-jump-readme-btn"
                size="sm"
                variant="outline"
                onPress={() => {
                  const next = jumpNonce() + 1;
                  jumpNonce.set(next);
                  setEditorJumpTarget(currentWsId(), {
                    path: "README.md",
                    line: 1,
                    column: 3,
                    preview: false,
                    nonce: next,
                  });
                }}
              >
                Jump README
              </Button>
              <Button
                testID="fixture-register-mock-cmds-btn"
                size="sm"
                variant="outline"
                onPress={() => {
                  unregMockSave?.();
                  unregMockFind?.();
                  unregMockSave = commandBus.registerCommand({
                    id: COMMAND_IDS.editorSave,
                    label: () => "Mock Save",
                    shortcut: "mod+s",
                    run: () => {
                      void requestActiveEditorSave();
                    },
                  });
                  unregMockFind = commandBus.registerCommand({
                    id: COMMAND_IDS.paneFind,
                    label: () => "Mock Find",
                    shortcut: "mod+f",
                    run: () => undefined,
                  });
                  mockSaveDef = commandBus.getCommand(COMMAND_IDS.editorSave) ?? null;
                  mockFindDef = commandBus.getCommand(COMMAND_IDS.paneFind) ?? null;
                  refreshCmdSummary();
                }}
              >
                Mock Cmds
              </Button>
              <Button
                testID="fixture-unregister-mock-cmds-btn"
                size="sm"
                variant="outline"
                onPress={() => {
                  unregMockSave?.();
                  unregMockSave = null;
                  unregMockFind?.();
                  unregMockFind = null;
                  refreshCmdSummary();
                }}
              >
                Unregister Cmds
              </Button>
              <Button
                testID="fixture-refresh-cmds-btn"
                size="sm"
                variant="outline"
                onPress={refreshCmdSummary}
              >
                Refresh Cmds
              </Button>
              <Button
                testID="fixture-toggle-editor-btn"
                size="sm"
                variant="outline"
                onPress={() => editorVisible.update((v) => !v)}
              >
                Toggle Editor
              </Button>
            </View>
          ) : null
        }
      </View>

      <View class="flex-row flex-wrap gap-3">
        <Text testID="fixture-wsa-tabs" class="text-xs text-foreground">
          {`tabsA:${cfg() ? formatTabs(cfg()!.wsA) : ""}`}
        </Text>
        <Text testID="fixture-wsb-tabs" class="text-xs text-foreground">
          {`tabsB:${cfg() ? formatTabs(cfg()!.wsB) : ""}`}
        </Text>
        <Text testID="fixture-wsa-exp" class="text-xs text-foreground">
          {`expA:${cfg() ? formatExplorer(cfg()!.wsA) : ""}`}
        </Text>
        <Text testID="fixture-wsb-exp" class="text-xs text-foreground">
          {`expB:${cfg() ? formatExplorer(cfg()!.wsB) : ""}`}
        </Text>
      </View>

      <View class="min-h-0 flex-1 flex-row gap-2">
        <View class="min-h-0 flex-1 overflow-hidden rounded-(--radius) border border-border">
          {() => {
            const c = cfg();
            if (!c) return null;
            const isMobile = c.mode === "mobile";
            return (
              <ExplorerSidebar
                testID="fixture-explorer"
                hostId={c.hostId}
                serverId={c.serverId}
                workspaceId={currentWsId()}
                cwd={c.cwd}
                mode={c.mode ?? "desktop"}
                defaultTab={c.defaultTab ?? "files"}
                onPopOutSidePane={
                  isMobile ? undefined : () => popOutCount.update((n) => n + 1)
                }
                onRequestResolveConflicts={(files) =>
                  lastResolveConflicts.set(files.join(","))
                }
                onDownloadReady={({ token }) => lastDownloadUrl.set(token.url)}
                onAddToChat={({ path }) => lastAddedToChat.set(`@${path}`)}
                onOpenFile={({ path, pinned }) => {
                  lastOpened.set(`file:${path}:${pinned ? "pin" : "preview"}`);
                  if (isMobile) {
                    const name = path.split("/").pop() ?? path;
                    pushMobileSheetTab({
                      id: `sheet-file-${path.replace(/[^a-zA-Z0-9_-]/g, "_")}`,
                      target: {
                        kind: "filePreview",
                        path,
                        title: t("explorer.mobile.sheetFileTitle", { name }),
                      },
                    });
                  }
                }}
                onOpenDiff={({ path, section, pinned }) => {
                  lastOpened.set(`diff:${section}:${path}:${pinned ? "pin" : "preview"}`);
                  if (isMobile) {
                    const name = path.split("/").pop() ?? path;
                    pushMobileSheetTab({
                      id: `sheet-diff-${section}-${path.replace(/[^a-zA-Z0-9_-]/g, "_")}`,
                      target: {
                        kind: "filePreview",
                        path,
                        title: t("explorer.mobile.sheetDiffTitle", { name }),
                        snippet: section,
                      },
                    });
                  }
                }}
              />
            );
          }}
        </View>
        {() => {
          const c = cfg();
          if (!c || !c.showEditor || !editorVisible()) return null;
          return (
            <View class="min-h-0 flex-1 overflow-hidden rounded-(--radius) border border-border">
              <EditorPanel
                hostId={c.hostId}
                serverId={c.serverId}
                workspaceId={currentWsId()}
                cwd={c.cwd}
                hideTabBar={false}
              />
            </View>
          );
        }}
      </View>

      {() => (cfg()?.mode === "mobile" ? <MobileSheetStack /> : null)}
    </View>
  );
}

mount(() => <ExplorerFixture />);
