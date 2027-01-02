/**
 * Pure scroll anchor tracking and restoration helpers for `AgentTimeline`'s
 * virtualized `List` (backward `wholeTurns` prepending & expand/collapse).
 */

export type BottomAnchorState = "sticky-bottom" | "detached";

/**
 * Computes the adjusted target scroll index after prepending `prependedCount` older items
 * for `wholeTurns` backward pagination so the previously visible anchor item stays fixed.
 */
export function computeAnchorAfterPrepend(
  prevIndex: number,
  prevOffset: number,
  prependedCount: number,
): { index: number; viewOffset: number } {
  const safePrev = Math.max(0, prevIndex);
  const safePrepended = Math.max(0, prependedCount);
  return {
    index: safePrev + safePrepended,
    viewOffset: prevOffset,
  };
}

/**
 * Derives whether a chat list is still following its content end.
 * The calculation is intentionally independent from NSH so scroll state can be
 * tested deterministically and the UI can expose a return-to-bottom affordance.
 */
export function getBottomAnchorState(input: {
  offsetY: number;
  contentHeight: number;
  viewportHeight: number;
  threshold?: number;
}): BottomAnchorState {
  const maxOffset = Math.max(0, input.contentHeight - input.viewportHeight);
  const distanceFromBottom = Math.max(0, maxOffset - Math.max(0, input.offsetY));
  return distanceFromBottom <= Math.max(0, input.threshold ?? 64)
    ? "sticky-bottom"
    : "detached";
}

export interface ScrollAnchorHandle {
  measureScrollPosition(): Promise<{ index: number; offset: number } | null>;
  scrollToIndex(options: { index: number; viewOffset?: number; animated?: boolean }): void;
}

/**
 * Holds the user's reading anchor across an expand/collapse mutation by measuring
 * `measureScrollPosition()` beforehand and restoring via `scrollToIndex` immediately after.
 */
export async function preserveScrollAnchor(
  listRef: ScrollAnchorHandle | null | undefined,
  mutate: () => void,
  waitFrame: () => Promise<void> = () => new Promise((r) => setTimeout(r, 0)),
): Promise<void> {
  let anchor: { index: number; offset: number } | null = null;
  if (listRef) {
    try {
      anchor = await listRef.measureScrollPosition();
    } catch {
      anchor = null;
    }
  }
  mutate();
  await waitFrame();
  if (anchor && listRef) {
    listRef.scrollToIndex({
      index: anchor.index,
      viewOffset: anchor.offset,
      animated: false,
    });
  }
}
