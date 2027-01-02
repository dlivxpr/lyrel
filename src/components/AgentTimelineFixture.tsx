import { effect, mount, signal, Storage, Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import type { TimelineItemDto } from "lyrel-native";
import {
  Badge,
  Button,
  RunningIndicator,
  StatusRing,
  ToolShimmer,
  type RichEditorRef,
} from "../ui";
import { AgentSessionPane } from "../agent_session/AgentSessionPane";
import { AgentTimeline } from "./AgentTimeline";

export const FIXTURE_CONFIG_KEY = "lyrel.fixture.agent_timeline";

export interface AgentTimelineFixtureConfig {
  mode: "live" | "static-indicators" | "pagination-and-safety";
  hostId?: string;
  agentId?: string;
  title?: string;
  readOnly?: boolean;
  reducedMotion?: boolean;
  items?: TimelineItemDto[];
  olderItems?: TimelineItemDto[];
  hasOlder?: boolean;
}

/**
 * Dedicated headless/desktop test harness for `AgentSessionPane`,
 * `AgentTimeline`, `BasicComposer`, native running indicators & `reduceMotion`.
 * Zero top-level `signal()` calls: reads initial config asynchronously from `nsh` `Storage.getItem`.
 */
export function AgentTimelineFixture(): JSX.Element {
  const config = signal<AgentTimelineFixtureConfig | null>(null);
  const reducedMotion = signal(false);
  const items = signal<TimelineItemDto[]>([]);
  const hasOlder = signal(false);
  const jumpedLinks = signal<string[]>([]);
  const blockedLinks = signal<string[]>([]);
  const loadedOlderCount = signal(0);
  const forkEvents = signal<Array<{ target: string; payloadSent: Record<string, unknown> }>>([]);
  let editorRef: RichEditorRef | null = null;

  effect(() => {
    void (async () => {
      try {
        const raw = await Storage.getItem(FIXTURE_CONFIG_KEY);
        if (raw) {
          const parsed = JSON.parse(raw) as AgentTimelineFixtureConfig;
          reducedMotion.set(Boolean(parsed.reducedMotion));
          items.set(parsed.items ?? []);
          hasOlder.set(Boolean(parsed.hasOlder));
          config.set(parsed);
          return;
        }
      } catch {
        // Fallback below.
      }
      config.set({ mode: "static-indicators", reducedMotion: false });
    })();
  });

  return (
    <View testID="fixture-root" class="flex-1 bg-background text-foreground">
      {() => {
        const cfg = config();
        if (!cfg) {
          return (
            <View class="flex-1 items-center justify-center p-4">
              <Text class="text-xs text-muted-foreground">{t("ui.loading")}</Text>
            </View>
          );
        }

        if (cfg.mode === "live" && cfg.hostId && cfg.agentId) {
          return (
            <View class="min-h-0 flex-1">
              <AgentSessionPane
                hostId={cfg.hostId}
                agentId={cfg.agentId}
                title={cfg.title ?? "Mock E2E Session"}
                readOnly={Boolean(cfg.readOnly)}
                reducedMotion={reducedMotion()}
                editorRef={(ref) => {
                  editorRef = ref;
                }}
                onForkAgent={(ev) => {
                  forkEvents.update((prev) => [
                    ...prev,
                    { target: ev.target, payloadSent: ev.payloadSent },
                  ]);
                }}
                onWorkspaceLinkJump={(link) => {
                  const target = link.line
                    ? `${link.path}:${link.line}${link.column ? `:${link.column}` : ""}`
                    : link.path;
                  jumpedLinks.update((prev) => [...prev, target]);
                }}
              />
              <View class="flex-row flex-wrap items-center gap-2 border-t border-border bg-muted px-3 py-1">
                <Button
                  testID="fixture-insert-hello"
                  variant="ghost"
                  size="sm"
                  onPress={() => {
                    editorRef?.focus();
                    editorRef?.insertText("Hello mock streaming turn");
                  }}
                >
                  Insert hello
                </Button>
                <Button
                  testID="fixture-insert-tasks"
                  variant="ghost"
                  size="sm"
                  onPress={() => {
                    editorRef?.focus();
                    editorRef?.insertText("After reconnect [tasks]");
                  }}
                >
                  Insert tasks
                </Button>
                <Button
                  testID="fixture-insert-permission"
                  variant="ghost"
                  size="sm"
                  onPress={() => {
                    editorRef?.focus();
                    editorRef?.insertText("Run check [permission]");
                  }}
                >
                  Insert permission
                </Button>
                <Button
                  testID="fixture-insert-question"
                  variant="ghost"
                  size="sm"
                  onPress={() => {
                    editorRef?.focus();
                    editorRef?.insertText("Clarify target [question]");
                  }}
                >
                  Insert question
                </Button>
                <Button
                  testID="fixture-insert-midrun"
                  variant="ghost"
                  size="sm"
                  onPress={() => {
                    editorRef?.focus();
                    editorRef?.insertText("Start long tool [mid-run-tool]");
                  }}
                >
                  Insert midrun
                </Button>
                {() =>
                  jumpedLinks().length > 0 ? (
                    <Text testID="fixture-jumped-links" class="text-xs text-primary">
                      {`Jumped: ${jumpedLinks().join(", ")}`}
                    </Text>
                  ) : null
                }
                {() =>
                  forkEvents().length > 0 ? (
                    <Text testID="fixture-fork-events" class="text-xs text-foreground">
                      {`Forks: ${JSON.stringify(forkEvents())}`}
                    </Text>
                  ) : null
                }
              </View>
            </View>
          );
        }

        if (cfg.mode === "pagination-and-safety") {
          return (
            <View class="min-h-0 flex-1">
              <AgentTimeline
                items={items()}
                isRunning={false}
                hasOlder={hasOlder()}
                reducedMotion={reducedMotion()}
                onLoadOlder={() => {
                  loadedOlderCount.update((c) => c + 1);
                  if (cfg.olderItems && cfg.olderItems.length > 0) {
                    items.update((prev) => [...(cfg.olderItems ?? []), ...prev]);
                  }
                  hasOlder.set(false);
                }}
                onWorkspaceLinkJump={(link) => {
                  const target = link.line
                    ? `${link.path}:${link.line}${link.column ? `:${link.column}` : ""}`
                    : link.path;
                  jumpedLinks.update((prev) => [...prev, target]);
                }}
                onLinkEvent={(link) => {
                  if (link.kind === "blocked") {
                    blockedLinks.update((prev) => [...prev, link.reason]);
                  }
                }}
              />
              <View class="flex-row items-center gap-3 border-t border-border bg-muted px-3 py-1">
                <Text testID="fixture-older-loads" class="text-xs text-muted-foreground">
                  {`OlderLoads: ${loadedOlderCount()}`}
                </Text>
                <Text testID="fixture-jumped-links" class="text-xs text-primary">
                  {`Jumped: ${jumpedLinks().join(", ")}`}
                </Text>
                <Text testID="fixture-blocked-links" class="text-xs text-destructive">
                  {`Blocked: ${blockedLinks().join(", ")}`}
                </Text>
              </View>
            </View>
          );
        }

        return (
          <View testID="fixture-indicators" class="flex-1 gap-4 p-6">
            <Text role="header" class="text-base font-semibold text-foreground">
              {reducedMotion() ? t("timeline.reducedMotionBadge") : t("timeline.running")}
            </Text>
            <View class="flex-row flex-wrap items-center gap-4">
              <RunningIndicator
                testID="fixture-running-indicator"
                reducedMotion={reducedMotion()}
              />
              <StatusRing
                testID="fixture-status-ring"
                active
                size="md"
                reducedMotion={reducedMotion()}
              />
              <ToolShimmer
                testID="fixture-tool-shimmer"
                reducedMotion={reducedMotion()}
                widthClass="w-24"
              />
              <Badge variant="info" size="sm">
                {reducedMotion() ? "static-fallback" : "native-animated"}
              </Badge>
            </View>
            <Button
              testID="fixture-toggle-motion"
              variant="outline"
              size="sm"
              onPress={() => reducedMotion.update((v) => !v)}
            >
              Toggle motion
            </Button>
          </View>
        );
      }}
    </View>
  );
}

mount(() => <AgentTimelineFixture />);
