import { cleanup, effect, reduceMotion, signal, Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import type {
  HubConnectInputDto,
  HubDisconnectResultDto,
  HubPermissionsUpdateInputDto,
  HubStatusDto,
} from "lyrel-native";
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

export interface HubEnrollmentClient {
  getStatus(): Promise<HubStatusDto>;
  connect(input: HubConnectInputDto): Promise<HubStatusDto>;
  disconnect(force?: boolean): Promise<HubDisconnectResultDto>;
  updatePermissions(input: HubPermissionsUpdateInputDto): Promise<HubStatusDto>;
}

export interface HubEnrollmentPanelProps {
  readonly hostId: () => string | null;
  readonly hasClientSource: () => boolean;
  readonly withClientForHost: <T>(
    targetHostId: string | null,
    fn: (client: HubEnrollmentClient) => Promise<T>,
  ) => Promise<T>;
  readonly onError?: (message: string | null) => void;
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

/** Outbound Hub enrollment status, connect/disconnect actions, `4403` split banners, and `hub.execute` permission toggle. */
export function HubEnrollmentPanel(props: HubEnrollmentPanelProps): JSX.Element {
  const status = signal<HubStatusDto | null>(null);
  const loading = signal(false);
  const actionBusy = signal(false);
  const errorMsg = signal<string | null>(null);
  const noticeMsg = signal<string | null>(null);

  const hubUrlDraft = signal("");
  const tokenDraft = signal("");
  const urlError = signal<string | null>(null);
  const tokenError = signal<string | null>(null);

  let disposed = false;
  let loadSeq = 0;
  cleanup(() => {
    disposed = true;
    loadSeq += 1;
  });

  const setError = (msg: string | null) => {
    errorMsg.set(msg);
    props.onError?.(msg);
  };

  const loadStatus = async (explicitHostId?: string | null) => {
    const hid = explicitHostId !== undefined ? explicitHostId : props.hostId();
    if (!props.hasClientSource() && !hid) {
      status.set(null);
      loading.set(false);
      return;
    }
    const seq = ++loadSeq;
    loading.set(true);
    setError(null);
    try {
      const next = await props.withClientForHost(hid, (c) => c.getStatus());
      if (disposed || seq !== loadSeq) return;
      configureMotionLayout("normal", reduceMotion());
      status.set(next);
    } catch (err) {
      if (!disposed && seq === loadSeq) setError(parseClientError(err).userDetail);
    } finally {
      if (!disposed && seq === loadSeq) loading.set(false);
    }
  };

  effect(() => {
    const hid = props.hostId();
    const hasSource = props.hasClientSource();
    queueMicrotask(() => {
      if (disposed) return;
      setError(null);
      noticeMsg.set(null);
      status.set(null);
      if (hasSource) {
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
    setError(null);
    noticeMsg.set(null);
    try {
      // Never auto-grant execution permissions on enrollment.
      const next = await props.withClientForHost(props.hostId(), (c) =>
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
      if (!disposed) setError(parseClientError(err).userDetail);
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
    setError(null);
    noticeMsg.set(null);
    try {
      const res = await props.withClientForHost(props.hostId(), (c) => c.disconnect(force));
      if (disposed) return;
      configureMotionLayout("normal", reduceMotion());
      status.set(res.status);
      noticeMsg.set(res.warning ?? t("hub.actions.disconnectedNotice"));
    } catch (err) {
      if (!disposed) setError(parseClientError(err).userDetail);
    } finally {
      if (!disposed) actionBusy.set(false);
    }
  };

  const handleToggleHubExecute = async (nextChecked: boolean) => {
    if (actionBusy()) return;
    actionBusy.set(true);
    setError(null);
    noticeMsg.set(null);
    try {
      const next = await props.withClientForHost(props.hostId(), (c) =>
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
      if (!disposed) setError(parseClientError(err).userDetail);
    } finally {
      if (!disposed) actionBusy.set(false);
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
    <SettingsSection
      title={t("hub.heading")}
      info={t("hub.desc")}
      trailing={
        <Button
          testID="hub-refresh-btn"
          variant="outline"
          size="sm"
          disabled={!props.hasClientSource() || loading()}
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
        if (!props.hasClientSource()) {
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
  );
}
