import { effect, mount, signal, Storage, Text, View, type JSX } from "nsh";
import { HostRuntime } from "lyrel-native";
import { AgentSessionPane } from "../agent_session/AgentSessionPane";
import { SubagentTimelinePane } from "../agent_session/SubagentTimelinePane";
import { MobileSheetStack } from "../components/MobileSheetStack";
import type { SubagentTrackItem } from "./tracks";
import { Badge, Button, type RichEditorRef } from "../ui";
import { extractPlainTextFromRichDoc } from "./rich_doc_codec";
import { listPersistentDockPanelIds } from "../store";

export const TRACKS_FIXTURE_KEY = "lyrel.fixture.tracks";

export interface TracksFixtureConfig {
  mode: "desktop" | "mobile";
  hostId: string;
  agentId: string;
  cwd: string;
  workspaceId?: string;
  supportsSteerOverride?: boolean;
}

/**
 * Dedicated E2E fixture for `QueueTrack`, `SubagentsTrack` with Background
 * filtering, `TasksTrack`, `HeartbeatPill` CRUD, running-turn Queue vs Steer capability
 * gate, permission-blocked auto-deny-then-steer, Stop/Escape `held`, and retracted unread
 * steer one-click refill across BOTH Desktop and Mobile viewports.
 */
export function TracksFixture(): JSX.Element {
  const config = signal<TracksFixtureConfig | null>(null);
  const desktopSubagent = signal<SubagentTrackItem | null>(null);
  const editorPlain = signal("");
  let editorRef: RichEditorRef | null = null;

  effect(() => {
    void (async () => {
      try {
        const raw = await Storage.getItem(TRACKS_FIXTURE_KEY);
        if (raw) {
          config.set(JSON.parse(raw) as TracksFixtureConfig);
          return;
        }
      } catch {
        // Fallback ignored.
      }
      config.set({
        mode: "desktop",
        hostId: "unconfigured",
        agentId: "unconfigured",
        cwd: ".",
      });
    })();
  });

  const inspectEditorText = async () => {
    if (!editorRef) {
      editorPlain.set("");
      return;
    }
    const doc = await editorRef.docJson();
    editorPlain.set(extractPlainTextFromRichDoc(doc));
  };

  return (
    <View testID="tracks-fixture-root" class="flex-1 bg-background text-foreground">
      {() => {
        const cfg = config();
        if (!cfg) {
          return <Text class="p-3 text-xs text-muted-foreground">Loading fixture…</Text>;
        }
        const host = HostRuntime.listHosts().find((h) => h.hostId === cfg.hostId);
        if (!host || host.state !== "connected") {
          return (
            <Text testID="tracks-fixture-disconnected" class="p-3 text-xs text-destructive">
              Host {cfg.hostId} not connected
            </Text>
          );
        }

        return (
          <View class="flex-1">
            {/* Compact test telemetry strip */}
            <View class="flex-row flex-wrap items-center justify-between gap-2 border-b border-border bg-card px-2 py-1">
              <View class="flex-row items-center gap-1.5">
                <Badge testID="tracks-fixture-mode" variant="outline" size="sm">
                  {cfg.mode}
                </Badge>
                <Badge testID="tracks-fixture-persistent-tabs" variant="outline" size="sm">
                  {`dockTabs:${listPersistentDockPanelIds().length}`}
                </Badge>
              </View>
              <View class="flex-row items-center gap-1.5">
                <Button
                  testID="tracks-fixture-read-editor-btn"
                  variant="ghost"
                  size="sm"
                  onPress={() => void inspectEditorText()}
                >
                  Inspect input
                </Button>
                <Text testID="tracks-fixture-editor-text" class="text-xs text-foreground">
                  {editorPlain()}
                </Text>
              </View>
            </View>

            <View class="min-h-0 flex-1 flex-row">
              <View class="min-h-0 flex-1">
                <AgentSessionPane
                  hostId={cfg.hostId}
                  agentId={cfg.agentId}
                  workspaceId={cfg.workspaceId ?? cfg.hostId}
                  cwd={cfg.cwd}
                  initialProvider="mock"
                  title="Tracks Test Session"
                  forceDesktopComposer={cfg.mode === "desktop"}
                  supportsSteerOverride={cfg.supportsSteerOverride}
                  editorRef={(ref) => {
                    editorRef = ref;
                  }}
                  onOpenSubagentDesktop={(item) => {
                    desktopSubagent.set(item);
                  }}
                />
              </View>

              {() => {
                const sub = desktopSubagent();
                if (cfg.mode !== "desktop" || !sub) return null;
                return (
                  <View
                    testID="tracks-fixture-desktop-side-pane"
                    class="w-80 border-l border-border bg-background"
                  >
                    <SubagentTimelinePane
                      hostId={cfg.hostId}
                      parentAgentId={cfg.agentId}
                      subagentId={sub.id}
                      title={sub.title}
                    />
                  </View>
                );
              }}
            </View>

            {cfg.mode === "mobile" ? <MobileSheetStack /> : null}
          </View>
        );
      }}
    </View>
  );
}

mount(() => <TracksFixture />);
