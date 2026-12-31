import { cleanup, effect, reduceMotion, signal, Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import {
  HostRuntime,
  type HostApi,
  type HubConnectInputDto,
  type HubDisconnectResultDto,
  type HubPermissionsUpdateInputDto,
  type HubStatusDto,
  type ProjectTriggersValidationDto,
} from "lyrel-native";
import { hostsMirror } from "../components/directory_state";
import { parseClientError } from "../runtime/errors";
import {
  Alert,
  AlertDialog,
  Badge,
  Button,
  configureMotionLayout,
  Field,
  Input,
  SettingsCard,
  SettingsRow,
  SettingsSection,
  SettingsSwitch,
  Spinner,
  StatusPill,
} from "../ui";
import {
  classifyHubStatus,
  hasHubExecutePermission,
  hubStateTone,
  normalizeHubState,
  type CanonicalHubState,
} from "./helpers";

/** Narrow dependency interface defaulting to `HostRuntime.getApi(hostId)`. */
export interface HubAndTriggersClient {
  getStatus(): Promise<HubStatusDto>;
  connect(input: HubConnectInputDto): Promise<HubStatusDto>;
  disconnect(force?: boolean): Promise<HubDisconnectResultDto>;
  updatePermissions(input: HubPermissionsUpdateInputDto): Promise<HubStatusDto>;
  validateTriggers(projectRoot: string): Promise<ProjectTriggersValidationDto>;
}

export interface HubAndTriggersPanelProps {
  /** Optional explicit Host ID override (defaults to the first connected Host). */
  hostId?: string | null;
  /** Optional injected client adapter (defaults to `HostRuntime.getApi`). */
  client?: HubAndTriggersClient;
  /** Optional initial project root path pre-filled for trigger validation. */
  defaultProjectRoot?: string;
}

function createDefaultClient(hostId: string): {
  client: HubAndTriggersClient;
  dispose: () => void;
} {
  const api: HostApi = HostRuntime.getApi(hostId);
  return {
    client: {
      getStatus: () => api.hubGetStatus(),
      connect: (input) => api.hubConnect(input),
      disconnect: (force) => api.hubDisconnect(force),
      updatePermissions: (input) => api.hubUpdatePermissions(input),
      validateTriggers: (root) => api.validateProjectTriggers(root),
    },
    dispose: () => api.dispose(),
  };
}

function hubStateLabel(state: CanonicalHubState): string {
  switch (state) {
    case "connecting":
      return t("hub.state.connecting");
    case "connected":
      return t("hub.state.connected");
    case "reconnecting":
      return t("hub.state.reconnecting");
    case "disconnecting":
      return t("hub.state.disconnecting");
    case "revoked":
      return t("hub.state.revoked");
    case "not_connected":
    default:
      return t("hub.state.not_connected");
  }
}

/**
 * Settings panel managing:
 * - Pure-outbound **Hub** relationship status, Connect / Disconnect / Force disconnect (`AlertDialog`)
 * - Explicit `hub.execute` permission toggle (default zero execution permissions)
 * - Exact `4403` split banners (recoverable permission mismatch keeping credentials vs permanent revocation clearing credentials)
 * - Triggers-as-Code validation summary (`.lyrel/triggers/` vs `.paseo/triggers/` compat fallback) via `lyrel-workflows`
 */
export function HubAndTriggersPanel(props: HubAndTriggersPanelProps): JSX.Element {
  const status = signal<HubStatusDto | null>(null);
  const loading = signal(false);
  const actionBusy = signal(false);
  const errorMsg = signal<string | null>(null);
  const noticeMsg = signal<string | null>(null);

  // Connect form
  const hubUrlDraft = signal("");
  const tokenDraft = signal("");
  const urlError = signal<string | null>(null);
  const tokenError = signal<string | null>(null);

  // Triggers-as-Code form & summary
  const projectRootDraft = signal(props.defaultProjectRoot ?? "");
  const projectRootError = signal<string | null>(null);
  const validatingTriggers = signal(false);
  const triggersResult = signal<ProjectTriggersValidationDto | null>(null);

  let disposed = false;
  let loadSeq = 0;
  cleanup(() => {
    disposed = true;
    loadSeq += 1;
  });

  const resolvedHostId = () => {
    if (props.hostId !== undefined) return props.hostId;
    return hostsMirror().find((h) => h.state === "connected")?.hostId ?? null;
  };

  const hasClientSource = () => Boolean(props.client || resolvedHostId());

  const withClientForHost = async <T,>(
    targetHostId: string | null,
    fn: (client: HubAndTriggersClient) => Promise<T>,
  ): Promise<T> => {
    if (props.client) {
      return fn(props.client);
    }
    if (!targetHostId) {
      throw new Error(t("hub.noActiveHost"));
    }
    const handle = createDefaultClient(targetHostId);
    try {
      return await fn(handle.client);
    } finally {
      handle.dispose();
    }
  };

  const withClient = async <T,>(
    fn: (client: HubAndTriggersClient) => Promise<T>,
  ): Promise<T> => withClientForHost(resolvedHostId(), fn);

  const loadStatus = async (explicitHostId?: string | null) => {
    const hid = explicitHostId !== undefined ? explicitHostId : resolvedHostId();
    if (!props.client && !hid) {
      status.set(null);
      loading.set(false);
      return;
    }
    const seq = ++loadSeq;
    loading.set(true);
    errorMsg.set(null);
    try {
      const next = await withClientForHost(hid, (c) => c.getStatus());
      if (disposed || seq !== loadSeq) return;
      configureMotionLayout("normal", reduceMotion());
      status.set(next);
    } catch (err) {
      if (!disposed && seq === loadSeq) errorMsg.set(parseClientError(err).userDetail);
    } finally {
      if (!disposed && seq === loadSeq) loading.set(false);
    }
  };

  effect(() => {
    const hid = resolvedHostId();
    const hasInjected = Boolean(props.client);
    queueMicrotask(() => {
      if (disposed) return;
      errorMsg.set(null);
      noticeMsg.set(null);
      status.set(null);
      triggersResult.set(null);
      if (hasInjected || hid) {
        void loadStatus(hid);
      } else {
        loadSeq += 1;
        loading.set(false);
      }
    });
  });

  const handleConnect = async () => {
    if (actionBusy()) return;
    const url = hubUrlDraft().trim();
    const token = tokenDraft().trim();
    let invalid = false;
    if (!url || (!url.toLowerCase().startsWith("wss://") && !url.toLowerCase().startsWith("ws://"))) {
      urlError.set(t("hub.form.urlRequired"));
      invalid = true;
    } else {
      urlError.set(null);
    }
    if (!token) {
      tokenError.set(t("hub.form.tokenRequired"));
      invalid = true;
    } else {
      tokenError.set(null);
    }
    if (invalid) return;

    actionBusy.set(true);
    errorMsg.set(null);
    noticeMsg.set(null);
    try {
      // Never auto-grant execution permissions on enrollment.
      const next = await withClient((c) =>
        c.connect({
          hubUrl: url,
          token,
          permissions: [],
        }),
      );
      if (disposed) return;
      tokenDraft.set("");
      configureMotionLayout("normal", reduceMotion());
      status.set(next);
      noticeMsg.set(t("hub.actions.connectedNotice"));
    } catch (err) {
      if (!disposed) errorMsg.set(parseClientError(err).userDetail);
    } finally {
      if (!disposed) actionBusy.set(false);
    }
  };

  const handleDisconnect = async (force: boolean) => {
    if (actionBusy()) return;
    if (force) {
      const confirm = await AlertDialog.show({
        title: t("hub.actions.forceConfirmTitle"),
        description: t("hub.actions.forceConfirmBody"),
        actions: [
          { id: "cancel", label: t("hub.actions.cancel"), role: "cancel" },
          {
            id: "force",
            label: t("hub.actions.forceConfirmAction"),
            role: "destructive",
          },
        ],
      });
      if (confirm.action !== "force" || disposed) return;
    }

    actionBusy.set(true);
    errorMsg.set(null);
    noticeMsg.set(null);
    try {
      const res = await withClient((c) => c.disconnect(force));
      if (disposed) return;
      configureMotionLayout("normal", reduceMotion());
      status.set(res.status);
      noticeMsg.set(res.warning ?? t("hub.actions.disconnectedNotice"));
    } catch (err) {
      if (!disposed) errorMsg.set(parseClientError(err).userDetail);
    } finally {
      if (!disposed) actionBusy.set(false);
    }
  };

  const handleToggleHubExecute = async (nextChecked: boolean) => {
    if (actionBusy()) return;
    actionBusy.set(true);
    errorMsg.set(null);
    noticeMsg.set(null);
    try {
      const next = await withClient((c) =>
        c.updatePermissions({
          grant: nextChecked ? ["hub.execute"] : [],
          revoke: nextChecked ? [] : ["hub.execute"],
        }),
      );
      if (disposed) return;
      configureMotionLayout("normal", reduceMotion());
      status.set(next);
      noticeMsg.set(t("hub.actions.permissionsUpdatedNotice"));
    } catch (err) {
      if (!disposed) errorMsg.set(parseClientError(err).userDetail);
    } finally {
      if (!disposed) actionBusy.set(false);
    }
  };

  const handleValidateTriggers = async () => {
    if (validatingTriggers()) return;
    const root = projectRootDraft().trim();
    if (!root) {
      projectRootError.set(t("hub.triggers.projectRootRequired"));
      return;
    }
    projectRootError.set(null);
    validatingTriggers.set(true);
    errorMsg.set(null);
    try {
      const res = await withClient((c) => c.validateTriggers(root));
      if (disposed) return;
      configureMotionLayout("normal", reduceMotion());
      triggersResult.set(res);
    } catch (err) {
      if (!disposed) errorMsg.set(parseClientError(err).userDetail);
    } finally {
      if (!disposed) validatingTriggers.set(false);
    }
  };

  const canonicalState = (): CanonicalHubState =>
    normalizeHubState(status()?.state ?? "not_connected");

  const bannerInfo = () => {
    const s = status();
    if (!s) return { kind: "none" as const, reason: null };
    return classifyHubStatus(s);
  };

  const executeGranted = () => hasHubExecutePermission(status()?.permissions ?? []);
  const isEnrolled = () => {
    const st = canonicalState();
    return st === "connecting" || st === "connected" || st === "reconnecting" || st === "disconnecting";
  };

  return (
    <View testID="hub-and-triggers-panel" class="gap-6">
      <SettingsSection
        title={t("hub.heading")}
        info={t("hub.desc")}
        trailing={
          <Button
            testID="hub-refresh-btn"
            variant="outline"
            size="sm"
            disabled={!hasClientSource() || loading()}
            loading={loading()}
            onPress={() => void loadStatus()}
          >
            {t("hub.refresh")}
          </Button>
        }
      >
        {() =>
          errorMsg() ? (
            <Alert
              testID="hub-error-notice"
              variant="error"
              density="xs"
              description={errorMsg()!}
            />
          ) : null
        }

        {() =>
          noticeMsg() ? (
            <Alert
              testID="hub-status-notice"
              variant="success"
              density="xs"
              description={noticeMsg()!}
            />
          ) : null
        }

        {() => {
          if (!hasClientSource()) {
            return (
              <SettingsCard>
                <SettingsRow label={t("hub.noActiveHost")} />
              </SettingsCard>
            );
          }
          if (loading() && !status()) {
            return (
              <SettingsCard>
                <View class="items-center py-6">
                  <Spinner accessibilityLabel={t("ui.loading")} />
                </View>
              </SettingsCard>
            );
          }

          const current = status();
          const st = canonicalState();
          const banner = bannerInfo();

          return (
            <View class="gap-4">
              {/* Exact 4403 split banners */}
              {banner.kind === "permission_mismatch" ? (
                <Alert
                  testID="hub-banner-permission-mismatch"
                  variant="warning"
                  density="sm"
                  title={t("hub.banners.permissionMismatchTitle")}
                  description={
                    <View class="gap-1">
                      <Text class="text-xs text-foreground">
                        {t("hub.banners.permissionMismatchBody")}
                      </Text>
                      {banner.reason ? (
                        <Text class="font-mono text-xs text-muted-foreground">
                          {t("hub.banners.reasonLabel", { reason: banner.reason })}
                        </Text>
                      ) : null}
                    </View>
                  }
                />
              ) : banner.kind === "revoked" ? (
                <Alert
                  testID="hub-banner-revoked"
                  variant="danger"
                  density="sm"
                  title={t("hub.banners.revokedTitle")}
                  description={
                    <View class="gap-1">
                      <Text class="text-xs text-foreground">
                        {t("hub.banners.revokedBody")}
                      </Text>
                      {banner.reason ? (
                        <Text class="font-mono text-xs text-muted-foreground">
                          {t("hub.banners.reasonLabel", { reason: banner.reason })}
                        </Text>
                      ) : null}
                    </View>
                  }
                />
              ) : banner.kind === "transient_error" && banner.reason ? (
                <Alert
                  testID="hub-banner-transient"
                  variant="info"
                  density="sm"
                  title={t("hub.banners.transientTitle")}
                  description={banner.reason}
                />
              ) : null}

              {/* Hub relationship status & connect/execute card */}
              <SettingsCard>
                <View class="gap-2 border-b border-border px-4 py-3.5">
                  <View class="flex-row flex-wrap items-center justify-between gap-2">
                    <View class="flex-row flex-wrap items-center gap-2">
                      <StatusPill
                        testID="hub-state-pill"
                        size="sm"
                        dot
                        tone={hubStateTone(st)}
                      >
                        {hubStateLabel(st)}
                      </StatusPill>
                      <Badge
                        testID="hub-permissions-badge"
                        variant={executeGranted() ? "success" : "secondary"}
                        size="sm"
                      >
                        {executeGranted()
                          ? t("hub.permissions.grantedBadge")
                          : t("hub.permissions.zeroBadge")}
                      </Badge>
                    </View>
                    {isEnrolled() ? (
                      <View class="flex-row items-center gap-1.5">
                        <Button
                          testID="hub-disconnect-btn"
                          variant="outline"
                          size="sm"
                          disabled={actionBusy()}
                          onPress={() => void handleDisconnect(false)}
                        >
                          {t("hub.actions.disconnect")}
                        </Button>
                        <Button
                          testID="hub-force-disconnect-btn"
                          variant="destructive"
                          size="sm"
                          disabled={actionBusy()}
                          onPress={() => void handleDisconnect(true)}
                        >
                          {t("hub.actions.forceDisconnect")}
                        </Button>
                      </View>
                    ) : null}
                  </View>

                  <Text class="font-mono text-xs text-muted-foreground">
                    {t("hub.originLabel", {
                      origin: current?.hubOrigin ?? t("hub.notEnrolled"),
                    })}
                  </Text>
                  <Text class="font-mono text-xs text-muted-foreground">
                    {t("hub.daemonIdLabel", {
                      id: current?.daemonId ?? t("hub.notEnrolled"),
                    })}
                  </Text>
                  {current?.connectedAt ? (
                    <Text class="font-mono text-xs text-muted-foreground">
                      {t("hub.connectedAtLabel", { time: current.connectedAt })}
                    </Text>
                  ) : null}
                </View>

                {!isEnrolled() ? (
                  <View testID="hub-connect-form" class="gap-2.5 border-b border-border px-4 py-3.5">
                    <Text class="text-xs text-muted-foreground">
                      {t("hub.form.zeroPermissionsHint")}
                    </Text>
                    <View class="flex-row flex-wrap items-end gap-2">
                      <View class="min-w-52 flex-1">
                        <Field
                          label={t("hub.form.hubUrlLabel")}
                          required
                          error={urlError() ?? undefined}
                        >
                          <Input
                            testID="hub-url-input"
                            size="sm"
                            value={hubUrlDraft()}
                            placeholder={t("hub.form.hubUrlPlaceholder")}
                            accessibilityLabel={t("hub.form.hubUrlLabel")}
                            onChange={({ value }) => {
                              hubUrlDraft.set(value);
                              if (urlError()) urlError.set(null);
                            }}
                          />
                        </Field>
                      </View>
                      <View class="min-w-44 flex-1">
                        <Field
                          label={t("hub.form.tokenLabel")}
                          required
                          error={tokenError() ?? undefined}
                        >
                          <Input
                            testID="hub-token-input"
                            size="sm"
                            masked
                            value={tokenDraft()}
                            placeholder={t("hub.form.tokenPlaceholder")}
                            accessibilityLabel={t("hub.form.tokenLabel")}
                            onChange={({ value }) => {
                              tokenDraft.set(value);
                              if (tokenError()) tokenError.set(null);
                            }}
                          />
                        </Field>
                      </View>
                      <Button
                        testID="hub-connect-btn"
                        variant="primary"
                        size="sm"
                        disabled={actionBusy()}
                        loading={actionBusy()}
                        onPress={() => void handleConnect()}
                      >
                        {actionBusy()
                          ? t("hub.form.connectingAction")
                          : t("hub.form.connectAction")}
                      </Button>
                    </View>
                  </View>
                ) : null}

                <SettingsSwitch
                  testID="hub-execute-switch"
                  size="sm"
                  label={t("hub.permissions.hubExecuteLabel")}
                  description={t("hub.permissions.hubExecuteDesc")}
                  checked={executeGranted()}
                  disabled={actionBusy()}
                  accessibilityLabel={t("hub.permissions.hubExecuteLabel")}
                  onChange={({ checked }) => void handleToggleHubExecute(checked)}
                />
              </SettingsCard>
            </View>
          );
        }}
      </SettingsSection>

      {/* Triggers-as-Code validation summary */}
      <SettingsSection
        testID="hub-triggers-section"
        title={t("hub.triggers.heading")}
        info={t("hub.triggers.desc")}
      >
        <SettingsCard>
          <View class="gap-3 px-4 py-3.5">
            <View class="flex-row flex-wrap items-end gap-2">
              <View class="min-w-56 flex-1">
                <Field
                  label={t("hub.triggers.projectRootLabel")}
                  error={projectRootError() ?? undefined}
                >
                  <Input
                    testID="triggers-project-root-input"
                    size="sm"
                    value={projectRootDraft()}
                    placeholder={t("hub.triggers.projectRootPlaceholder")}
                    accessibilityLabel={t("hub.triggers.projectRootLabel")}
                    onChange={({ value }) => {
                      projectRootDraft.set(value);
                      if (projectRootError()) projectRootError.set(null);
                    }}
                  />
                </Field>
              </View>
              <Button
                testID="triggers-validate-btn"
                variant="outline"
                size="sm"
                disabled={!hasClientSource() || validatingTriggers()}
                loading={validatingTriggers()}
                onPress={() => void handleValidateTriggers()}
              >
                {validatingTriggers()
                  ? t("hub.triggers.validating")
                  : t("hub.triggers.validateAction")}
              </Button>
            </View>

            {() => {
              const res = triggersResult();
              if (!res) return null;
              const sourceText =
                res.sourceDir === "lyrel"
                  ? t("hub.triggers.sourceLyrel")
                  : res.sourceDir === "paseo_compat"
                    ? t("hub.triggers.sourcePaseoCompat")
                    : t("hub.triggers.sourceNone");

              return (
                <View testID="triggers-validation-summary" class="gap-2">
                  <View class="flex-row flex-wrap items-center gap-2">
                    <Badge
                      testID="triggers-source-badge"
                      variant={res.sourceDir === "paseo_compat" ? "warning" : "secondary"}
                      size="sm"
                    >
                      {sourceText}
                    </Badge>
                    <StatusPill
                      testID="triggers-overall-pill"
                      size="sm"
                      dot
                      tone={res.allValid ? "success" : "destructive"}
                    >
                      {res.allValid
                        ? t("hub.triggers.summaryValid")
                        : t("hub.triggers.summaryErrors")}
                    </StatusPill>
                  </View>

                  {res.triggers.length === 0 ? (
                    <Text class="text-xs text-muted-foreground">
                      {t("hub.triggers.empty")}
                    </Text>
                  ) : (
                    res.triggers.map((item) => (
                      <View
                        testID={`trigger-item-${item.fileName}`}
                        class="gap-1.5 rounded-lg border border-border bg-surface-0 p-3"
                      >
                        <View class="flex-row flex-wrap items-center justify-between gap-2">
                          <Text class="font-mono text-xs font-semibold text-foreground">
                            {item.fileName}
                          </Text>
                          <StatusPill
                            size="sm"
                            dot
                            tone={item.valid ? "success" : "destructive"}
                          >
                            {item.valid
                              ? t("hub.triggers.validBadge")
                              : t("hub.triggers.errorBadge")}
                          </StatusPill>
                        </View>

                        {item.workflowId ? (
                          <Text class="font-mono text-xs text-muted-foreground">
                            {t("hub.triggers.workflowIdLabel", {
                              id: item.workflowId,
                            })}
                          </Text>
                        ) : null}

                        {item.errors.map((diag) => (
                          <View class="flex-row items-start gap-1.5">
                            <Badge variant="destructive" size="sm">
                              {diag.code || t("hub.triggers.errorBadge")}
                            </Badge>
                            <Text class="min-w-0 flex-1 font-mono text-xs text-status-danger">
                              {diag.line !== null && diag.line !== undefined
                                ? `${diag.path} (${t("hub.triggers.diagnosticLocation", { line: diag.line, col: diag.column ?? 1 })}): ${diag.message}`
                                : `${diag.path}: ${diag.message}`}
                            </Text>
                          </View>
                        ))}

                        {item.warnings.map((diag) => (
                          <View class="flex-row items-start gap-1.5">
                            <Badge variant="warning" size="sm">
                              {diag.code || t("hub.triggers.warningBadge")}
                            </Badge>
                            <Text class="min-w-0 flex-1 font-mono text-xs text-warning">
                              {diag.message}
                            </Text>
                          </View>
                        ))}
                      </View>
                    ))
                  )}
                </View>
              );
            }}
          </View>
        </SettingsCard>
      </SettingsSection>
    </View>
  );
}
