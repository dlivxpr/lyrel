/**
 * On-demand manual loader controller for oversized, omitted, and binary diff
 * entries inside [`DiffReviewPanel`]. Deduplicates concurrent loads per
 * `(workspaceId, revisionKey, normalizedPath)` and discards stale results.
 */
import { cleanup, effect, linkedSignal } from "nsh";
import { t } from "nsh/i18n";
import type { DiffEntryDto, DiffFileBodyDto } from "lyrel-native";
import type { DiffFallbackReason } from "./DiffFallbackCard";
import { normalizeDiffPath } from "./diff_projection";

/** Result shape returned by an optional manual on-demand loader for fallback entries. */
export interface LoadedDiffEntryResult {
  readonly body?: DiffFileBodyDto;
  readonly patch?: string;
  readonly oldValue?: string;
  readonly newValue?: string;
  readonly message?: string;
}

export interface OnDemandDiffLoaderOptions {
  readonly getWorkspaceId: () => string;
  readonly getRevisionKey: () => string;
  readonly getLoader: () =>
    | ((
        entry: DiffEntryDto,
        reason: DiffFallbackReason,
      ) => Promise<LoadedDiffEntryResult | null>)
    | undefined;
  readonly onNotice: (message: string) => void;
}

export function createOnDemandDiffLoader(options: OnDemandDiffLoaderOptions) {
  const loadedBodies = linkedSignal<Record<string, DiffFileBodyDto>>(() => {
    void options.getRevisionKey();
    return {};
  });
  const loadedPatches = linkedSignal<Record<string, string>>(() => {
    void options.getRevisionKey();
    return {};
  });
  const loadingPaths = linkedSignal<Record<string, boolean>>(() => {
    void options.getRevisionKey();
    return {};
  });
  const loadErrors = linkedSignal<Record<string, string>>(() => {
    void options.getRevisionKey();
    return {};
  });
  const loadNotices = linkedSignal<Record<string, string>>(() => {
    void options.getRevisionKey();
    return {};
  });

  let loadSeq = 0;
  let disposed = false;
  const inFlightLoads = new Map<string, Promise<LoadedDiffEntryResult | null>>();

  // Invalidate any in-flight on-demand loader when snapshot revision changes.
  effect(() => {
    void options.getRevisionKey();
    loadSeq += 1;
    inFlightLoads.clear();
  });

  cleanup(() => {
    disposed = true;
    loadSeq += 1;
    inFlightLoads.clear();
  });

  const activeLoadedPathsSet = (): Set<string> => {
    const set = new Set<string>();
    for (const k of Object.keys(loadedBodies())) {
      set.add(normalizeDiffPath(k));
    }
    for (const k of Object.keys(loadedPatches())) {
      set.add(normalizeDiffPath(k));
    }
    return set;
  };

  const loadEntryOnDemandWithResult = (
    entry: DiffEntryDto,
    reason: DiffFallbackReason,
  ): Promise<LoadedDiffEntryResult | null> => {
    const norm = normalizeDiffPath(entry.path);
    const targetWorkspace = options.getWorkspaceId();
    const flightKey = `${targetWorkspace}:${options.getRevisionKey()}:${norm}`;
    const existing = inFlightLoads.get(flightKey);
    if (existing) {
      return existing;
    }
    const loader = options.getLoader();
    if (!loader) {
      loadNotices.update((prev) => ({
        ...prev,
        [norm]:
          reason === "binary"
            ? t("diffReview.fallbackBinaryUnavailable")
            : t("diffReview.fallbackNoLoader"),
      }));
      return Promise.resolve(null);
    }

    const seq = loadSeq;
    loadingPaths.update((prev) => ({ ...prev, [norm]: true }));
    loadErrors.update((prev) => {
      const next = { ...prev };
      delete next[norm];
      return next;
    });
    loadNotices.update((prev) => {
      const next = { ...prev };
      delete next[norm];
      return next;
    });

    const promise = (async (): Promise<LoadedDiffEntryResult | null> => {
      try {
        const result = await loader(entry, reason);
        if (disposed || seq !== loadSeq || options.getWorkspaceId() !== targetWorkspace) {
          return null;
        }
        if (!result) {
          loadNotices.update((prev) => ({
            ...prev,
            [norm]:
              reason === "binary"
                ? t("diffReview.fallbackBinaryUnavailable")
                : t("diffReview.fallbackNoLoader"),
          }));
          return null;
        }
        if (result.body) {
          loadedBodies.update((prev) => ({ ...prev, [norm]: result.body! }));
          options.onNotice(t("diffReview.fallbackLoadedNotice", { path: entry.path }));
        } else if (typeof result.patch === "string" && result.patch.length > 0) {
          loadedPatches.update((prev) => ({ ...prev, [norm]: result.patch! }));
          options.onNotice(t("diffReview.fallbackLoadedNotice", { path: entry.path }));
        } else if (result.message) {
          loadNotices.update((prev) => ({ ...prev, [norm]: result.message! }));
        } else {
          loadNotices.update((prev) => ({
            ...prev,
            [norm]:
              reason === "binary"
                ? t("diffReview.fallbackBinaryUnavailable")
                : t("diffReview.fallbackNoLoader"),
          }));
        }
        return result;
      } catch (err) {
        if (disposed || seq !== loadSeq || options.getWorkspaceId() !== targetWorkspace) {
          return null;
        }
        loadErrors.update((prev) => ({ ...prev, [norm]: String(err) }));
        return null;
      } finally {
        inFlightLoads.delete(flightKey);
        if (!disposed && seq === loadSeq) {
          loadingPaths.update((prev) => {
            const next = { ...prev };
            delete next[norm];
            return next;
          });
        }
      }
    })();

    inFlightLoads.set(flightKey, promise);
    return promise;
  };

  return {
    loadedBodies,
    loadedPatches,
    loadingPaths,
    loadErrors,
    loadNotices,
    activeLoadedPathsSet,
    loadEntryOnDemandWithResult,
  };
}
