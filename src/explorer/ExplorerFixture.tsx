import { effect, mount, signal, Storage, Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import { MobileSheetStack } from "../components/MobileSheetStack";
import {
  getExplorerTreeState,
  getWorkspaceTabs,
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
}

export default function ExplorerFixture(): JSX.Element {
  const cfg = signal<FixtureConfig | null>(null);
  const activeWs = signal<"A" | "B">("A");
  const popOutCount = signal(0);
  const lastDownloadUrl = signal("");
  const lastResolveConflicts = signal("");
  const lastOpened = signal("");

  effect(() => {
    void (async () => {
      const raw = await Storage.getItem(EXPLORER_FIXTURE_KEY);
      if (!raw) return;
      try {
        cfg.set(JSON.parse(raw) as FixtureConfig);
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
        <Text testID="fixture-sheet-tabs" class="text-xs text-muted-foreground">
          {`sheetTabs:${mobileSheetTabCount()}`}
        </Text>
        <Text testID="fixture-persistent-tabs" class="text-xs text-muted-foreground">
          {`persistentTabs:${listPersistentDockPanelIds().length}`}
        </Text>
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

      {() => (cfg()?.mode === "mobile" ? <MobileSheetStack /> : null)}
    </View>
  );
}

mount(() => <ExplorerFixture />);
