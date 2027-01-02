import { mount, signal, Storage, Text, View } from "nsh";
import type { TimelineItemDto } from "lyrel-native";
import { OnboardingWizard } from "../onboarding";
import { seedDirectoryMirrorForTest } from "../store/workspace_catalog_store";
import { NewWorkspaceScreen } from "../components/NewWorkspaceScreen";
import { RichComposer } from "../composer";
import { AgentTimeline } from "../components/AgentTimeline";
import {
  archivedAgentsForWorkspace,
  recordArchivedAgent,
} from "../store/archived_agents_store";
import { ArchivedAgentCallout } from "../components/ArchivedAgents";
import { AttachmentLightbox, type AttachmentLightboxSource } from "../components/AttachmentLightbox";
import { PaneFindBar } from "../components/PaneFindBar";
import { ParentAgentCallout, ParentAgentPill } from "../components/ParentAgent";
import { TurnFooterBar } from "../timeline/TurnFooterBar";
import { WorkspaceScreen } from "../components/WorkspaceScreen";
import type { WorkspaceShortcutActions } from "../store/workspace_tabs_store";
import { WorkspaceTabRenameModal, type RenamingWorkspaceTab } from "../components/WorkspaceTabRenameModal";
import { focusMode, setFocusMode } from "../store";
import { Button } from "../ui";

const MODE_KEY = "lyrel.desktopShellFixture.mode";

const INITIAL_ITEMS: TimelineItemDto[] = [
  {
    id: "u1",
    seqStart: 1,
    seqEnd: 1,
    provider: "pi",
    itemType: "user_message",
    item: { type: "user_message", text: "你好呀" },
    turnId: "t1",
    turnTrigger: true,
    timestamp: "2026-12-30T05:38:00Z",
    streaming: false,
  },
  {
    id: "r1",
    seqStart: 2,
    seqEnd: 2,
    provider: "pi",
    itemType: "reasoning",
    item: { type: "reasoning", text: "先思考如何友好回复用户。\n\n给出简洁清晰的回答。" },
    turnId: "t1",
    turnTrigger: false,
    timestamp: "2026-12-30T05:38:01Z",
    streaming: false,
  },
  {
    id: "a1",
    seqStart: 3,
    seqEnd: 3,
    provider: "pi",
    itemType: "assistant_message",
    item: { type: "assistant_message", messageId: "m1", text: "你好呀！有什么我可以帮你的吗？" },
    turnId: "t1",
    turnTrigger: false,
    timestamp: "2026-12-30T05:38:02Z",
    streaming: false,
  },
  {
    id: "u2",
    seqStart: 4,
    seqEnd: 4,
    provider: "pi",
    itemType: "user_message",
    item: { type: "user_message", text: "你是什么模型" },
    turnId: "t2",
    turnTrigger: true,
    timestamp: "2026-12-30T05:39:00Z",
    streaming: false,
  },
  {
    id: "r2",
    seqStart: 5,
    seqEnd: 5,
    provider: "pi",
    itemType: "reasoning",
    item: { type: "reasoning", text: "用户询问当前模型身份，如实说明即可。" },
    turnId: "t2",
    turnTrigger: false,
    timestamp: "2026-12-30T05:39:01Z",
    streaming: false,
  },
  {
    id: "a2",
    seqStart: 6,
    seqEnd: 6,
    provider: "pi",
    itemType: "assistant_message",
    item: {
      type: "assistant_message",
      messageId: "m2",
      text: "我是 Kimi，由月之暗面开发。\n\n- 写代码 / 改代码：新功能、脚本、接口、小工具。",
    },
    turnId: "t2",
    turnTrigger: false,
    timestamp: "2026-12-30T05:39:02Z",
    streaming: false,
  },
];

mount(() => {
  const mode = signal<string>("loading");
  const sentTexts = signal<string[]>([]);
  const timelineItems = signal<TimelineItemDto[]>(INITIAL_ITEMS);
  const streamCount = signal(0);
  const renamingTab = signal<RenamingWorkspaceTab | null>({
    id: "agent:a1",
    kind: "agent",
    currentTitle: "Original Agent",
  });
  const renamedTo = signal<string>("");
  const parentJumps = signal<number>(0);
  const findOpen = signal(true);
  const findEvents = signal<string[]>([]);
  const timingRevealed = signal(false);
  const lightboxSource = signal<AttachmentLightboxSource | null>(null);
  let wsActions: WorkspaceShortcutActions | null = null;
  const auditItems: TimelineItemDto[] = [
    {
      id: "long-u1",
      seqStart: 1,
      seqEnd: 1,
      provider: "pi",
      itemType: "user_message",
      item: {
        type: "user_message",
        text: Array.from({ length: 14 }, (_, idx) => `Line ${idx + 1}: checking collapsed fade overlay`).join("\n"),
      },
      turnId: "t1",
      turnTrigger: true,
      timestamp: "2026-12-30T05:38:00Z",
      streaming: false,
    },
    {
      id: "tool-fetch-1",
      seqStart: 2,
      seqEnd: 2,
      provider: "pi",
      itemType: "tool_call",
      item: {
        type: "tool_call",
        name: "fetch",
        status: "completed",
        title: "Fetch spec",
        input: { url: "https://example.com/spec" },
        detail: { type: "fetch", url: "https://example.com/spec", output: "Fetched body" },
      },
      turnId: "t1",
      turnTrigger: false,
      timestamp: "2026-12-30T05:38:01Z",
      streaming: false,
    },
  ];

  void Storage.getItem(MODE_KEY).then((val) => {
    const resolved = val ?? "onboarding";
    if (resolved === "new-workspace" || resolved === "workspace-shell") {
      seedDirectoryMirrorForTest({
        hosts: [
          {
            hostId: "local",
            label: "Local",
            url: "ipc://local",
            transport: "localIpc",
            state: "connected",
            activeSubscriptions: 0,
            hasSavedPassword: false,
            keepsHostPassword: false,
          },
        ],
        projects: [
          {
            hostId: "local",
            projectId: "proj-1",
            displayName: "Demo Project",
            rootPath: "/tmp/demo-project",
          },
        ],
      });
    }
    if (resolved === "session-components") {
      recordArchivedAgent({
        id: "arch-1",
        hostId: "local",
        workspaceId: "ws-1",
        title: "Archived Session",
        provider: "pi",
        archivedAt: new Date().toISOString(),
      });
    }
    mode.set(resolved);
  });

  return (
    <View class="min-h-0 flex-1 bg-background text-foreground">
      {() => {
        const m = mode();
        if (m === "loading") return <View />;
        if (m === "onboarding") {
          return (
            <OnboardingWizard
              open
              testID="onboarding"
              onOpenChange={() => {}}
            />
          );
        }
        if (m === "new-workspace") {
          return (
            <NewWorkspaceScreen
              sidebarOpen
              initialProjectId="proj-1"
              onToggleSidebar={() => {}}
              onAddProject={() => {}}
              onLaunched={() => {}}
            />
          );
        }
        if (m === "composer-enter") {
          return (
            <View class="flex-1 justify-end p-4">
              <Text testID="sent-count">{`sent:${sentTexts().length}:${sentTexts().join("|")}`}</Text>
              <RichComposer
                testID="test-composer"
                draftId="test-enter"
                connected
                isRunning={false}
                compact
                onSend={async (text) => {
                  sentTexts.update((prev) => [...prev, text]);
                }}
              />
            </View>
          );
        }
        if (m === "timeline") {
          return (
            <View class="min-h-0 flex-1">
              <View class="flex-row gap-2 p-2">
                <Button
                  testID="btn-stream-chunk"
                  size="sm"
                  onPress={() => {
                    const next = streamCount() + 1;
                    streamCount.set(next);
                    // Simulate Rust applyBatch returning fresh DTO objects for all items
                    timelineItems.update((prev) =>
                      prev.map((it) =>
                        it.id === "a2"
                          ? {
                              ...it,
                              streaming: true,
                              item: {
                                ...(it.item as Record<string, unknown>),
                                text: `${(it.item as Record<string, unknown>).text} chunk${next}`,
                              },
                            }
                          : { ...it, item: { ...(it.item as Record<string, unknown>) } },
                      ),
                    );
                  }}
                >
                  Stream
                </Button>
              </View>
              <AgentTimeline
                items={timelineItems()}
                isRunning={false}
                hasOlder={false}
                reducedMotion
              />
            </View>
          );
        }
        if (m === "session-components") {
          return (
            <View testID="session-components-root" class="flex-1 gap-4 p-4">
              <Text testID="session-archived-count">
                {`archived:${archivedAgentsForWorkspace("local", "ws-1").length}`}
              </Text>
              <Text testID="session-parent-jumps">{`parentJumps:${parentJumps()}`}</Text>
              <Text testID="session-renamed-to">{`renamed:${renamedTo()}`}</Text>
              <Text testID="session-find-events">{`find:${findEvents().join(",")}`}</Text>

              <ParentAgentPill
                parentTitle="Main Coordinator"
                parentRunning
                onOpenParent={() => parentJumps.update((c) => c + 1)}
              />

              <ParentAgentCallout
                parentTitle="Main Coordinator"
                parentProvider="pi"
                parentRunning
                onOpenParent={() => parentJumps.update((c) => c + 1)}
              />

              <ArchivedAgentCallout hostId="local" agentId="arch-1" workspaceId="ws-1" />

              {() =>
                findOpen() ? (
                  <PaneFindBar
                    query="needle"
                    totalMatches={3}
                    activeIndex={0}
                    onQueryChange={(v) => findEvents.update((p) => [...p, `q:${v}`])}
                    onPrev={() => findEvents.update((p) => [...p, "prev"])}
                    onNext={() => findEvents.update((p) => [...p, "next"])}
                    onClose={() => {
                      findOpen.set(false);
                      findEvents.update((p) => [...p, "close"]);
                    }}
                  />
                ) : null
              }

              <TurnFooterBar
                summary={{
                  turnId: "turn-footer-test",
                  startSeq: 1,
                  endSeq: 2,
                  durationMs: 2500,
                  endedAt: "2026-12-30T05:38:02Z",
                  copyText: "Sample reply",
                  completed: true,
                }}
                timingRevealed={timingRevealed()}
                onTimingRevealChange={(_, rev) => timingRevealed.set(rev)}
              />

              <Button
                testID="session-open-rename-btn"
                size="sm"
                onPress={() =>
                  renamingTab.set({
                    id: "agent:a1",
                    kind: "agent",
                    currentTitle: "Original Agent",
                  })
                }
              >
                Open Rename
              </Button>

              <WorkspaceTabRenameModal
                renamingTab={renamingTab()}
                onClose={() => renamingTab.set(null)}
                onSubmit={async (next) => {
                  renamedTo.set(next);
                }}
              />
            </View>
          );
        }
        if (m === "media-audit") {
          return (
            <View testID="media-audit-root" class="min-h-0 flex-1 gap-2 p-2">
              <Button
                testID="media-open-lightbox-btn"
                size="sm"
                onPress={() =>
                  lightboxSource.set({
                    src: "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAAC0lEQVR4nGP4DwQACfsD/fteaysAAAAASUVORK5CYII=",
                    alt: "pixel",
                  })
                }
              >
                Open Lightbox
              </Button>
              <AgentTimeline
                items={auditItems}
                groupToolCalls={false}
                isRunning={false}
                hasOlder={false}
                reducedMotion
              />
              <AttachmentLightbox
                source={lightboxSource()}
                reducedMotion
                onClose={() => lightboxSource.set(null)}
              />
            </View>
          );
        }
        if (m === "workspace-shell") {
          return (
            <View testID="workspace-shell-root" class="min-h-0 flex-1">
              <View class="flex-row gap-2 border-b border-border px-2 py-1">
                <Button
                  testID="workspace-toggle-focus-btn"
                  size="sm"
                  onPress={() => setFocusMode(!focusMode())}
                >
                  Toggle Focus
                </Button>
                <Button
                  testID="workspace-show-new-tab-menu-btn"
                  size="sm"
                  onPress={() => wsActions?.showNewTabMenu()}
                >
                  Trigger New Tab Menu
                </Button>
              </View>
              <WorkspaceScreen
                workspace={{
                  hostId: "local",
                  hostLabel: "Local",
                  workspaceId: "ws-focus",
                  projectId: "proj-1",
                  projectName: "Demo Project",
                  displayName: "Focus Test WS",
                  title: "Focus Test WS",
                  cwd: "/tmp/demo-project",
                  labels: [],
                  pinned: false,
                  fromCache: false,
                  serviceHealth: "idle",
                }}
                sidebarOpen
                focusMode={focusMode()}
                initialTabKind="terminal"
                onDockRefChange={(_, actions) => {
                  wsActions = actions ?? null;
                }}
                onToggleSidebar={() => {}}
                onNewWorkspace={() => {}}
              />
            </View>
          );
        }
        return <View />;
      }}
    </View>
  );
});
