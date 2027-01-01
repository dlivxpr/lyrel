/**
 * Multi-**Forge** **Change request** (PR/MR) panel.
 *
 * Driven by the 3-place Forge registration architecture:
 * - Pure-logic registry (`src/forge/registry.ts`) for terminology (`PR #123` vs
 *   `MR !123`), `forgeWeb` fork references, CI check trait mapping, and CLI
 *   sign-in hints.
 * - View registry (`src/forge/view_registry.ts`) for semantic brand visuals.
 * - Directory-backed cache (`code_workflow_store`) keyed strictly by `(serverId, cwd)`.
 *
 * Composes strictly from `src/ui/` controls (zero direct `nsh/base` imports,
 * zero raw colors or palette classes). Component body runs once.
 */
import { cleanup, effect, linkedSignal, Scroll, signal, Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import { HostRuntime, type ForgeDefinitionDto, type HostApi } from "lyrel-native";
import {
  getChangeRequestState,
  setChangeRequestStatus,
  setChangeRequestTimeline,
} from "../store/code_workflow_store";
import {
  AlertDialog,
  Badge,
  Button,
  Checkbox,
  Collapsible,
  Empty,
  Field,
  Icon,
  Input,
  Select,
  Separator,
  Spinner,
  StatusPill,
  Surface,
  Switch,
  Textarea,
} from "../ui";
import {
  formatForgeWebRef,
  getCheckTraitMeta,
  getForgeLogic,
  getForgeSignInHint,
  hydrateForgeDefinitions,
  parseForgeCheckDetails,
  parseForgeRpcError,
  parseForgeStatus,
  parseForgeTimeline,
  type ForgeChangeRequestView,
  type ForgeCheckDetailsView,
  type ForgeCiCheckView,
  type ForgeStatusView,
  type ForgeTimelineItem,
} from "./registry";
import { ChecksRing, summarizeChecks } from "./ChecksRing";
import {
  getChangeRequestStateBadgeVariant,
  getCiCheckVisual,
  getForgeView,
} from "./view_registry";

/** Minimal Forge RPC surface satisfied by `HostApi`. */
export type ForgeHostApiLike = Pick<
  HostApi,
  | "checkoutPrStatus"
  | "pullRequestTimeline"
  | "checkoutPrCreate"
  | "checkoutPrMerge"
  | "forgeSetAutoMerge"
  | "forgeGetCheckDetails"
  | "dispose"
> & {
  forgeDefinitions?: () => ForgeDefinitionDto[];
};

export interface ForgeViewDiffTarget {
  readonly cwd: string;
  readonly number: number;
  readonly reference: string;
  readonly headRef: string | null;
  readonly baseRef: string | null;
  readonly headSha: string | null;
}

export interface ChangeRequestPanelProps {
  /** Owning server/host identity for `(serverId, cwd)` directory-backed caching. */
  serverId: string;
  /** Repository working directory for the active **Workspace**. */
  cwd: string;
  /** Provider returning a `HostApi` (or compatible test adapter). */
  getApi: () => ForgeHostApiLike | null;
  /** When true, disposes the handle returned by `getApi()` after each call. */
  disposeApi?: boolean;
  /** Optional brand hint used before the first status fetch completes. */
  initialBrandHint?: string | null;
  /** Optional reduced-motion override for previews and tests. */
  reducedMotion?: boolean;
  /** Optional jump-to-diff callback targeting `DiffReviewPanel`. */
  onViewDiff?: (target: ForgeViewDiffTarget) => void;
  /**
   * Optional approve handler invoked when the user presses Approve.
   * Note: `lyrel-daemon` does not yet expose a native `checkout_pr_approve` RPC;
   * when omitted, the Approve button is honestly disabled with an explanation.
   */
  onApprove?: (cr: ForgeChangeRequestView, status: ForgeStatusView) => Promise<void> | void;
  /** Optional callback fired after creating or merging a **Change request**. */
  onMutated?: (action: "create" | "merge" | "auto_merge" | "approve", status: ForgeStatusView) => void;
  /** Optional stable test identifier. */
  testID?: string;
  /** Optional layout classes. */
  class?: string;
}

function safeKey(value: string): string {
  return value.replace(/[^a-zA-Z0-9_-]+/g, "_");
}

function checkKeyOf(check: ForgeCiCheckView, index: number): string {
  return check.checkId || `${check.name}_${index}`;
}

function formatStateLabel(state: string): string {
  const norm = state.toLowerCase();
  if (norm === "merged") return t("forgePanel.state.merged");
  if (norm === "closed") return t("forgePanel.state.closed");
  if (norm === "draft") return t("forgePanel.state.draft");
  return t("forgePanel.state.open");
}

function formatCheckStateLabel(state: string): string {
  const norm = state.toLowerCase();
  if (norm === "success") return t("forgePanel.checks.stateSuccess");
  if (norm === "failure" || norm === "error") return t("forgePanel.checks.stateFailure");
  if (norm === "cancelled" || norm === "canceled") return t("forgePanel.checks.stateCancelled");
  if (norm === "skipped") return t("forgePanel.checks.stateSkipped");
  if (norm === "neutral") return t("forgePanel.checks.stateNeutral");
  return t("forgePanel.checks.statePending");
}

function formatTimelineKindLabel(kind: ForgeTimelineItem["kind"]): string {
  if (kind === "review") return t("forgePanel.timeline.kindReview");
  if (kind === "commit") return t("forgePanel.timeline.kindCommit");
  if (kind === "comment") return t("forgePanel.timeline.kindComment");
  return t("forgePanel.timeline.kindEvent");
}

function resolveTraitLabel(rawTrait: string): string {
  const meta = getCheckTraitMeta(rawTrait);
  if (meta.labelKey === "forgePanel.traits.manual") return t("forgePanel.traits.manual");
  if (meta.labelKey === "forgePanel.traits.actionRequired") return t("forgePanel.traits.actionRequired");
  if (meta.labelKey === "forgePanel.traits.warning") return t("forgePanel.traits.warning");
  return meta.fallbackLabel;
}

/**
 * Displays and manages the directory-backed **Change request** (PR/MR) for `(serverId, cwd)`.
 */
export function ChangeRequestPanel(props: ChangeRequestPanelProps): JSX.Element {
  const dirScopeKey = () => `${props.serverId}::${props.cwd}`;

  const loadingStatus = signal(false);
  const statusError = linkedSignal<string | null>(() => {
    void dirScopeKey();
    return null;
  });
  const loadingTimeline = signal(false);
  const timelineError = linkedSignal<string | null>(() => {
    void dirScopeKey();
    return null;
  });
  const actionBusy = signal(false);
  const actionError = linkedSignal<string | null>(() => {
    void dirScopeKey();
    return null;
  });
  const noticeMsg = linkedSignal<string | null>(() => {
    void dirScopeKey();
    return null;
  });

  // Merge controls.
  const mergeMethod = signal<"merge" | "squash" | "rebase">("merge");
  const deleteBranch = signal(false);

  // CI check disclosures & lazy details (stale-response guarded per check key).
  const expandedChecks = linkedSignal<Record<string, boolean>>(() => {
    void dirScopeKey();
    return {};
  });
  const checkDetailsByKey = linkedSignal<Record<string, ForgeCheckDetailsView>>(() => {
    void dirScopeKey();
    return {};
  });
  const checkLoadingByKey = linkedSignal<Record<string, boolean>>(() => {
    void dirScopeKey();
    return {};
  });
  const checkErrorByKey = linkedSignal<Record<string, string>>(() => {
    void dirScopeKey();
    return {};
  });

  // Create form draft when no CR exists.
  const createTitle = linkedSignal(() => {
    void dirScopeKey();
    return "";
  });
  const createBody = linkedSignal(() => {
    void dirScopeKey();
    return "";
  });
  const createBase = linkedSignal(() => {
    void dirScopeKey();
    return "main";
  });
  const createDraft = linkedSignal(() => {
    void dirScopeKey();
    return false;
  });
  const createError = linkedSignal<string | null>(() => {
    void dirScopeKey();
    return null;
  });
  const createBusy = signal(false);

  let statusSeq = 0;
  let timelineSeq = 0;
  const checkSeqMap = new Map<string, number>();
  let disposed = false;

  cleanup(() => {
    disposed = true;
    statusSeq += 1;
    timelineSeq += 1;
    checkSeqMap.clear();
  });

  const cachedState = () => getChangeRequestState(props.serverId, props.cwd);

  const parsedStatus = (): ForgeStatusView | null => {
    const raw = cachedState().status;
    return raw ? parseForgeStatus(raw) : null;
  };

  const activeBrand = (): string => {
    return parsedStatus()?.forge ?? props.initialBrandHint ?? "github";
  };

  const activeLogic = () => getForgeLogic(activeBrand());
  const activeView = () => getForgeView(activeBrand());

  const activeAbbrev = () =>
    parsedStatus()?.changeRequestAbbrev ?? activeLogic().changeRequestAbbrev;

  const activeNoun = () => activeLogic().changeRequestNoun;

  const parsedTimeline = (): ForgeTimelineItem[] => {
    const st = parsedStatus();
    const pr = st?.pullRequest;
    if (!pr) return [];
    const raw = cachedState().timelines[String(pr.number)];
    return raw ? parseForgeTimeline(raw) : [];
  };

  const withApi = async <T,>(fn: (api: ForgeHostApiLike) => Promise<T>): Promise<T | null> => {
    const api = props.getApi();
    if (!api) return null;
    try {
      if (api.forgeDefinitions) {
        try {
          hydrateForgeDefinitions(api.forgeDefinitions());
        } catch {
          // Keep static fallback definitions if host bridge unavailable.
        }
      }
      return await fn(api);
    } finally {
      if (props.disposeApi) api.dispose();
    }
  };

  const loadTimeline = async (crNumber: number) => {
    const reqCwd = props.cwd;
    const reqServer = props.serverId;
    const seq = ++timelineSeq;
    loadingTimeline.set(true);
    timelineError.set(null);
    try {
      const raw = await withApi((api) => api.pullRequestTimeline(reqCwd, crNumber, null));
      if (disposed || seq !== timelineSeq) return;
      if (raw && typeof raw === "object") {
        setChangeRequestTimeline(reqServer, reqCwd, crNumber, raw as Record<string, unknown>);
      }
    } catch (err) {
      if (!disposed && seq === timelineSeq) {
        timelineError.set(parseForgeRpcError(err).message);
      }
    } finally {
      if (!disposed && seq === timelineSeq) {
        loadingTimeline.set(false);
      }
    }
  };

  const refreshStatus = async () => {
    const reqCwd = props.cwd;
    const reqServer = props.serverId;
    const seq = ++statusSeq;
    loadingStatus.set(true);
    statusError.set(null);
    try {
      const raw = await withApi((api) => api.checkoutPrStatus(reqCwd));
      if (disposed || seq !== statusSeq) return;
      if (raw && typeof raw === "object") {
        const rec = raw as Record<string, unknown>;
        setChangeRequestStatus(reqServer, reqCwd, rec);
        const parsed = parseForgeStatus(rec);
        if (parsed.pullRequest) {
          const m = parsed.pullRequest.autoMergeMethod;
          if (m === "merge" || m === "squash" || m === "rebase") {
            mergeMethod.set(m);
          }
          void loadTimeline(parsed.pullRequest.number);
        }
      }
    } catch (err) {
      if (!disposed && seq === statusSeq) {
        const parsedErr = parseForgeRpcError(err);
        statusError.set(
          parsedErr.isNoRemote ? "__forge_no_remote__" : parsedErr.message,
        );
      }
    } finally {
      if (!disposed && seq === statusSeq) {
        loadingStatus.set(false);
      }
    }
  };

  const toggleCheckDisclosure = async (check: ForgeCiCheckView, index: number, nextOpen: boolean) => {
    const key = checkKeyOf(check, index);
    expandedChecks.update((prev) => ({ ...prev, [key]: nextOpen }));
    if (!nextOpen) return;
    if (checkDetailsByKey()[key] || checkLoadingByKey()[key]) return;

    const st = parsedStatus();
    const pr = st?.pullRequest;
    const seq = (checkSeqMap.get(key) ?? 0) + 1;
    checkSeqMap.set(key, seq);
    checkLoadingByKey.update((prev) => ({ ...prev, [key]: true }));
    checkErrorByKey.update((prev) => {
      const copy = { ...prev };
      delete copy[key];
      return copy;
    });

    try {
      const raw = await withApi((api) =>
        api.forgeGetCheckDetails(
          props.cwd,
          pr?.number ?? null,
          pr?.headSha ?? null,
          check.checkId,
          check.name,
          null,
        ),
      );
      if (disposed || checkSeqMap.get(key) !== seq) return;
      if (raw !== null) {
        const parsed = parseForgeCheckDetails(raw);
        checkDetailsByKey.update((prev) => ({ ...prev, [key]: parsed }));
      }
    } catch (err) {
      if (!disposed && checkSeqMap.get(key) === seq) {
        checkErrorByKey.update((prev) => ({
          ...prev,
          [key]: parseForgeRpcError(err).message,
        }));
      }
    } finally {
      if (!disposed && checkSeqMap.get(key) === seq) {
        checkLoadingByKey.update((prev) => ({ ...prev, [key]: false }));
      }
    }
  };

  const handleApprove = async (cr: ForgeChangeRequestView, st: ForgeStatusView) => {
    if (!props.onApprove || actionBusy()) return;
    actionBusy.set(true);
    actionError.set(null);
    noticeMsg.set(null);
    try {
      await props.onApprove(cr, st);
      if (disposed) return;
      noticeMsg.set(t("forgePanel.actions.approveSuccess", { reference: cr.reference }));
      props.onMutated?.("approve", st);
      void loadTimeline(cr.number);
    } catch (err) {
      if (!disposed) {
        actionError.set(
          t("forgePanel.actions.actionError", { error: parseForgeRpcError(err).message }),
        );
      }
    } finally {
      if (!disposed) actionBusy.set(false);
    }
  };

  const handleMerge = async (cr: ForgeChangeRequestView, st: ForgeStatusView) => {
    if (actionBusy()) return;
    const method = mergeMethod();
    const abbrev = st.changeRequestAbbrev;
    const confirmed = await AlertDialog.show({
      title: t("forgePanel.actions.mergeConfirmTitle", {
        abbrev,
        reference: cr.reference,
      }),
      description: t("forgePanel.actions.mergeConfirmBody", {
        reference: cr.reference,
        method,
      }),
      actions: [
        { id: "cancel", label: t("forgePanel.actions.mergeCancel"), role: "cancel" },
        { id: "merge", label: t("forgePanel.actions.mergeConfirmAction"), role: "destructive" },
      ],
    });
    if (confirmed.action !== "merge" || disposed) return;

    actionBusy.set(true);
    actionError.set(null);
    noticeMsg.set(null);
    try {
      await withApi((api) =>
        api.checkoutPrMerge(props.cwd, cr.number, method, deleteBranch(), null),
      );
      if (disposed) return;
      noticeMsg.set(t("forgePanel.actions.mergeSuccess", { reference: cr.reference }));
      props.onMutated?.("merge", st);
      await refreshStatus();
    } catch (err) {
      if (!disposed) {
        actionError.set(
          t("forgePanel.actions.actionError", { error: parseForgeRpcError(err).message }),
        );
      }
    } finally {
      if (!disposed) actionBusy.set(false);
    }
  };

  const handleToggleAutoMerge = async (
    cr: ForgeChangeRequestView,
    st: ForgeStatusView,
    nextEnabled: boolean,
  ) => {
    if (actionBusy()) return;
    actionBusy.set(true);
    actionError.set(null);
    noticeMsg.set(null);
    try {
      await withApi((api) =>
        api.forgeSetAutoMerge(props.cwd, cr.number, nextEnabled, mergeMethod(), null),
      );
      if (disposed) return;
      noticeMsg.set(
        nextEnabled
          ? t("forgePanel.actions.autoMergeEnabledNotice", { reference: cr.reference })
          : t("forgePanel.actions.autoMergeDisabledNotice", { reference: cr.reference }),
      );
      props.onMutated?.("auto_merge", st);
      await refreshStatus();
    } catch (err) {
      if (!disposed) {
        actionError.set(
          t("forgePanel.actions.actionError", { error: parseForgeRpcError(err).message }),
        );
      }
    } finally {
      if (!disposed) actionBusy.set(false);
    }
  };

  const handleCreateCr = async () => {
    if (createBusy()) return;
    const title = createTitle().trim();
    if (!title) {
      createError.set(t("forgePanel.create.titleRequired"));
      return;
    }
    createBusy.set(true);
    createError.set(null);
    noticeMsg.set(null);
    try {
      const res = (await withApi((api) =>
        api.checkoutPrCreate(
          props.cwd,
          title,
          createBody().trim() || null,
          createBase().trim() || null,
          null,
          createDraft(),
          null,
        ),
      )) as { payload?: { url?: string }; url?: string } | null;
      if (disposed) return;
      const url = res?.payload?.url ?? res?.url ?? "";
      noticeMsg.set(t("forgePanel.create.success", { abbrev: activeAbbrev(), url }));
      createTitle.set("");
      createBody.set("");
      const st = parsedStatus();
      if (st) props.onMutated?.("create", st);
      await refreshStatus();
    } catch (err) {
      if (!disposed) {
        const parsedErr = parseForgeRpcError(err);
        createError.set(
          parsedErr.isNoRemote
            ? t("forgePanel.panel.noRemote")
            : t("forgePanel.create.error", {
                abbrev: activeAbbrev(),
                error: parsedErr.message,
              }),
        );
      }
    } finally {
      if (!disposed) createBusy.set(false);
    }
  };

  // Auto-load status whenever `(serverId, cwd)` changes, and subscribe to live checkout updates.
  effect(() => {
    void dirScopeKey();
    statusSeq += 1;
    timelineSeq += 1;
    checkSeqMap.clear();
    queueMicrotask(() => {
      if (!disposed) {
        void refreshStatus();
      }
    });
  });

  let stopCheckoutSub: (() => void) | null = null;
  void HostRuntime.onCheckoutStatusUpdate((evt) => {
    if (disposed || evt.cwd !== props.cwd) return;
    void refreshStatus();
  }).then((stop) => {
    if (disposed) {
      stop();
    } else {
      stopCheckoutSub = stop;
    }
  });
  cleanup(() => {
    stopCheckoutSub?.();
    stopCheckoutSub = null;
  });

  const renderCheckRow = (check: ForgeCiCheckView, index: number): JSX.Element => {
    const key = checkKeyOf(check, index);
    const idSlug = safeKey(key);
    const visual = getCiCheckVisual(check.state);
    const isExpanded = () => Boolean(expandedChecks()[key]);
    const isLoading = () => Boolean(checkLoadingByKey()[key]);
    const detail = () => checkDetailsByKey()[key] ?? null;
    const err = () => checkErrorByKey()[key] ?? null;

    return (
      <Collapsible
        testID={`forge-check-item-${idSlug}`}
        open={isExpanded()}
        reducedMotion={props.reducedMotion}
        onOpenChange={({ open }) => void toggleCheckDisclosure(check, index, open)}
        content={
          <View testID={`forge-check-details-${idSlug}`} class="gap-1.5">
            {() => {
              if (isLoading()) {
                return (
                  <View class="flex-row items-center gap-2 py-1">
                    <Spinner size="sm" />
                    <Text class="text-xs text-muted-foreground">
                      {t("forgePanel.checks.loading")}
                    </Text>
                  </View>
                );
              }
              const errText = err();
              if (errText) {
                return (
                  <View class="rounded-sm bg-destructive/10 px-2 py-1.5">
                    <Text class="text-xs text-destructive">
                      {t("forgePanel.checks.loadError", { error: errText })}
                    </Text>
                  </View>
                );
              }
              const d = detail();
              if (!d) {
                return (
                  <Text class="text-xs text-muted-foreground">
                    {t("forgePanel.checks.noDetails")}
                  </Text>
                );
              }
              return (
                <View class="gap-1">
                  {d.title ? (
                    <Text class="text-xs font-semibold text-foreground">{d.title}</Text>
                  ) : null}
                  {d.status ? (
                    <Text class="text-xs text-muted-foreground">
                      {t("forgePanel.checks.statusLabel", { value: d.status })}
                    </Text>
                  ) : null}
                  {d.conclusion ? (
                    <Text class="text-xs text-muted-foreground">
                      {t("forgePanel.checks.conclusionLabel", { value: d.conclusion })}
                    </Text>
                  ) : null}
                  {d.summary ? (
                    <Text class="text-xs text-foreground">{d.summary}</Text>
                  ) : null}
                  {d.rawText ? (
                    <View class="rounded-sm border border-border bg-muted p-2">
                      <Text class="font-mono text-xs text-foreground">{d.rawText}</Text>
                    </View>
                  ) : null}
                  {d.traits.length > 0 ? (
                    <View class="flex-row flex-wrap gap-1 pt-0.5">
                      {d.traits.map((tr) => {
                        const meta = getCheckTraitMeta(tr);
                        return (
                          <Badge variant={meta.badgeVariant} size="sm">
                            {resolveTraitLabel(tr)}
                          </Badge>
                        );
                      })}
                    </View>
                  ) : null}
                </View>
              );
            }}
          </View>
        }
      >
        <View class="flex-row flex-wrap items-center justify-between gap-2 px-3 py-2">
          <View class="min-w-0 flex-1 flex-row flex-wrap items-center gap-1.5">
            <Icon name={visual.iconName} size="sm" tone={visual.iconTone} />
            <Text class="text-xs font-medium text-foreground">{check.name}</Text>
            <Badge variant={visual.badgeVariant} size="sm">
              {formatCheckStateLabel(check.state)}
            </Badge>
            {check.traits.map((tr) => {
              const meta = getCheckTraitMeta(tr);
              return (
                <Badge
                  testID={`forge-check-trait-${idSlug}-${safeKey(tr)}`}
                  variant={meta.badgeVariant}
                  size="sm"
                >
                  {resolveTraitLabel(tr)}
                </Badge>
              );
            })}
          </View>
          <Button
            testID={`forge-check-toggle-${idSlug}`}
            variant="ghost"
            size="sm"
            accessibilityLabel={`${isExpanded() ? t("forgePanel.checks.collapse") : t("forgePanel.checks.expand")} ${check.name}`}
            onPress={() => void toggleCheckDisclosure(check, index, !isExpanded())}
          >
            {isExpanded() ? t("forgePanel.checks.collapse") : t("forgePanel.checks.expand")}
          </Button>
        </View>
      </Collapsible>
    );
  };

  return (
    <View
      testID={props.testID ?? "forge-change-request-panel"}
      class={`flex-1 gap-3 p-3 ${props.class ?? ""}`}
    >
      {/* Header bar */}
      <Surface variant="card" class="flex-row flex-wrap items-center justify-between gap-2 border border-border-accent bg-surface-1 px-3 py-2">
        <View class="min-w-0 flex-1 flex-row flex-wrap items-center gap-2">
          <Icon name={activeView().iconName} size="sm" tone={activeView().iconTone} />
          <Text role="header" class="text-sm font-semibold text-foreground">
            {() => `${activeLogic().displayName} ${activeAbbrev()}`}
          </Text>
          {() => (
            <Badge testID="forge-brand-badge" variant={activeView().brandBadgeVariant} size="sm">
              {activeAbbrev()}
            </Badge>
          )}
          {() => {
            const st = parsedStatus();
            const ref = st ? formatForgeWebRef(st) : null;
            if (!ref) return null;
            return (
              <Text testID="forge-web-ref" class="font-mono text-xs text-muted-foreground">
                {ref}
              </Text>
            );
          }}
        </View>

        <View class="flex-row items-center gap-1.5">
          {() => {
            const st = parsedStatus();
            const pr = st?.pullRequest;
            if (!pr || !props.onViewDiff) return null;
            return (
              <Button
                testID="forge-view-diff-btn"
                variant="secondary"
                size="sm"
                onPress={() =>
                  props.onViewDiff?.({
                    cwd: props.cwd,
                    number: pr.number,
                    reference: pr.reference,
                    headRef: pr.headRef,
                    baseRef: pr.baseRef,
                    headSha: pr.headSha,
                  })
                }
              >
                {t("forgePanel.panel.viewDiff")}
              </Button>
            );
          }}
          <Button
            testID="forge-refresh-btn"
            variant="outline"
            size="sm"
            disabled={loadingStatus()}
            loading={loadingStatus()}
            onPress={() => void refreshStatus()}
          >
            {t("forgePanel.panel.refresh")}
          </Button>
        </View>
      </Surface>

      {/* Banners */}
      {() => {
        const st = parsedStatus();
        const rawErr = statusError() ?? st?.error ?? null;
        if (rawErr) {
          const isNoRemote =
            rawErr === "__forge_no_remote__" || parseForgeRpcError(rawErr).isNoRemote;
          if (isNoRemote) {
            return (
              <View
                testID="forge-no-remote-banner"
                class="flex-row items-center gap-2 rounded-sm border border-border bg-surface-1 px-3 py-2"
              >
                <Icon name="git-branch" size="sm" tone="muted-foreground" />
                <Text class="min-w-0 flex-1 text-xs text-muted-foreground">
                  {t("forgePanel.panel.noRemote")}
                </Text>
              </View>
            );
          }
          const hint =
            st && (!st.authenticated || st.probeBlocked)
              ? getForgeSignInHint(st.forge ?? activeBrand(), st.host)
              : null;
          const readableErr = parseForgeRpcError(rawErr).message;
          return (
            <View testID="forge-error-banner" class="gap-1 rounded-sm border border-border bg-destructive/10 px-3 py-2">
              <Text class="text-xs text-destructive">
                {st?.probeBlocked
                  ? t("forgePanel.panel.probeBlocked", { host: st.host ?? "" })
                  : st && !st.authenticated
                    ? `${t("forgePanel.panel.unauthenticated", { host: st.host ?? "" })} (${readableErr})`
                    : t("forgePanel.panel.loadError", { error: readableErr })}
              </Text>
              {hint ? (
                <Text testID="forge-signin-hint" class="font-mono text-xs text-muted-foreground">
                  {t("forgePanel.panel.signInHint", { command: hint })}
                </Text>
              ) : null}
            </View>
          );
        }

        if (st && st.probeBlocked) {
          const hint = getForgeSignInHint(st.forge ?? activeBrand(), st.host);
          return (
            <View testID="forge-error-banner" class="gap-1 rounded-sm border border-border bg-destructive/10 px-3 py-2">
              <Text class="text-xs text-destructive">
                {t("forgePanel.panel.probeBlocked", { host: st.host ?? "" })}
              </Text>
              {hint ? (
                <Text testID="forge-signin-hint" class="font-mono text-xs text-muted-foreground">
                  {t("forgePanel.panel.signInHint", { command: hint })}
                </Text>
              ) : null}
            </View>
          );
        }

        if (st && !st.authenticated) {
          const hint = getForgeSignInHint(st.forge ?? activeBrand(), st.host);
          return (
            <View
              testID="forge-unauthenticated-banner"
              class="gap-1 rounded-sm border border-border bg-warning/10 px-3 py-2"
            >
              <Text class="text-xs text-foreground">
                {t("forgePanel.panel.unauthenticated", { host: st.host ?? "" })}
              </Text>
              {hint ? (
                <Text testID="forge-signin-hint" class="font-mono text-xs text-muted-foreground">
                  {t("forgePanel.panel.signInHint", { command: hint })}
                </Text>
              ) : null}
            </View>
          );
        }

        return null;
      }}

      {() => {
        const err = actionError();
        if (!err) return null;
        return (
          <View testID="forge-action-error-banner" class="rounded-sm bg-destructive/10 px-3 py-2">
            <Text class="text-xs text-destructive">{err}</Text>
          </View>
        );
      }}

      {() => {
        const msg = noticeMsg();
        if (!msg) return null;
        return (
          <View testID="forge-notice-banner" class="rounded-sm bg-success/10 px-3 py-2">
            <Text class="text-xs text-foreground">{msg}</Text>
          </View>
        );
      }}

      {() => {
        const count = parsedStatus()?.autoArchivedWorkspaces.length ?? 0;
        if (count === 0) return null;
        return (
          <View testID="forge-auto-archived-banner" class="rounded-sm bg-info/10 px-3 py-2">
            <Text class="text-xs text-foreground">
              {t("forgePanel.panel.autoArchivedNotice", { count })}
            </Text>
          </View>
        );
      }}

      {/* Main scroll body */}
      <Scroll class="flex-1">
        <View class="gap-3 pb-4">
          {() => {
            const st = parsedStatus();
            if (!st && loadingStatus()) {
              return (
                <View class="items-center justify-center gap-2 py-8">
                  <Spinner accessibilityLabel={t("forgePanel.panel.loading", { abbrev: activeAbbrev() })} />
                  <Text class="text-xs text-muted-foreground">
                    {t("forgePanel.panel.loading", { abbrev: activeAbbrev() })}
                  </Text>
                </View>
              );
            }

            if (!st || !st.pullRequest) {
              return (
                <Surface testID="forge-create-panel" variant="card" class="gap-3 border border-border-accent bg-surface-1 p-4">
                  <Empty
                    icon="git-branch"
                    title={t("forgePanel.panel.emptyTitle")}
                    description={t("forgePanel.panel.emptyDesc", { abbrev: activeAbbrev() })}
                  />
                  <Separator />
                  <Text role="header" class="text-xs font-semibold text-foreground">
                    {t("forgePanel.create.heading", { abbrev: activeAbbrev() })}
                  </Text>
                  <Field
                    label={t("forgePanel.create.titleLabel")}
                    error={createError() ?? undefined}
                    required
                  >
                    <Input
                      testID="forge-create-title-input"
                      size="sm"
                      value={createTitle()}
                      placeholder={t("forgePanel.create.titlePlaceholder", { noun: activeNoun() })}
                      accessibilityLabel={t("forgePanel.create.titleLabel")}
                      onChange={({ value }) => {
                        createTitle.set(value);
                        if (createError()) createError.set(null);
                      }}
                    />
                  </Field>
                  <Field label={t("forgePanel.create.bodyLabel")}>
                    <Textarea
                      testID="forge-create-body-input"
                      value={createBody()}
                      placeholder={t("forgePanel.create.bodyPlaceholder")}
                      accessibilityLabel={t("forgePanel.create.bodyLabel")}
                      onChange={({ value }) => createBody.set(value)}
                    />
                  </Field>
                  <Field label={t("forgePanel.create.baseLabel")}>
                    <Input
                      testID="forge-create-base-input"
                      size="sm"
                      value={createBase()}
                      placeholder={t("forgePanel.create.basePlaceholder")}
                      accessibilityLabel={t("forgePanel.create.baseLabel")}
                      onChange={({ value }) => createBase.set(value)}
                    />
                  </Field>
                  <Checkbox
                    testID="forge-create-draft-checkbox"
                    checked={createDraft()}
                    size="sm"
                    onChange={({ checked }) => createDraft.set(checked)}
                  >
                    {t("forgePanel.create.draftLabel")}
                  </Checkbox>
                  <View class="flex-row justify-end">
                    <Button
                      testID="forge-create-submit-btn"
                      variant="primary"
                      size="sm"
                      disabled={createBusy()}
                      loading={createBusy()}
                      onPress={() => void handleCreateCr()}
                    >
                      {createBusy()
                        ? t("forgePanel.create.submitting")
                        : t("forgePanel.create.submit", { abbrev: activeAbbrev() })}
                    </Button>
                  </View>
                </Surface>
              );
            }

            const cr = st.pullRequest;
            const shortSha = cr.headSha ? cr.headSha.slice(0, 7) : null;

            return (
              <View class="gap-3">
                {/* Summary Card */}
                <Surface testID="forge-summary-card" variant="card" class="gap-2 border border-border-accent bg-surface-1 p-3">
                  <View class="flex-row flex-wrap items-start justify-between gap-2">
                    <View class="min-w-0 flex-1 gap-1">
                      <View class="flex-row flex-wrap items-center gap-1.5">
                        <Badge testID="forge-cr-ref-badge" variant="outline" size="sm">
                          {`${st.changeRequestAbbrev} ${cr.reference}`}
                        </Badge>
                        <Badge testID="forge-cr-state-badge" variant={getChangeRequestStateBadgeVariant(cr.state)} size="sm">
                          {formatStateLabel(cr.state)}
                        </Badge>
                        {cr.autoMergeEnabled ? (
                          <StatusPill testID="forge-auto-merge-pill" size="sm" dot tone="info">
                            {cr.autoMergeMethod
                              ? t("forgePanel.panel.autoMergeOnMethod", { method: cr.autoMergeMethod })
                              : t("forgePanel.panel.autoMergeOn")}
                          </StatusPill>
                        ) : null}
                      </View>
                      <Text testID="forge-cr-title" class="text-sm font-semibold text-foreground">
                        {cr.title}
                      </Text>
                    </View>
                    {cr.mergeable !== null ? (
                      <StatusPill
                        size="sm"
                        dot
                        tone={cr.mergeable ? "success" : "destructive"}
                      >
                        {cr.mergeable
                          ? t("forgePanel.panel.mergeable")
                          : t("forgePanel.panel.conflicts")}
                      </StatusPill>
                    ) : null}
                  </View>

                  <View class="flex-row flex-wrap items-center gap-3">
                    {cr.author ? (
                      <Text class="text-xs text-muted-foreground">
                        {t("forgePanel.panel.author", { author: cr.author })}
                      </Text>
                    ) : null}
                    {cr.headRef && cr.baseRef ? (
                      <Text class="font-mono text-xs text-muted-foreground">
                        {t("forgePanel.panel.branches", { head: cr.headRef, base: cr.baseRef })}
                      </Text>
                    ) : null}
                    {shortSha ? (
                      <Text class="font-mono text-xs text-muted-foreground">
                        {t("forgePanel.panel.headSha", { sha: shortSha })}
                      </Text>
                    ) : null}
                  </View>
                </Surface>

                {/* Actions Bar */}
                <Surface testID="forge-actions-card" variant="card" class="gap-2.5 border border-border-accent bg-surface-1 p-3">
                  <View class="flex-row flex-wrap items-center justify-between gap-2">
                    <View class="flex-row flex-wrap items-center gap-2">
                      <Button
                        testID="forge-approve-btn"
                        variant="outline"
                        size="sm"
                        disabled={!props.onApprove || actionBusy() || cr.state === "merged"}
                        loading={actionBusy()}
                        onPress={() => void handleApprove(cr, st)}
                      >
                        {t("forgePanel.actions.approve")}
                      </Button>

                      <View class="min-w-36">
                        <Select
                          testID="forge-merge-method-select"
                          size="sm"
                          presentation="auto"
                          value={mergeMethod()}
                          accessibilityLabel={t("forgePanel.actions.mergeMethodLabel")}
                          items={[
                            { value: "merge", title: t("forgePanel.actions.methodMerge") },
                            { value: "squash", title: t("forgePanel.actions.methodSquash") },
                            { value: "rebase", title: t("forgePanel.actions.methodRebase") },
                          ]}
                          onChange={({ value }) => {
                            if (value === "merge" || value === "squash" || value === "rebase") {
                              mergeMethod.set(value);
                            }
                          }}
                        />
                      </View>

                      <Button
                        testID="forge-merge-btn"
                        variant="primary"
                        size="sm"
                        disabled={actionBusy() || cr.state === "merged" || cr.state === "closed"}
                        loading={actionBusy()}
                        onPress={() => void handleMerge(cr, st)}
                      >
                        {t("forgePanel.actions.merge", { abbrev: st.changeRequestAbbrev })}
                      </Button>
                    </View>

                    <View class="flex-row items-center gap-2">
                      <Text class="text-xs text-foreground">
                        {t("forgePanel.actions.autoMergeToggle")}
                      </Text>
                      <Switch
                        testID="forge-auto-merge-switch"
                        checked={cr.autoMergeEnabled}
                        disabled={actionBusy() || cr.state === "merged" || cr.state === "closed"}
                        accessibilityLabel={t("forgePanel.actions.autoMergeToggle")}
                        onChange={({ checked }) => void handleToggleAutoMerge(cr, st, checked)}
                      />
                    </View>
                  </View>

                  <View class="flex-row flex-wrap items-center justify-between gap-2">
                    <Checkbox
                      testID="forge-delete-branch-checkbox"
                      checked={deleteBranch()}
                      size="sm"
                      onChange={({ checked }) => deleteBranch.set(checked)}
                    >
                      {t("forgePanel.actions.deleteBranch")}
                    </Checkbox>
                    {!props.onApprove ? (
                      <Text class="text-xs text-muted-foreground">
                        {t("forgePanel.actions.approveUnavailable")}
                      </Text>
                    ) : null}
                  </View>
                </Surface>

                {/* CI Checks */}
                <Surface testID="forge-checks-section" variant="card" class="gap-2 border border-border-accent bg-surface-1 p-3">
                  <View class="flex-row items-center justify-between gap-2">
                    <View class="flex-row items-center gap-2">
                      <ChecksRing
                        testID="forge-checks-ring"
                        checks={cr.checks}
                        size={20}
                        reducedMotion={props.reducedMotion}
                      />
                      <View class="gap-0.5">
                        <Text role="header" class="text-xs font-semibold text-foreground">
                          {t("forgePanel.checks.heading")}
                        </Text>
                        <Text testID="forge-checks-headline" class="text-xs text-muted-foreground">
                          {(() => {
                            const summary = summarizeChecks(cr.checks);
                            return t(`workspace.git.pr.checksOverview.headline.${summary.headline}`);
                          })()}
                        </Text>
                      </View>
                    </View>
                    <Badge variant="outline" size="sm">
                      {t("forgePanel.checks.count", { count: cr.checks.length })}
                    </Badge>
                  </View>
                  {(() => {
                    const summary = summarizeChecks(cr.checks);
                    if (summary.parts.length === 0) return null;
                    return (
                      <View testID="forge-checks-breakdown" class="flex-row flex-wrap items-center gap-1.5">
                        {summary.parts.map((part) => (
                          <Badge
                            variant={
                              part.bucket === "failure"
                                ? "destructive"
                                : part.bucket === "success"
                                  ? "success"
                                  : part.bucket === "pending" ||
                                      part.bucket === "warning" ||
                                      part.bucket === "actionRequired"
                                    ? "warning"
                                    : "outline"
                            }
                            size="sm"
                          >
                            {t(`workspace.git.pr.checksOverview.count.${part.bucket}`, {
                              count: part.count,
                            })}
                          </Badge>
                        ))}
                      </View>
                    );
                  })()}
                  {cr.checks.length === 0 ? (
                    <Text class="text-xs text-muted-foreground">
                      {t("forgePanel.checks.empty")}
                    </Text>
                  ) : (
                    <View class="gap-1.5">
                      {cr.checks.map((c, idx) => renderCheckRow(c, idx))}
                    </View>
                  )}
                </Surface>

                {/* Review Conversation Timeline */}
                <Surface testID="forge-timeline-section" variant="card" class="gap-2 border border-border-accent bg-surface-1 p-3">
                  <View class="flex-row items-center justify-between">
                    <Text role="header" class="text-xs font-semibold text-foreground">
                      {t("forgePanel.timeline.heading")}
                    </Text>
                    {() => (loadingTimeline() ? <Spinner size="sm" /> : null)}
                  </View>
                  {() => {
                    const err = timelineError();
                    if (err) {
                      return (
                        <View testID="forge-timeline-error" class="flex-row items-center justify-between gap-2">
                          <Text class="min-w-0 flex-1 text-xs text-destructive">
                            {t("forgePanel.timeline.loadError", { error: err })}
                          </Text>
                          <Button
                            testID="forge-timeline-retry-btn"
                            variant="outline"
                            size="sm"
                            onPress={() => void loadTimeline(cr.number)}
                          >
                            {t("common.actions.retry")}
                          </Button>
                        </View>
                      );
                    }
                    const items = parsedTimeline();
                    if (items.length === 0) {
                      return (
                        <Text testID="forge-timeline-empty" class="text-xs text-muted-foreground">
                          {t("forgePanel.timeline.empty")}
                        </Text>
                      );
                    }
                    return (
                      <View class="gap-2">
                        {items.map((item) => (
                          <View
                            testID={`forge-timeline-item-${safeKey(item.id)}`}
                            class="gap-1 rounded-sm border border-border bg-muted p-2"
                          >
                            <View class="flex-row flex-wrap items-center gap-1.5">
                              <Badge variant="outline" size="sm">
                                {formatTimelineKindLabel(item.kind)}
                              </Badge>
                              {item.state ? (
                                <Badge variant="secondary" size="sm">
                                  {item.state}
                                </Badge>
                              ) : null}
                              {item.author ? (
                                <Text class="text-xs font-medium text-foreground">
                                  {item.author}
                                </Text>
                              ) : null}
                            </View>
                            {item.body ? (
                              <Text class="text-xs text-foreground">{item.body}</Text>
                            ) : null}
                          </View>
                        ))}
                      </View>
                    );
                  }}
                </Surface>
              </View>
            );
          }}
        </View>
      </Scroll>
    </View>
  );
}
