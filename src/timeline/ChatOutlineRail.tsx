import { cleanup, computed, Scroll, signal, Text, View, type JSX } from "nsh";
import { Button } from "../ui";

export interface ChatOutlinePromptItem {
  readonly id: string;
  readonly text: string;
  readonly displayIndex: number;
}

export interface ChatOutlineRailProps {
  prompts: readonly ChatOutlinePromptItem[];
  activePromptId: string | null;
  reducedMotion?: boolean;
  onJumpToPrompt: (prompt: ChatOutlinePromptItem) => void;
}

/**
 * Left-gutter desktop prompt outline rail rendered alongside (outside) the virtualized `List`.
 */
export function ChatOutlineRail(props: ChatOutlineRailProps): JSX.Element {
  const hoveredOutlineIndex = signal<number | null>(null);
  const outlinePinned = signal(false);
  const outlineHovered = signal(false);
  const outlineOpen = computed(() => outlinePinned() || outlineHovered());
  let outlineHoverTimer: ReturnType<typeof setTimeout> | null = null;

  const clearOutlineHoverTimer = () => {
    if (outlineHoverTimer !== null) {
      clearTimeout(outlineHoverTimer);
      outlineHoverTimer = null;
    }
  };
  cleanup(() => clearOutlineHoverTimer());

  return (
    <View
      testID="chat-outline-rail-lane"
      class="pointer-events-none absolute bottom-20 left-2 top-14 z-10 justify-center"
    >
      <View
        testID="chat-outline-rail"
        class="pointer-events-auto flex-row items-center"
        onMouseEnter={() => {
          clearOutlineHoverTimer();
          outlineHovered.set(true);
        }}
        onMouseLeave={() => {
          clearOutlineHoverTimer();
          outlineHoverTimer = setTimeout(() => {
            outlineHoverTimer = null;
            outlineHovered.set(false);
          }, 140);
        }}
      >
        <Button
          testID="chat-outline-ticks"
          variant="ghost"
          size="sm"
          accessibilityLabel="Chat outline"
          onPress={() => outlinePinned.update((v) => !v)}
          class="gap-1.5 rounded-md bg-transparent px-1.5 py-2 hover:bg-surface-hover"
        >
          <View class="items-start gap-1.5">
            {(() => {
              const visiblePrompts = props.prompts.slice(-24);
              const trackedId = props.activePromptId;
              const fallbackActiveId = visiblePrompts[visiblePrompts.length - 1]?.id ?? null;
              const resolvedActiveId =
                trackedId && visiblePrompts.some((vp) => vp.id === trackedId)
                  ? trackedId
                  : fallbackActiveId;
              return visiblePrompts.map((p, idx) => {
                const isCurrent = p.id === resolvedActiveId;
                const isHov = hoveredOutlineIndex() === idx;
                return (
                  <View
                    onMouseEnter={() => hoveredOutlineIndex.set(idx)}
                    onMouseLeave={() => hoveredOutlineIndex.set(null)}
                    class={`h-[2px] rounded-full ${
                      isHov
                        ? "w-[26px] bg-foreground"
                        : isCurrent
                          ? "w-[18px] bg-foreground-extra-muted"
                          : "w-[10px] bg-tree-guide"
                    }`}
                  />
                );
              });
            })()}
          </View>
        </Button>
        {() =>
          outlineOpen() ? (
            <View
              testID="chat-outline-popover"
              class="ml-1.5 w-[280px] overflow-hidden rounded-lg border border-border-accent bg-surface-1 p-1.5 shadow-lg"
              style={{ maxHeight: 308 }}
            >
              <Scroll class="max-h-[296px]">
                <View class="gap-0.5">
                  {props.prompts.map((p) => (
                    <Button
                      testID={`chat-outline-item-${p.id}`}
                      variant="ghost"
                      size="sm"
                      onPress={() => {
                        props.onJumpToPrompt(p);
                        outlinePinned.set(false);
                        outlineHovered.set(false);
                      }}
                      class="h-7 w-full min-w-0 justify-start overflow-hidden rounded-md px-2 hover:bg-surface-2"
                    >
                      <View class="min-w-0 flex-1 overflow-hidden">
                        <Text
                          class="w-full truncate text-xs text-foreground"
                          style={{ numberOfLines: 1, textOverflow: "ellipsis" }}
                        >
                          {p.text}
                        </Text>
                      </View>
                    </Button>
                  ))}
                </View>
              </Scroll>
            </View>
          ) : null
        }
      </View>
    </View>
  );
}
