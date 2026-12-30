import { mount, signal, Storage, Text, View } from "nsh";
import type { TimelineItemDto } from "lyrel-native";
import { OnboardingWizard } from "../onboarding";
import { NewWorkspaceScreen } from "./NewWorkspaceScreen";
import { RichComposer } from "../composer";
import { AgentTimeline } from "./AgentTimeline";
import { Button } from "../ui";

const MODE_KEY = "lyrel.uiParityBugs.mode";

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

  void Storage.getItem(MODE_KEY).then((val) => {
    mode.set(val ?? "onboarding");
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
                paseoCompact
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
        return <View />;
      }}
    </View>
  );
});
