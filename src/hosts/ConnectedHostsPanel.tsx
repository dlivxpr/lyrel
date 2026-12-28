import { cleanup, effect, platform, reduceMotion, signal, Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import {
  HostRuntime,
  type ConnectedHostAddInputDto,
  type ConnectedHostDirectoryDto,
  type ConnectedHostRemoveResultDto,
  type ConnectedHostSummaryDto,
  type ConnectedHostUpdateInputDto,
  type HostApi,
} from "lyrel-native";
import { hostsMirror } from "../components/directory_state";
import { parseClientError } from "../runtime/errors";
import {
  getHostBadgeMode,
  setHostBadgeMode,
  setShowHostBadges,
  showHostBadges,
  type HostBadgeMode,
} from "../store";
import {
  AlertDialog,
  Badge,
  Button,
  configureMotionLayout,
  Dialog,
  Field,
  Icon,
  Input,
  Select,
  Separator,
  Sheet,
  Spinner,
  StatusPill,
  Surface,
  Switch,
} from "../ui";
import {
  classifyConnectedHostStatus,
  extractRouteProvenance,
  formatRetryBackoff,
  isIdentityConflictError,
  isSshTunnelSupportedOnPlatform,
  validateConnectedHostConnection,
  type ConnectedHostTransportCandidate,
} from "./helpers";

/** Narrow dependency interface defaulting to `HostRuntime.getApi(hostId)`. */
export interface ConnectedHostsClient {
  list(observe?: boolean): Promise<ConnectedHostDirectoryDto>;
  add(input: ConnectedHostAddInputDto): Promise<ConnectedHostSummaryDto>;
  update(input: ConnectedHostUpdateInputDto): Promise<ConnectedHostSummaryDto>;
  remove(registrationId: string): Promise<ConnectedHostRemoveResultDto>;
}

export interface ConnectedHostsPanelProps {
  /** Optional explicit Host ID override (defaults to the first connected Host). */
  hostId?: string | null;
  /** Optional injected client adapter (defaults to `HostRuntime.getApi`). */
  client?: ConnectedHostsClient;
  /** Optional callback fired after any mutation refreshes the directory. */
  onChanged?: () => void;
}

type FormMode = "add" | "edit" | "replace";

function createDefaultClient(hostId: string): {
  client: ConnectedHostsClient;
  dispose: () => void;
} {
  const api: HostApi = HostRuntime.getApi(hostId);
  return {
    client: {
      list: (observe) => api.hostsList(observe),
      add: (input) => api.hostsAdd(input),
      update: (input) => api.hostsUpdate(input),
      remove: (registrationId) => api.hostsRemove(registrationId),
    },
    dispose: () => api.dispose(),
  };
}

function transportPlaceholder(kind: ConnectedHostTransportCandidate): string {
  switch (kind) {
    case "relay":
      return t("hosts.form.connectionPlaceholderRelay");
    case "sshTunnel":
      return t("hosts.form.connectionPlaceholderSsh");
    case "directWs":
    default:
      return t("hosts.form.connectionPlaceholderDirect");
  }
}

function statusLabelForKey(key: ReturnType<typeof classifyConnectedHostStatus>["key"]): string {
  switch (key) {
    case "connected":
      return t("hosts.status.connected");
    case "connecting":
      return t("hosts.status.connecting");
    case "offline":
      return t("hosts.status.offline");
    case "error":
      return t("hosts.status.error");
    case "disabled":
      return t("hosts.status.disabled");
  }
}

function validationErrorText(reasonKey: string): string {
  switch (reasonKey) {
    case "hosts.form.sshUnavailableBody":
      return t("hosts.form.sshUnavailableBody");
    case "hosts.form.invalidSchemeDirect":
      return t("hosts.form.invalidSchemeDirect");
    case "hosts.form.invalidSchemeRelay":
      return t("hosts.form.invalidSchemeRelay");
    case "hosts.form.downgradedRelay":
      return t("hosts.form.downgradedRelay");
    case "hosts.form.invalidSchemeSsh":
      return t("hosts.form.invalidSchemeSsh");
    case "hosts.form.sshPasswordForbidden":
      return t("hosts.form.sshPasswordForbidden");
    case "hosts.form.sshFragmentForbidden":
      return t("hosts.form.sshFragmentForbidden");
    case "hosts.form.connectionRequired":
    default:
      return t("hosts.form.connectionRequired");
  }
}

/**
 * Cross-platform **Connected host** management panel mounted in Settings Host area.
 * - Desktop: centered `Dialog` for add/edit/replace identity forms.
 * - Mobile: compact bottom `Sheet` with detents.
 * - Enforces SSH tunnel platform availability check (`ERR_FEATURE_UNAVAILABLE_ON_PLATFORM`).
 * - Gates destructive removal and pinned `replaceIdentity` with `AlertDialog.show`.
 */
export function ConnectedHostsPanel(props: ConnectedHostsPanelProps): JSX.Element {
  const directory = signal<ConnectedHostDirectoryDto | null>(null);
  const loading = signal(false);
  const errorBanner = signal<string | null>(null);
  const noticeBanner = signal<string | null>(null);
  const busyId = signal<string | null>(null);

  // Add / Edit / ReplaceIdentity modal state
  const formOpen = signal(false);
  const formMode = signal<FormMode>("add");
  const targetHost = signal<ConnectedHostSummaryDto | null>(null);
  const transportDraft = signal<ConnectedHostTransportCandidate>("directWs");
  const connectionDraft = signal("");
  const labelDraft = signal("");
  const enabledDraft = signal(true);
  const formError = signal<string | null>(null);
  const saving = signal(false);

  let disposed = false;
  cleanup(() => {
    disposed = true;
  });

  const isDesktopNative = () =>
    isSshTunnelSupportedOnPlatform({ desktop: platform.desktop, os: platform.os });

  const resolvedHostId = () => {
    if (props.hostId !== undefined) return props.hostId;
    return hostsMirror().find((h) => h.state === "connected")?.hostId ?? null;
  };

  const hasClientSource = () => Boolean(props.client || resolvedHostId());

  let loadSeq = 0;

  const withClientForHost = async <T,>(
    targetHostId: string | null,
    fn: (client: ConnectedHostsClient) => Promise<T>,
  ): Promise<T> => {
    if (props.client) {
      return fn(props.client);
    }
    if (!targetHostId) {
      throw new Error(t("hosts.noActiveHost"));
    }
    const handle = createDefaultClient(targetHostId);
    try {
      return await fn(handle.client);
    } finally {
      handle.dispose();
    }
  };

  const withClient = async <T,>(
    fn: (client: ConnectedHostsClient) => Promise<T>,
  ): Promise<T> => withClientForHost(resolvedHostId(), fn);

  const loadDirectory = async (explicitHostId?: string | null) => {
    const targetHostId = explicitHostId !== undefined ? explicitHostId : resolvedHostId();
    if (!props.client && !targetHostId) {
      directory.set(null);
      loading.set(false);
      return;
    }
    const seq = ++loadSeq;
    loading.set(true);
    errorBanner.set(null);
    try {
      const next = await withClientForHost(targetHostId, (c) => c.list(false));
      if (disposed || seq !== loadSeq) return;
      configureMotionLayout("normal", reduceMotion());
      directory.set(next);
    } catch (err) {
      if (disposed || seq !== loadSeq) return;
      const parsed = parseClientError(err);
      errorBanner.set(parsed.userDetail);
    } finally {
      if (!disposed && seq === loadSeq) loading.set(false);
    }
  };

  // Reload & reset transient form state whenever target host changes (STD-07).
  effect(() => {
    const hid = resolvedHostId();
    const hasInjected = Boolean(props.client);
    queueMicrotask(() => {
      if (disposed) return;
      formOpen.set(false);
      errorBanner.set(null);
      noticeBanner.set(null);
      directory.set(null);
      if (hasInjected || hid) {
        void loadDirectory(hid);
      } else {
        loadSeq += 1;
        loading.set(false);
      }
    });
  });

  const openAddForm = () => {
    formMode.set("add");
    targetHost.set(null);
    transportDraft.set("directWs");
    connectionDraft.set("");
    labelDraft.set("");
    enabledDraft.set(true);
    formError.set(null);
    formOpen.set(true);
  };

  const openEditForm = (host: ConnectedHostSummaryDto) => {
    formMode.set("edit");
    targetHost.set(host);
    labelDraft.set(host.label ?? "");
    enabledDraft.set(host.enabled);
    connectionDraft.set(host.targetDescription);
    formError.set(null);
    formOpen.set(true);
  };

  const openReplaceIdentityForm = (host: ConnectedHostSummaryDto) => {
    formMode.set("replace");
    targetHost.set(host);
    const desc = host.targetDescription.trim();
    const lower = desc.toLowerCase();
    if (lower.startsWith("relay://")) {
      transportDraft.set("relay");
    } else if (lower.startsWith("ssh://")) {
      transportDraft.set("sshTunnel");
    } else {
      transportDraft.set("directWs");
    }
    connectionDraft.set(desc);
    labelDraft.set(host.label ?? "");
    enabledDraft.set(host.enabled);
    formError.set(null);
    formOpen.set(true);
  };

  const handleCloseForm = () => {
    if (saving()) return;
    formOpen.set(false);
    formError.set(null);
  };

  const handleSubmitForm = async () => {
    if (saving()) return;
    const mode = formMode();
    const platformInfo = { desktop: platform.desktop, os: platform.os };

    if (mode === "add") {
      const check = validateConnectedHostConnection(
        transportDraft(),
        connectionDraft(),
        platformInfo,
      );
      if (!check.ok) {
        formError.set(validationErrorText(check.reasonKey));
        return;
      }
      saving.set(true);
      formError.set(null);
      errorBanner.set(null);
      noticeBanner.set(null);
      try {
        const label = labelDraft().trim() || undefined;
        const added = await withClient((c) =>
          c.add({
            connection: check.normalized,
            label,
          }),
        );
        if (disposed) return;
        formOpen.set(false);
        noticeBanner.set(
          t("hosts.form.addedNotice", {
            label: added.label ?? added.registrationId,
          }),
        );
        await loadDirectory();
        if (!disposed) props.onChanged?.();
      } catch (err) {
        if (!disposed) formError.set(parseClientError(err).userDetail);
      } finally {
        if (!disposed) saving.set(false);
      }
      return;
    }

    const host = targetHost();
    if (!host) return;

    if (mode === "edit") {
      saving.set(true);
      formError.set(null);
      errorBanner.set(null);
      noticeBanner.set(null);
      try {
        const trimmedLabel = labelDraft().trim();
        const updated = await withClient((c) =>
          c.update({
            registrationId: host.registrationId,
            label: trimmedLabel || undefined,
            clearLabel: trimmedLabel.length === 0,
            enabled: enabledDraft(),
          }),
        );
        if (disposed) return;
        formOpen.set(false);
        noticeBanner.set(
          t("hosts.form.updatedNotice", {
            label: updated.label ?? updated.registrationId,
          }),
        );
        await loadDirectory();
        if (!disposed) props.onChanged?.();
      } catch (err) {
        if (!disposed) formError.set(parseClientError(err).userDetail);
      } finally {
        if (!disposed) saving.set(false);
      }
      return;
    }

    // mode === "replace": validate target + explicit destructive AlertDialog confirmation.
    const check = validateConnectedHostConnection(
      transportDraft(),
      connectionDraft(),
      platformInfo,
    );
    if (!check.ok) {
      formError.set(validationErrorText(check.reasonKey));
      return;
    }

    const hostDisplay = host.label ?? host.registrationId;
    const pinnedDisplay = host.serverId ?? t("hosts.identityConflict.nonePinned");
    const capturedHostId = resolvedHostId();
    const capturedSeq = loadSeq;
    // Set pending lock BEFORE AlertDialog so duplicate triggers cannot race while open (STD-07).
    saving.set(true);
    let confirm;
    try {
      confirm = await AlertDialog.show({
        title: t("hosts.identityConflict.confirmTitle"),
        description: t("hosts.identityConflict.confirmBody", {
          pinned: pinnedDisplay,
          label: hostDisplay,
          target: check.normalized,
        }),
        actions: [
          { id: "cancel", label: t("hosts.cancel"), role: "cancel" },
          {
            id: "replace",
            label: t("hosts.identityConflict.confirmAction"),
            role: "destructive",
          },
        ],
      });
    } catch (err) {
      if (!disposed && capturedSeq === loadSeq) saving.set(false);
      throw err;
    }
    if (
      confirm.action !== "replace" ||
      disposed ||
      capturedSeq !== loadSeq ||
      resolvedHostId() !== capturedHostId
    ) {
      if (!disposed && capturedSeq === loadSeq) saving.set(false);
      return;
    }

    formError.set(null);
    errorBanner.set(null);
    noticeBanner.set(null);
    try {
      const updated = await withClientForHost(capturedHostId, (c) =>
        c.update({
          registrationId: host.registrationId,
          connection: check.normalized,
          replaceIdentity: true,
        }),
      );
      if (disposed || capturedSeq !== loadSeq) return;
      formOpen.set(false);
      noticeBanner.set(
        t("hosts.form.replacedIdentityNotice", {
          label: updated.label ?? updated.registrationId,
        }),
      );
      await loadDirectory(capturedHostId);
      if (!disposed && capturedSeq === loadSeq) props.onChanged?.();
    } catch (err) {
      if (!disposed && capturedSeq === loadSeq) formError.set(parseClientError(err).userDetail);
    } finally {
      if (!disposed && capturedSeq === loadSeq) saving.set(false);
    }
  };

  const handleToggleEnabled = async (
    host: ConnectedHostSummaryDto,
    nextEnabled: boolean,
  ) => {
    if (busyId()) return;
    busyId.set(host.registrationId);
    errorBanner.set(null);
    noticeBanner.set(null);
    try {
      const updated = await withClient((c) =>
        c.update({
          registrationId: host.registrationId,
          enabled: nextEnabled,
        }),
      );
      if (disposed) return;
      noticeBanner.set(
        t("hosts.form.updatedNotice", {
          label: updated.label ?? updated.registrationId,
        }),
      );
      await loadDirectory();
      if (!disposed) props.onChanged?.();
    } catch (err) {
      if (!disposed) errorBanner.set(parseClientError(err).userDetail);
    } finally {
      if (!disposed) busyId.set(null);
    }
  };

  const handleRemove = async (host: ConnectedHostSummaryDto) => {
    if (busyId()) return;
    const hostDisplay = host.label ?? host.registrationId;
    const capturedHostId = resolvedHostId();
    const capturedSeq = loadSeq;
    // Lock BEFORE AlertDialog so duplicate triggers and host switches cannot race (STD-07).
    busyId.set(host.registrationId);
    let confirm;
    try {
      confirm = await AlertDialog.show({
        title: t("hosts.removeConfirm.title"),
        description: t("hosts.removeConfirm.body", { label: hostDisplay }),
        actions: [
          { id: "cancel", label: t("hosts.cancel"), role: "cancel" },
          {
            id: "remove",
            label: t("hosts.removeConfirm.action"),
            role: "destructive",
          },
        ],
      });
    } catch (err) {
      if (!disposed && capturedSeq === loadSeq) busyId.set(null);
      throw err;
    }
    if (
      confirm.action !== "remove" ||
      disposed ||
      capturedSeq !== loadSeq ||
      resolvedHostId() !== capturedHostId
    ) {
      if (!disposed && capturedSeq === loadSeq) busyId.set(null);
      return;
    }

    errorBanner.set(null);
    noticeBanner.set(null);
    try {
      await withClientForHost(capturedHostId, (c) => c.remove(host.registrationId));
      if (disposed || capturedSeq !== loadSeq) return;
      noticeBanner.set(t("hosts.form.removedNotice", { label: hostDisplay }));
      await loadDirectory(capturedHostId);
      if (!disposed && capturedSeq === loadSeq) props.onChanged?.();
    } catch (err) {
      if (!disposed && capturedSeq === loadSeq) errorBanner.set(parseClientError(err).userDetail);
    } finally {
      if (!disposed && capturedSeq === loadSeq) busyId.set(null);
    }
  };

  const sshUnavailableSelected = () =>
    (formMode() === "add" || formMode() === "replace") &&
    transportDraft() === "sshTunnel" &&
    !isDesktopNative();

  const transportItems = () => [
    { value: "directWs", title: t("hosts.transport.directWs") },
    { value: "relay", title: t("hosts.transport.relay") },
    { value: "sshTunnel", title: t("hosts.transport.sshTunnel") },
  ];

  const renderFormTitle = () => {
    const mode = formMode();
    if (mode === "edit") return t("hosts.form.editTitle");
    if (mode === "replace") return t("hosts.form.replaceTitle");
    return t("hosts.form.addTitle");
  };

  const renderFormBody = (): JSX.Element => (
    <View class="gap-3 p-4">
      <View class="flex-row items-center justify-between gap-2">
        <Text role="header" class="text-sm font-semibold text-foreground">
          {renderFormTitle()}
        </Text>
        <Button
          testID="connected-host-form-close-btn"
          variant="ghost"
          size="sm"
          disabled={saving()}
          accessibilityLabel={t("hosts.form.close")}
          onPress={handleCloseForm}
        >
          <Icon name="x" size="sm" tone="muted-foreground" />
        </Button>
      </View>

      {() =>
        formMode() === "add" || formMode() === "replace" ? (
          <View class="gap-3">
            <Field label={t("hosts.transport.label")}>
              <Select
                testID="connected-host-transport-select"
                size="sm"
                presentation="auto"
                value={transportDraft()}
                items={transportItems()}
                accessibilityLabel={t("hosts.transport.label")}
                onChange={({ value }) => {
                  if (
                    value === "directWs" ||
                    value === "relay" ||
                    value === "sshTunnel"
                  ) {
                    transportDraft.set(value);
                    formError.set(null);
                  }
                }}
              />
            </Field>

            {() =>
              sshUnavailableSelected() ? (
                <View
                  testID="connected-host-ssh-unavailable-notice"
                  role="alert"
                  class="flex-row items-start gap-2 rounded-(--radius) border border-warning/40 bg-warning/15 p-3"
                >
                  <Icon name="alert-triangle" size="sm" tone="warning" />
                  <View class="min-w-0 flex-1 gap-0.5">
                    <Text class="text-xs font-semibold text-warning">
                      {t("hosts.form.sshUnavailableTitle")}
                    </Text>
                    <Text class="text-xs text-foreground">
                      {t("hosts.form.sshUnavailableBody")}
                    </Text>
                  </View>
                </View>
              ) : null
            }

            <Field
              label={t("hosts.form.connectionLabel")}
              required
              error={formError() ?? undefined}
            >
              <Input
                testID="connected-host-connection-input"
                size="sm"
                value={connectionDraft()}
                disabled={sshUnavailableSelected()}
                placeholder={transportPlaceholder(transportDraft())}
                accessibilityLabel={t("hosts.form.connectionLabel")}
                onChange={({ value }) => {
                  connectionDraft.set(value);
                  if (formError()) formError.set(null);
                }}
              />
            </Field>
          </View>
        ) : null
      }

      {() =>
        formMode() === "add" || formMode() === "edit" ? (
          <Field
            label={t("hosts.form.labelField")}
            error={formMode() === "edit" ? (formError() ?? undefined) : undefined}
          >
            <Input
              testID="connected-host-label-input"
              size="sm"
              value={labelDraft()}
              placeholder={t("hosts.form.labelPlaceholder")}
              accessibilityLabel={t("hosts.form.labelField")}
              onChange={({ value }) => labelDraft.set(value)}
            />
          </Field>
        ) : null
      }

      {() =>
        formMode() === "edit" ? (
          <Switch
            testID="connected-host-edit-enabled-switch"
            size="sm"
            checked={enabledDraft()}
            onChange={({ checked }) => enabledDraft.set(checked)}
          >
            {t("hosts.enabledToggle")}
          </Switch>
        ) : null
      }

      <View class="flex-row justify-end gap-2 pt-1">
        <Button
          testID="connected-host-form-cancel-btn"
          variant="outline"
          size="sm"
          disabled={saving()}
          onPress={handleCloseForm}
        >
          {t("hosts.form.cancel")}
        </Button>
        <Button
          testID="connected-host-form-submit-btn"
          variant={formMode() === "replace" ? "destructive" : "primary"}
          size="sm"
          disabled={saving() || sshUnavailableSelected()}
          loading={saving()}
          onPress={() => void handleSubmitForm()}
        >
          {formMode() === "add"
            ? t("hosts.form.add")
            : formMode() === "replace"
              ? t("hosts.identityConflict.replaceAction")
              : t("hosts.form.save")}
        </Button>
      </View>
    </View>
  );

  return (
    <Surface testID="connected-hosts-panel" variant="card" class="gap-4 p-4">
      <View class="flex-row flex-wrap items-start justify-between gap-2">
        <View class="min-w-0 flex-1 gap-0.5">
          <Text role="header" class="text-sm font-semibold text-foreground">
            {t("hosts.heading")}
          </Text>
          <Text class="text-xs text-muted-foreground">{t("hosts.desc")}</Text>
        </View>
        <View class="flex-row items-center gap-1.5">
          <Button
            testID="connected-hosts-refresh-btn"
            variant="outline"
            size="sm"
            disabled={!hasClientSource() || loading()}
            loading={loading()}
            onPress={() => void loadDirectory()}
          >
            {t("hosts.refresh")}
          </Button>
          <Button
            testID="connected-hosts-add-btn"
            variant="primary"
            size="sm"
            disabled={!hasClientSource()}
            onPress={openAddForm}
          >
            {t("hosts.addAction")}
          </Button>
        </View>
      </View>

      {() =>
        errorBanner() ? (
          <View
            testID="connected-hosts-error"
            role="alert"
            class="flex-row items-center gap-2 rounded-(--radius) border border-destructive/40 bg-destructive/10 px-3 py-2"
          >
            <Icon name="alert-circle" size="sm" tone="destructive" />
            <Text class="min-w-0 flex-1 text-xs text-destructive">
              {errorBanner()}
            </Text>
          </View>
        ) : null
      }

      {() =>
        noticeBanner() ? (
          <View
            testID="connected-hosts-notice"
            role="status"
            class="flex-row items-center gap-2 rounded-(--radius) border border-success/40 bg-success/10 px-3 py-2"
          >
            <Icon name="check-circle" size="sm" tone="success" />
            <Text class="min-w-0 flex-1 text-xs text-foreground">
              {noticeBanner()}
            </Text>
          </View>
        ) : null
      }

      {() => {
        if (!hasClientSource()) {
          return (
            <Text class="text-xs text-muted-foreground">
              {t("hosts.noActiveHost")}
            </Text>
          );
        }
        const dir = directory();
        if (loading() && !dir) {
          return (
            <View class="items-center py-4">
              <Spinner accessibilityLabel={t("ui.loading")} />
            </View>
          );
        }
        const hosts = dir?.hosts ?? [];
        if (hosts.length === 0) {
          return (
            <Text
              testID="connected-hosts-empty"
              class="text-xs text-muted-foreground"
            >
              {t("hosts.empty")}
            </Text>
          );
        }

        return (
          <View class="gap-2.5">
            {hosts.map((host) => {
              const statusInfo = classifyConnectedHostStatus(host.status, host.enabled);
              const statusLabel = () => statusLabelForKey(statusInfo.key);
              const retryEta = formatRetryBackoff(host.nextRetryAt);
              const conflict = isIdentityConflictError(host.errorCode, host.errorMessage);
              const route = extractRouteProvenance(host.sourceId);
              const rowBusy = () => busyId() === host.registrationId;

              return (
                <Surface
                  testID={`connected-host-row-${host.registrationId}`}
                  variant="muted"
                  class="gap-2 border border-border p-3"
                >
                  <View class="flex-row flex-wrap items-center justify-between gap-2">
                    <View class="min-w-0 flex-1 gap-1">
                      <View class="flex-row flex-wrap items-center gap-1.5">
                        <Text class="text-sm font-medium text-foreground">
                          {host.label ?? host.registrationId}
                        </Text>
                        <StatusPill
                          testID={`connected-host-status-${host.registrationId}`}
                          size="sm"
                          dot
                          tone={statusInfo.tone}
                        >
                          {statusLabel()}
                        </StatusPill>
                        {retryEta && statusInfo.key === "offline" ? (
                          <Badge
                            testID={`connected-host-retry-${host.registrationId}`}
                            variant="outline"
                            size="sm"
                          >
                            {t("hosts.retryBackoff", { eta: retryEta })}
                          </Badge>
                        ) : null}
                        {route ? (
                          <Badge variant="secondary" size="sm">
                            {t("hosts.routeProvenance", {
                              principal: route.principal,
                              serverId: route.serverId,
                            })}
                          </Badge>
                        ) : null}
                      </View>
                      <Text class="font-mono text-xs text-muted-foreground">
                        {host.targetDescription}
                      </Text>
                      {host.serverId ? (
                        <Text class="font-mono text-xs text-muted-foreground">
                          {t("hosts.pinnedServerId", { id: host.serverId })}
                        </Text>
                      ) : null}
                    </View>

                    <View class="flex-row flex-wrap items-center gap-2">
                      <Switch
                        testID={`connected-host-toggle-${host.registrationId}`}
                        size="sm"
                        checked={host.enabled}
                        disabled={rowBusy()}
                        accessibilityLabel={`${host.label ?? host.registrationId} ${t("hosts.enabledToggle")}`}
                        onChange={({ checked }) =>
                          void handleToggleEnabled(host, checked)
                        }
                      >
                        {t("hosts.enabledToggle")}
                      </Switch>
                      <Button
                        testID={`connected-host-edit-${host.registrationId}`}
                        variant="outline"
                        size="sm"
                        disabled={rowBusy()}
                        onPress={() => openEditForm(host)}
                      >
                        {t("hosts.editAction")}
                      </Button>
                      <Button
                        testID={`connected-host-remove-${host.registrationId}`}
                        variant="destructive"
                        size="sm"
                        disabled={rowBusy()}
                        onPress={() => void handleRemove(host)}
                      >
                        {t("hosts.removeAction")}
                      </Button>
                    </View>
                  </View>

                  {conflict ? (
                    <View
                      testID={`connected-host-conflict-banner-${host.registrationId}`}
                      role="alert"
                      class="gap-2 rounded-(--radius) border border-destructive/40 bg-destructive/10 p-3"
                    >
                      <View class="flex-row items-start gap-2">
                        <Icon name="alert-triangle" size="sm" tone="destructive" />
                        <View class="min-w-0 flex-1 gap-0.5">
                          <Text class="text-xs font-semibold text-destructive">
                            {t("hosts.identityConflict.title")}
                          </Text>
                          <Text class="text-xs text-foreground">
                            {t("hosts.identityConflict.body")}
                          </Text>
                          <Text class="font-mono text-xs text-muted-foreground">
                            {t("hosts.identityConflict.pinnedLabel", {
                              pinned:
                                host.serverId ??
                                t("hosts.identityConflict.nonePinned"),
                            })}
                          </Text>
                          <Text class="font-mono text-xs text-muted-foreground">
                            {t("hosts.identityConflict.observedLabel", {
                              observed: [host.errorCode, host.errorMessage]
                                .filter(Boolean)
                                .join(" · "),
                            })}
                          </Text>
                        </View>
                      </View>
                      <View class="flex-row justify-end">
                        <Button
                          testID={`connected-host-replace-identity-${host.registrationId}`}
                          variant="destructive"
                          size="sm"
                          disabled={rowBusy()}
                          onPress={() => openReplaceIdentityForm(host)}
                        >
                          {t("hosts.identityConflict.replaceAction")}
                        </Button>
                      </View>
                    </View>
                  ) : host.errorMessage ? (
                    <Text class="text-xs text-destructive">
                      {host.errorMessage}
                    </Text>
                  ) : null}
                </Surface>
              );
            })}
          </View>
        );
      }}

      <Separator />

      {/* Sidebar Host badge 3-condition settings surface */}
      <View testID="settings-host-badge-policy" class="gap-2">
        <View class="gap-0.5">
          <Text class="text-xs font-semibold text-foreground">
            {t("hosts.badgePolicyHeading")}
          </Text>
          <Text class="text-xs text-muted-foreground">
            {t("hosts.badgePolicyHint")}
          </Text>
        </View>
        <Switch
          testID="settings-global-host-badge-switch"
          size="sm"
          checked={showHostBadges()}
          onChange={({ checked }) => setShowHostBadges(checked)}
        >
          {t("hosts.badgePolicyGlobal")}
        </Switch>
        {() =>
          hostsMirror().map((host) => (
            <View class="flex-row items-center justify-between gap-2">
              <Text class="min-w-0 flex-1 text-xs text-muted-foreground">
                {host.label}
              </Text>
              <Select
                testID={`settings-host-badge-mode-${host.hostId}`}
                size="sm"
                presentation="auto"
                value={getHostBadgeMode(host.hostId)}
                accessibilityLabel={`${host.label} ${t("hosts.badgeModeLabel")}`}
                items={[
                  { value: "name", title: t("hosts.badgeModeName") },
                  { value: "icon", title: t("hosts.badgeModeIcon") },
                  { value: "hidden", title: t("hosts.badgeModeHidden") },
                ]}
                onChange={({ value }) => {
                  if (value === "name" || value === "icon" || value === "hidden") {
                    setHostBadgeMode(host.hostId, value as HostBadgeMode);
                  }
                }}
              />
            </View>
          ))
        }
      </View>

      {/* Platform-adapted overlay: centered Dialog on Desktop, compact bottom Sheet on Mobile */}
      {() =>
        platform.desktop ? (
          <Dialog
            testID="connected-host-dialog"
            open={formOpen()}
            accessibilityLabel={renderFormTitle()}
            onOpenChange={({ open }) => {
              if (!open) handleCloseForm();
            }}
          >
            {renderFormBody()}
          </Dialog>
        ) : (
          <Sheet
            testID="connected-host-sheet"
            open={formOpen()}
            side="bottom"
            detents={["medium", "large"]}
            accessibilityLabel={renderFormTitle()}
            onOpenChange={({ open }) => {
              if (!open) handleCloseForm();
            }}
          >
            {renderFormBody()}
          </Sheet>
        )
      }
    </Surface>
  );
}
