import { cleanup, effect, openUrl, signal, Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import {
  HostRuntime,
  type AccessAccountDto,
  type AccessCredentialDto,
  type AccessInvitationSummaryDto,
  type AccessPolicyDto,
  type DaemonSessionSummaryDto,
  type RelayStatusDto,
  type TailscaleStatusDto,
} from "lyrel-native";
import { hostsMirror } from "../components/directory_state";
import {
  Alert,
  AlertDialog,
  Badge,
  Button,
  Icon,
  SettingsCard,
  SettingsCollapsibleRow,
  SettingsDetailRow,
  SettingsRow,
  SettingsSection,
  Spinner,
  Switch,
} from "../ui";
import {
  createHostDevicesClient,
  defaultPairingClient,
  type ActiveSessionEntry,
  type DevicesGovernanceClient,
  type PairingClient,
} from "./api";
import { DaemonPasswordDialog } from "./DaemonPasswordDialog";
import { PairingInvitationOverlay } from "./PairingInvitationOverlay";
import {
  classifySecurityRejection,
  redactSecretsInMessage,
  type SecurityRejectionInfo,
} from "./permissions";
import { RelayRow } from "./RelayRow";
import { SecurityRejectionAlert } from "./SecurityRejectionAlert";
import { TailscaleRow } from "./TailscaleRow";

const CONNECTIVITY_DOCS_URL = "https://lyrel.dev/docs/connectivity";

/** Props for [`DevicesGovernanceSection`]. */
export interface DevicesGovernanceSectionProps {
  /** Optional explicit host ID selected in Settings (STD-04). When set and offline, never falls back to another host. */
  hostId?: string | null;
  /** Optional explicit governance client (defaults to connected Host in `hostsMirror()`). */
  client?: DevicesGovernanceClient;
  /** Optional pairing client adapter (defaults to live `lyrel-native`, `Clipboard`, and `Picker`). */
  pairingClient?: PairingClient;
  /** Optional enumerated active sessions supplied by caller/test harness. */
  activeSessions?: readonly ActiveSessionEntry[];
  /** Optional reduced-motion override forwarded to modal overlays. */
  reducedMotion?: boolean;
  /** Optional callback invoked when a new Host is paired successfully. */
  onHostPaired?: (hostId: string, label: string) => void | Promise<void>;
}

/**
 * Paseo-aligned Devices settings page:
 * 1. Sign-in status banner
 * 2. Access control (Host password + Require sign-in switch + relay auth lock)
 * 3. Authorized accounts & enrolled devices + Pair/invite overlay
 * 4. Pending invitations
 * 5. Live connected clients (from `daemon.clients.list` + `daemonClientsChanged`)
 * 6. Ways to connect (`RelayRow` + `TailscaleRow`)
 */
export function DevicesGovernanceSection(props: DevicesGovernanceSectionProps): JSX.Element {
  const loading = signal(false);
  const errorMsg = signal<string | null>(null);
  const noticeMsg = signal<string | null>(null);
  const securityRejection = signal<SecurityRejectionInfo | null>(null);

  // Relay configuration draft state.
  const relayStatus = signal<RelayStatusDto | null>(null);
  const relayEnabledDraft = signal(false);
  const relayEndpointDraft = signal("");
  const relayUseTlsDraft = signal(true);
  const relayPublicUseTlsDraft = signal(true);
  const relaySaving = signal(false);
  const relayFormError = signal<string | null>(null);
  const relayCopied = signal(false);
  const relayModalOpen = signal(false);

  // Tailscale & daemon status state.
  const tailscaleStatus = signal<TailscaleStatusDto | null>(null);
  const tailscaleBusy = signal(false);
  const tailscaleError = signal<string | null>(null);
  const passwordConfigured = signal(false);
  const passwordManagedByEnv = signal(false);
  const passwordDialogOpen = signal(false);

  // Live connected clients state.
  const liveClients = signal<DaemonSessionSummaryDto[]>([]);

  // Access policy draft state.
  const accessPolicy = signal<AccessPolicyDto | null>(null);
  const policySaving = signal(false);

  // Accounts & invitations.
  const accounts = signal<AccessAccountDto[]>([]);
  const invitations = signal<AccessInvitationSummaryDto[]>([]);
  const inviteOverlayOpen = signal(false);

  const pairingClient = () => props.pairingClient ?? defaultPairingClient;
  const activeHost = () => {
    const hosts = hostsMirror();
    if (props.hostId !== undefined) {
      if (!props.hostId) return null;
      const target = hosts.find((h) => h.hostId === props.hostId);
      return target && target.state === "connected" ? target : null;
    }
    return hosts.find((h) => h.state === "connected") ?? null;
  };
  const hasClientSource = () => Boolean(props.client || activeHost());
  const withClient = async <T,>(
    fn: (client: DevicesGovernanceClient) => Promise<T>,
  ): Promise<T | null> => {
    if (props.client) {
      return fn(props.client);
    }
    const host = activeHost();
    if (!host) return null;
    let handle: { client: DevicesGovernanceClient; dispose: () => void };
    try {
      handle = createHostDevicesClient(host.hostId);
    } catch {
      return null;
    }
    try {
      return await fn(handle.client);
    } finally {
      handle.dispose();
    }
  };
  const requireClient = async <T,>(
    fn: (client: DevicesGovernanceClient) => Promise<T>,
  ): Promise<T> => {
    if (props.client) return fn(props.client);
    const host = activeHost();
    if (!host) throw new Error(t("devices.noConnectedHost"));
    const handle = createHostDevicesClient(host.hostId);
    try {
      return await fn(handle.client);
    } finally {
      handle.dispose();
    }
  };
  const overlayClient: DevicesGovernanceClient = {
    getRelayStatus: () => requireClient((c) => c.getRelayStatus()),
    updateRelayConfig: (input) => requireClient((c) => c.updateRelayConfig(input)),
    accessStatusGet: () => requireClient((c) => c.accessStatusGet()),
    accessPolicySet: (input) => requireClient((c) => c.accessPolicySet(input)),
    accessAccountsList: (observe) => requireClient((c) => c.accessAccountsList(observe)),
    accessAccountRevoke: (accountId) => requireClient((c) => c.accessAccountRevoke(accountId)),
    accessCredentialRevoke: (credentialId) =>
      requireClient((c) => c.accessCredentialRevoke(credentialId)),
    accessInvitationCreate: (input) => requireClient((c) => c.accessInvitationCreate(input)),
    accessInvitationList: () => requireClient((c) => c.accessInvitationList()),
    accessInvitationRevoke: (invitationId) =>
      requireClient((c) => c.accessInvitationRevoke(invitationId)),
    accessSessionEvict: (input) => requireClient((c) => c.accessSessionEvict(input)),
    accessSessionSetScope: (input) => requireClient((c) => c.accessSessionSetScope(input)),
  };

  let loadSeq = 0;
  let disposed = false;
  let stopClientEvents: (() => void) | null = null;

  cleanup(() => {
    disposed = true;
    loadSeq += 1;
    stopClientEvents?.();
    stopClientEvents = null;
  });

  // Subscribe to live `daemonClientsChanged` and `accessAccountsChanged` events when connected to a real host.
  effect(() => {
    const host = activeHost();
    if (!host || props.client) {
      stopClientEvents?.();
      stopClientEvents = null;
      return;
    }
    const targetId = host.hostId;
    void HostRuntime.onEvent((evt) => {
      if (disposed || evt.hostId !== targetId) return;
      if (evt.kind === "daemonClientsChanged" && evt.detail) {
        try {
          const parsed = JSON.parse(evt.detail) as { sessions?: DaemonSessionSummaryDto[] };
          if (Array.isArray(parsed.sessions)) {
            liveClients.set(parsed.sessions);
          }
        } catch {
          // Ignore malformed event payloads.
        }
      } else if (evt.kind === "accessAccountsChanged") {
        void refreshAll();
      }
    }).then((stop) => {
      if (disposed) {
        stop();
      } else {
        stopClientEvents?.();
        stopClientEvents = stop;
      }
    });
  });

  const surfaceError = (err: unknown) => {
    const rejection = classifySecurityRejection(err);
    if (rejection) {
      securityRejection.set(rejection);
      errorMsg.set(null);
      return;
    }
    errorMsg.set(redactSecretsInMessage(err instanceof Error ? err.message : String(err)));
  };

  const refreshAll = async () => {
    if (!hasClientSource()) return;
    const seq = ++loadSeq;
    loading.set(true);
    errorMsg.set(null);
    try {
      const loaded = await withClient(async (client) => {
        const [relay, status, accRes, invRes, dStatus, clientsRes] = await Promise.all([
          client.getRelayStatus(),
          client.accessStatusGet(),
          client.accessAccountsList(false),
          client
            .accessInvitationList()
            .catch(() => ({ invitations: [] as AccessInvitationSummaryDto[] })),
          client.getDaemonStatus?.(false, false).catch(() => null) ?? Promise.resolve(null),
          client.listDaemonClients?.(true, false).catch(() => null) ?? Promise.resolve(null),
        ]);
        return { relay, status, accRes, invRes, dStatus, clientsRes };
      });
      if (!loaded || disposed || seq !== loadSeq) return;
      const { relay, status, accRes, invRes, dStatus, clientsRes } = loaded;

      relayStatus.set(relay);
      relayEnabledDraft.set(relay.enabled);
      relayEndpointDraft.set(
        !relay.enabled && relay.endpoint === "relay.paseo.sh:443" ? "" : relay.endpoint,
      );
      relayUseTlsDraft.set(relay.useTls);
      relayPublicUseTlsDraft.set(relay.publicUseTls);

      accessPolicy.set(status.policy);
      accounts.set(accRes.accounts);
      invitations.set(invRes.invitations.length > 0 ? invRes.invitations : (accRes.invitations ?? []));

      if (dStatus) {
        passwordConfigured.set(dStatus.passwordConfigured);
        passwordManagedByEnv.set(dStatus.passwordManagedByEnv);
        tailscaleStatus.set(dStatus.tailscale ?? null);
      }
      if (clientsRes) {
        liveClients.set(clientsRes.sessions);
      }
    } catch (err) {
      if (disposed || seq !== loadSeq) return;
      surfaceError(err);
    } finally {
      if (!disposed && seq === loadSeq) {
        loading.set(false);
      }
    }
  };

  effect(() => {
    const hasExplicitClient = Boolean(props.client);
    const connectedId = activeHost()?.hostId ?? null;
    if (hasExplicitClient || connectedId) {
      queueMicrotask(() => {
        if (!disposed) void refreshAll();
      });
    } else {
      loadSeq += 1;
      queueMicrotask(() => {
        if (disposed) return;
        relayStatus.set(null);
        accessPolicy.set(null);
        accounts.set([]);
        invitations.set([]);
        liveClients.set([]);
        tailscaleStatus.set(null);
      });
    }
  });

  const saveRelayConfig = async (nextEnabled: boolean) => {
    if (!hasClientSource() || relaySaving()) return;
    const endpoint = relayEndpointDraft().trim();
    if (nextEnabled && !endpoint) {
      relayFormError.set(t("devices.relay.endpointRequired"));
      relayModalOpen.set(true);
      return;
    }
    relaySaving.set(true);
    relayFormError.set(null);
    noticeMsg.set(null);
    errorMsg.set(null);
    try {
      const updated = await withClient((client) =>
        client.updateRelayConfig({
          enabled: nextEnabled,
          endpoint: endpoint || null,
          useTls: relayUseTlsDraft(),
          publicUseTls: relayPublicUseTlsDraft(),
        }),
      );
      if (!updated || disposed) return;
      relayStatus.set(updated);
      relayEnabledDraft.set(updated.enabled);
      relayEndpointDraft.set(updated.endpoint);
      relayUseTlsDraft.set(updated.useTls);
      relayPublicUseTlsDraft.set(updated.publicUseTls);
      relayModalOpen.set(false);
      noticeMsg.set(t("devices.relay.savedNotice"));
    } catch (err) {
      if (disposed) return;
      const rejection = classifySecurityRejection(err);
      if (rejection) {
        securityRejection.set(rejection);
      } else {
        relayFormError.set(redactSecretsInMessage(err instanceof Error ? err.message : String(err)));
        relayModalOpen.set(true);
      }
    } finally {
      if (!disposed) relaySaving.set(false);
    }
  };

  const handleToggleAccessControl = async (nextProtected: boolean) => {
    if (!hasClientSource() || policySaving()) return;
    const confirm = await AlertDialog.show({
      title: nextProtected
        ? t("devices.policy.enableConfirmTitle")
        : t("devices.policy.disableConfirmTitle"),
      description: nextProtected
        ? t("devices.policy.enableConfirmBody")
        : t("devices.policy.disableConfirmBody"),
      actions: [
        { id: "cancel", label: t("devices.cancel"), role: "cancel" },
        {
          id: "confirm",
          label: nextProtected
            ? t("devices.policy.modeProtectedLabel")
            : t("devices.policy.modeOpenLabel"),
          role: nextProtected ? "default" : "destructive",
        },
      ],
    });
    if (confirm.action !== "confirm" || disposed) return;
    policySaving.set(true);
    noticeMsg.set(null);
    errorMsg.set(null);
    try {
      const lockedOn = Boolean(accessPolicy()?.relayRequiresAuth);
      const result = await withClient((client) =>
        client.accessPolicySet({
          mode: nextProtected ? "protected" : "open",
          relayRequiresAuth: lockedOn || nextProtected,
        }),
      );
      if (!result || disposed) return;
      accessPolicy.set(result.policy);
      const base = t("devices.policy.savedNotice");
      noticeMsg.set(
        result.disconnectedSessionCount > 0
          ? `${base} ${t("devices.policy.disconnectedNotice", { count: String(result.disconnectedSessionCount) })}`
          : base,
      );
    } catch (err) {
      if (!disposed) surfaceError(err);
    } finally {
      if (!disposed) policySaving.set(false);
    }
  };

  const handleRequireRelayInvites = async () => {
    if (!hasClientSource() || policySaving()) return;
    policySaving.set(true);
    noticeMsg.set(null);
    errorMsg.set(null);
    try {
      const result = await withClient((client) =>
        client.accessPolicySet({
          mode: accessPolicy()?.mode === "protected" ? "protected" : "open",
          relayRequiresAuth: true,
        }),
      );
      if (!result || disposed) return;
      accessPolicy.set(result.policy);
      noticeMsg.set(t("devices.policy.savedNotice"));
    } catch (err) {
      if (!disposed) surfaceError(err);
    } finally {
      if (!disposed) policySaving.set(false);
    }
  };

  const handleRefreshTailscale = async () => {
    if (!hasClientSource() || tailscaleBusy()) return;
    tailscaleBusy.set(true);
    tailscaleError.set(null);
    try {
      const status = await withClient((c) => c.getDaemonStatus?.(false, true) ?? Promise.resolve(null));
      if (!disposed && status) {
        tailscaleStatus.set(status.tailscale ?? null);
      }
    } catch (err) {
      if (!disposed) {
        tailscaleError.set(redactSecretsInMessage(err instanceof Error ? err.message : String(err)));
      }
    } finally {
      if (!disposed) tailscaleBusy.set(false);
    }
  };

  const handleSetTailscaleEnabled = async (enabled: boolean, confirmed: boolean) => {
    if (!hasClientSource() || tailscaleBusy()) return;
    tailscaleBusy.set(true);
    tailscaleError.set(null);
    try {
      const res = await withClient(
        (c) => c.setTailscaleEnabled?.(enabled, confirmed) ?? Promise.resolve(null),
      );
      if (!disposed && res) {
        tailscaleStatus.set(res.tailscale);
        if (res.confirmationRequired) {
          const choice = await AlertDialog.show({
            title: t("devices.tailscale.confirmTitle"),
            description: t("devices.tailscale.confirmMessage"),
            actions: [
              { id: "cancel", label: t("common.actions.cancel"), role: "cancel" },
              {
                id: "confirm",
                label: t("devices.tailscale.confirmAction"),
                role: "destructive",
              },
            ],
          });
          if (choice.action === "confirm") {
            const forced = await withClient(
              (c) => c.setTailscaleEnabled?.(false, true) ?? Promise.resolve(null),
            );
            if (!disposed && forced) tailscaleStatus.set(forced.tailscale);
          }
        }
      }
    } catch (err) {
      if (!disposed) {
        tailscaleError.set(redactSecretsInMessage(err instanceof Error ? err.message : String(err)));
      }
    } finally {
      if (!disposed) tailscaleBusy.set(false);
    }
  };

  const handleSetPassword = async (password: string | null, currentPassword?: string) => {
    const res = await requireClient((c) => {
      if (!c.setDaemonPassword) throw new Error(t("devices.access.passwordUnavailable"));
      return c.setDaemonPassword(password, currentPassword);
    });
    if (!disposed) {
      passwordConfigured.set(res.passwordConfigured);
      if (!res.passwordConfigured) {
        noticeMsg.set(t("devices.access.passwordRemoved"));
      } else if (res.disconnectedSessionCount > 0) {
        noticeMsg.set(
          t("devices.password.toast.setDisconnectedOther", {
            count: res.disconnectedSessionCount,
          }),
        );
      } else {
        noticeMsg.set(t("devices.access.passwordUpdated"));
      }
      await refreshAll();
    }
  };

  const handleRevokeAccount = async (acc: AccessAccountDto) => {
    if (!hasClientSource()) return;
    const confirm = await AlertDialog.show({
      title: t("devices.accounts.revokeAccountTitle"),
      description: t("devices.accounts.revokeAccountBody", { label: acc.label, id: acc.id }),
      actions: [
        { id: "cancel", label: t("devices.cancel"), role: "cancel" },
        { id: "revoke", label: t("devices.accounts.revokeAccount"), role: "destructive" },
      ],
    });
    if (confirm.action !== "revoke" || disposed) return;
    try {
      await withClient((client) => client.accessAccountRevoke(acc.id));
      if (!disposed) {
        noticeMsg.set(t("devices.accounts.revokedAccountNotice", { id: acc.id }));
        await refreshAll();
      }
    } catch (err) {
      if (!disposed) surfaceError(err);
    }
  };

  const handleRevokeCredential = async (cred: AccessCredentialDto) => {
    if (!hasClientSource()) return;
    const confirm = await AlertDialog.show({
      title: t("devices.accounts.revokeCredentialTitle"),
      description: t("devices.accounts.revokeCredentialBody", { label: cred.label, id: cred.id }),
      actions: [
        { id: "cancel", label: t("devices.cancel"), role: "cancel" },
        { id: "revoke", label: t("devices.accounts.revokeCredential"), role: "destructive" },
      ],
    });
    if (confirm.action !== "revoke" || disposed) return;
    try {
      await withClient((client) => client.accessCredentialRevoke(cred.id));
      if (!disposed) {
        noticeMsg.set(t("devices.accounts.revokedCredentialNotice", { id: cred.id }));
        await refreshAll();
      }
    } catch (err) {
      if (!disposed) surfaceError(err);
    }
  };

  const handleEvictSession = async (sessionId: string) => {
    if (!hasClientSource()) return;
    const confirm = await AlertDialog.show({
      title: t("devices.sessions.evictTitle"),
      description: t("devices.sessions.evictBody", { id: sessionId }),
      actions: [
        { id: "cancel", label: t("devices.cancel"), role: "cancel" },
        { id: "evict", label: t("devices.sessions.evictAction"), role: "destructive" },
      ],
    });
    if (confirm.action !== "evict" || disposed) return;
    try {
      const res = await withClient((client) => client.accessSessionEvict({ sessionId }));
      if (!res || disposed) return;
      noticeMsg.set(t("devices.sessions.evictedNotice", { id: sessionId, count: String(res.evicted) }));
      await refreshAll();
    } catch (err) {
      if (!disposed) surfaceError(err);
    }
  };

  const handleRevokeInvitation = async (inv: AccessInvitationSummaryDto) => {
    if (!hasClientSource()) return;
    const confirm = await AlertDialog.show({
      title: t("devices.invitations.revokeTitle"),
      description: t("devices.invitations.revokeBody", { id: inv.id }),
      actions: [
        { id: "cancel", label: t("devices.cancel"), role: "cancel" },
        { id: "revoke", label: t("devices.invitations.revokeAction"), role: "destructive" },
      ],
    });
    if (confirm.action !== "revoke" || disposed) return;
    try {
      await withClient((client) => client.accessInvitationRevoke(inv.id));
      if (!disposed) {
        noticeMsg.set(t("devices.invitations.revokedNotice", { id: inv.id }));
        await refreshAll();
      }
    } catch (err) {
      if (!disposed) surfaceError(err);
    }
  };

  const relayAuthLocked = () => Boolean(accessPolicy()?.relayRequiresAuth);

  return (
    <View testID="devices-governance-section" class="gap-6">
      {() =>
        hasClientSource() ? (
          <View class="flex-row flex-wrap items-center justify-between gap-3">
            <Text class="min-w-0 flex-1 text-xs text-muted-foreground">{t("devices.desc")}</Text>
            <View class="shrink-0 flex-row items-center gap-2">
              <Button
                testID="devices-refresh-btn"
                variant="outline"
                size="sm"
                loading={loading()}
                onPress={() => void refreshAll()}
              >
                <Icon name="rotate-cw" size="sm" tone="muted-foreground" />
                <Text class="text-xs font-medium text-foreground">
                  {loading() ? t("devices.refreshing") : t("devices.refresh")}
                </Text>
              </Button>
              <Button
                testID="devices-open-invite-overlay-btn"
                variant="primary"
                size="sm"
                onPress={() => inviteOverlayOpen.set(true)}
              >
                <Icon name="qr-code" size="sm" tone="primary-foreground" />
                <Text class="text-xs font-medium text-primary-foreground">
                  {t("devices.invitations.createButton")}
                </Text>
              </Button>
            </View>
          </View>
        ) : null
      }

      {() => {
        if (!hasClientSource()) return null;
        const isProtected = accessPolicy()?.mode === "protected" || relayAuthLocked();
        return (
          <SettingsCard testID="devices-sign-in-banner">
            <SettingsRow
              leading={
                <Icon
                  name={isProtected ? "lock" : "lock-open"}
                  size="sm"
                  tone="muted-foreground"
                />
              }
              label={
                isProtected
                  ? t("devices.signIn.inviteRequired")
                  : t("devices.signIn.notRequired")
              }
              hint={
                isProtected
                  ? t("devices.signIn.inviteRequiredHint")
                  : t("devices.signIn.notRequiredHint")
              }
            />
          </SettingsCard>
        );
      }}

      {() => {
        const rejection = securityRejection();
        return rejection ? (
          <SecurityRejectionAlert
            rejection={rejection}
            onDismiss={() => securityRejection.set(null)}
          />
        ) : null;
      }}

      {() =>
        noticeMsg() ? (
          <Alert testID="devices-notice-banner" variant="success">
            {noticeMsg()}
          </Alert>
        ) : null
      }

      {() =>
        errorMsg() ? (
          <Alert testID="devices-error-banner" variant="error">
            {errorMsg()}
          </Alert>
        ) : null
      }

      {() => {
        if (!hasClientSource()) {
          return (
            <SettingsCard>
              <View class="px-4 py-3.5">
                <Text class="text-xs text-muted-foreground">{t("devices.noConnectedHost")}</Text>
              </View>
            </SettingsCard>
          );
        }

        const isProtected = accessPolicy()?.mode === "protected";

        return (
          <View class="gap-6">
            {loading() && !relayStatus() && !accessPolicy() ? (
              <View class="flex-row items-center gap-2 py-2">
                <Spinner size="sm" />
                <Text class="text-xs text-muted-foreground">{t("ui.loading")}</Text>
              </View>
            ) : null}

            {/* --- 1. Access Control (Host password + Access control switch) --- */}
            <SettingsSection title={t("devices.policy.heading")}>
              <SettingsCard testID="devices-access-card">
                <SettingsDetailRow
                  testID="devices-password-row"
                  label={t("devices.access.passwordLabel")}
                  summary={
                    passwordConfigured()
                      ? t("devices.access.passwordOn")
                      : t("devices.access.passwordOff")
                  }
                  hint={
                    passwordManagedByEnv()
                      ? t("devices.access.passwordEnvHint")
                      : undefined
                  }
                  disabled={passwordManagedByEnv()}
                  onPress={() => passwordDialogOpen.set(true)}
                />
                <SettingsRow
                  label={t("devices.policy.modeProtectedLabel")}
                  hint={
                    relayAuthLocked()
                      ? t("devices.policy.relayRequiresAuthLocked")
                      : t("devices.policy.relayRequiresAuthUnlocked")
                  }
                  control={
                    <Switch
                      testID="devices-access-control-switch"
                      size="sm"
                      checked={isProtected}
                      disabled={policySaving()}
                      accessibilityLabel={t("devices.policy.modeProtectedLabel")}
                      onChange={({ checked }) => void handleToggleAccessControl(checked)}
                    />
                  }
                />
                {!relayAuthLocked() && relayStatus()?.enabled ? (
                  <SettingsRow
                    label={t("devices.policy.relayRequiresAuthLabel")}
                    control={
                      <Button
                        testID="devices-require-relay-invites-btn"
                        variant="outline"
                        size="sm"
                        disabled={policySaving()}
                        onPress={() => void handleRequireRelayInvites()}
                      >
                        {t("devices.policy.saveAction")}
                      </Button>
                    }
                  />
                ) : null}
              </SettingsCard>
            </SettingsSection>

            {/* --- 2. Authorized Accounts & Enrolled Devices --- */}
            <SettingsSection title={t("devices.accounts.heading")}>
              {() => {
                const list = accounts();
                if (list.length === 0) {
                  return (
                    <SettingsCard>
                      <View class="px-4 py-3.5">
                        <Text class="text-xs text-muted-foreground">
                          {t("devices.accounts.empty")}
                        </Text>
                      </View>
                    </SettingsCard>
                  );
                }
                return (
                  <SettingsCard>
                    {list.map((acc) => (
                      <SettingsCollapsibleRow
                        testID={`devices-account-row-${acc.id}`}
                        defaultExpanded
                        leading={
                          <Icon
                            name={acc.service ? "server" : "laptop"}
                            size="sm"
                            tone="muted-foreground"
                          />
                        }
                        label={acc.label}
                        hint={acc.id}
                        labelAccessory={
                          <Badge variant={acc.service ? "info" : "secondary"} size="sm">
                            {acc.service
                              ? t("devices.accounts.serviceBadge")
                              : t("devices.accounts.principalBadge")}
                          </Badge>
                        }
                        summary={acc.credentials?.length ? String(acc.credentials.length) : undefined}
                      >
                        <View class="gap-3 px-4 py-3">
                          <View class="flex-row flex-wrap items-start justify-between gap-2">
                            <View
                              testID={`devices-account-permissions-${acc.id}`}
                              class="min-w-0 flex-1 flex-row flex-wrap gap-1"
                            >
                              {acc.permissions?.length ? (
                                acc.permissions.map((perm) => (
                                  <Badge variant="outline" size="sm">
                                    {perm}
                                  </Badge>
                                ))
                              ) : (
                                <Text class="text-xs text-muted-foreground">
                                  {t("devices.accounts.noPermissions")}
                                </Text>
                              )}
                            </View>
                            <Button
                              testID={`devices-revoke-account-${acc.id}`}
                              variant="destructive"
                              size="sm"
                              onPress={() => void handleRevokeAccount(acc)}
                            >
                              {t("devices.accounts.revokeAccount")}
                            </Button>
                          </View>

                          {acc.credentials?.length ? (
                            <View class="gap-1.5">
                              {acc.credentials.map((cred) => (
                                <View class="flex-row flex-wrap items-center justify-between gap-2 rounded-lg border border-border bg-surface-1 px-3 py-2">
                                  <View class="min-w-0 flex-1 gap-0.5">
                                    <View class="flex-row flex-wrap items-center gap-1.5">
                                      <Icon name="lock" size="xs" tone="muted-foreground" />
                                      <Text class="text-xs font-medium text-foreground">
                                        {cred.label}
                                      </Text>
                                      <Badge variant="secondary" size="sm">
                                        {cred.clientType || cred.alg}
                                      </Badge>
                                    </View>
                                    <Text class="text-xs text-muted-foreground tabular-nums">
                                      {t("devices.accounts.lastUsed", {
                                        time: cred.lastUsedAt || "—",
                                      })}
                                    </Text>
                                  </View>
                                  <Button
                                    testID={`devices-revoke-credential-${cred.id}`}
                                    variant="destructive"
                                    size="sm"
                                    onPress={() => void handleRevokeCredential(cred)}
                                  >
                                    {t("devices.accounts.revokeCredential")}
                                  </Button>
                                </View>
                              ))}
                            </View>
                          ) : null}
                        </View>
                      </SettingsCollapsibleRow>
                    ))}
                  </SettingsCard>
                );
              }}
            </SettingsSection>

            {/* --- 3. Pending Invitations --- */}
            {() => {
              const list = invitations();
              if (list.length === 0) return null;
              return (
                <SettingsSection title={t("devices.invitations.heading")}>
                  <SettingsCard>
                    {list.map((inv) => (
                      <SettingsRow
                        testID={`devices-invitation-row-${inv.id}`}
                        label={
                          inv.targetKind === "existing_account"
                            ? t("devices.invitations.targetExisting", {
                                id: inv.targetAccountId ?? inv.id,
                              })
                            : t("devices.invitations.targetNew", {
                                label: inv.targetLabel ?? inv.id,
                              })
                        }
                        hint={t("devices.invitations.expiresAt", { time: inv.expiresAt })}
                        control={
                          <Button
                            testID={`devices-revoke-invitation-${inv.id}`}
                            variant="destructive"
                            size="sm"
                            onPress={() => void handleRevokeInvitation(inv)}
                          >
                            {t("devices.invitations.revokeAction")}
                          </Button>
                        }
                      />
                    ))}
                  </SettingsCard>
                </SettingsSection>
              );
            }}

            {/* --- 4. Connected Clients (Live) --- */}
            <SettingsSection title={t("devices.sessions.heading")}>
              <SettingsCard testID="devices-connected-clients-card">
                {() => {
                  const sessions: DaemonSessionSummaryDto[] =
                    liveClients().length > 0
                      ? liveClients()
                      : (props.activeSessions ?? []).map((s) => ({
                          sessionId: s.sessionId,
                          clientId: s.sessionId,
                          clientType: s.clientType ?? "browser",
                          accountId: s.accountId,
                          name: s.label ?? null,
                          transport: "direct",
                          connectedAt: "",
                          permissions: [],
                          state: "online",
                        }));
                  if (sessions.length === 0) {
                    return (
                      <View class="px-4 py-3.5">
                        <Text class="text-xs text-muted-foreground">
                          {t("devices.sessions.empty")}
                        </Text>
                      </View>
                    );
                  }
                  return sessions.map((sess) => (
                    <SettingsCollapsibleRow
                      testID={`devices-session-row-${sess.sessionId}`}
                      leading={
                        <View class="size-2 rounded-full bg-status-dot-success" />
                      }
                      label={sess.name || sess.clientId || sess.sessionId}
                      hint={`${sess.transport}${sess.platform ? ` · ${sess.platform}` : ""}`}
                      summary={sess.authMethod ?? undefined}
                    >
                      <View class="gap-2 px-4 py-3">
                        <SettingsRow label="Session ID" control={<Text class="font-mono text-xs text-muted-foreground">{sess.sessionId}</Text>} />
                        <SettingsRow label="Account" control={<Text class="text-xs text-muted-foreground">{sess.accountId}</Text>} />
                        {sess.remoteIp ? (
                          <SettingsRow label="IP" control={<Text class="font-mono text-xs text-muted-foreground">{sess.remoteIp}</Text>} />
                        ) : null}
                        <View class="flex-row justify-end pt-1">
                          <Button
                            testID={`devices-evict-session-${sess.sessionId}`}
                            variant="destructive"
                            size="sm"
                            onPress={() => void handleEvictSession(sess.sessionId)}
                          >
                            {t("devices.sessions.evictAction")}
                          </Button>
                        </View>
                      </View>
                    </SettingsCollapsibleRow>
                  ));
                }}
              </SettingsCard>
            </SettingsSection>

            {/* --- 5. Ways to connect (Relay + Tailscale) --- */}
            <SettingsSection
              title={t("devices.waysToConnect")}
              linkLabel={t("devices.docs")}
              onLinkPress={() => {
                void openUrl(CONNECTIVITY_DOCS_URL).catch(() => {});
              }}
            >
              <SettingsCard testID="devices-connectivity-card">
                <RelayRow
                  status={relayStatus()}
                  enabledDraft={relayEnabledDraft()}
                  endpointDraft={relayEndpointDraft()}
                  useTlsDraft={relayUseTlsDraft()}
                  publicUseTlsDraft={relayPublicUseTlsDraft()}
                  saving={relaySaving()}
                  formError={relayFormError()}
                  copied={relayCopied()}
                  modalOpen={relayModalOpen()}
                  onOpenModal={() => relayModalOpen.set(true)}
                  onCloseModal={() => relayModalOpen.set(false)}
                  onEnabledChange={(checked) => {
                    relayEnabledDraft.set(checked);
                    relayFormError.set(null);
                    if (!checked || relayEndpointDraft().trim()) {
                      void saveRelayConfig(checked);
                    } else {
                      relayModalOpen.set(true);
                    }
                  }}
                  onEndpointChange={(v) => {
                    relayEndpointDraft.set(v);
                    relayFormError.set(null);
                  }}
                  onUseTlsChange={(v) => relayUseTlsDraft.set(v)}
                  onPublicUseTlsChange={(v) => relayPublicUseTlsDraft.set(v)}
                  onSave={() => void saveRelayConfig(relayEnabledDraft())}
                  onCopyPairingUrl={(url) => {
                    void pairingClient().copyText(url).then((ok) => relayCopied.set(ok));
                  }}
                />
                <TailscaleRow
                  status={tailscaleStatus()}
                  busy={tailscaleBusy()}
                  error={tailscaleError()}
                  onRefresh={() => void handleRefreshTailscale()}
                  onSetEnabled={(enabled, confirmed) =>
                    void handleSetTailscaleEnabled(enabled, confirmed)
                  }
                  onCopyAddress={(address) => {
                    void pairingClient().copyText(address);
                  }}
                />
              </SettingsCard>
            </SettingsSection>
          </View>
        );
      }}

      <PairingInvitationOverlay
        open={inviteOverlayOpen() && hasClientSource()}
        client={overlayClient}
        accounts={accounts()}
        invitations={invitations()}
        copyText={(text) => pairingClient().copyText(text)}
        reducedMotion={props.reducedMotion}
        onOpenChange={(open) => inviteOverlayOpen.set(open)}
        onChanged={() => refreshAll()}
      />

      <DaemonPasswordDialog
        open={passwordDialogOpen()}
        configured={passwordConfigured()}
        onOpenChange={(open) => passwordDialogOpen.set(open)}
        onSubmit={handleSetPassword}
      />
    </View>
  );
}
