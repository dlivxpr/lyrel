import { cleanup, effect, signal, Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import type {
  AccessAccountDto,
  AccessCredentialDto,
  AccessInvitationSummaryDto,
  AccessPolicyDto,
  RelayStatusDto,
} from "lyrel-native";
import { hostsMirror, refreshDirectoryMirror } from "../components/directory_state";
import {
  AlertDialog,
  Badge,
  Button,
  Field,
  Icon,
  Input,
  Separator,
  Spinner,
  StatusPill,
  Surface,
  Switch,
  Toggle,
  ToggleGroup,
  type StatusPillTone,
} from "../ui";
import { AddHostPairingPanel } from "./AddHostPairingPanel";
import {
  createHostDevicesClient,
  defaultPairingClient,
  type ActiveSessionEntry,
  type DevicesGovernanceClient,
  type PairingClient,
} from "./api";
import { PairingInvitationOverlay } from "./PairingInvitationOverlay";
import {
  classifySecurityRejection,
  parseCsvList,
  redactSecretsInMessage,
  type SecurityRejectionInfo,
} from "./permissions";
import { SecurityRejectionAlert } from "./SecurityRejectionAlert";

/** Props for [`DevicesGovernanceSection`]. */
export interface DevicesGovernanceSectionProps {
  /** Optional explicit host ID selected in Settings (STD-04). When set and offline, never falls back to another host. */
  hostId?: string | null;
  /** Optional explicit governance client (defaults to connected Host in `hostsMirror()`). */
  client?: DevicesGovernanceClient;
  /** Optional pairing client adapter (defaults to live `lyrel-native`, `Clipboard`, and `Picker`). */
  pairingClient?: PairingClient;
  /** Optional enumerated active sessions supplied by caller/future daemon RPC. */
  activeSessions?: readonly ActiveSessionEntry[];
  /** Optional reduced-motion override forwarded to modal overlays. */
  reducedMotion?: boolean;
  /** Optional callback invoked when a new Host is paired successfully. */
  onHostPaired?: (hostId: string, label: string) => void | Promise<void>;
}

function relayStateMeta(state: string): {
  tone: StatusPillTone;
  labelKey:
    | "devices.relay.stateDisabled"
    | "devices.relay.stateConnecting"
    | "devices.relay.stateConnected"
    | "devices.relay.stateBackoff"
    | "devices.relay.stateError";
} {
  switch (state) {
    case "connected":
      return { tone: "success", labelKey: "devices.relay.stateConnected" };
    case "connecting":
      return { tone: "info", labelKey: "devices.relay.stateConnecting" };
    case "backoff":
      return { tone: "warning", labelKey: "devices.relay.stateBackoff" };
    case "error":
      return { tone: "destructive", labelKey: "devices.relay.stateError" };
    default:
      return { tone: "muted", labelKey: "devices.relay.stateDisabled" };
  }
}

/**
 * Devices & Access Governance panel mounted in the Settings Host area:
 * - Opt-in **Relay** configuration with independent `useTls` / `publicUseTls` toggles
 * - Access policy selector (`open` / `protected`) + one-way `relay_requires_auth` lock
 * - Authorized **Principal** / **Device** accounts & enrolled credentials with `AlertDialog` revocation
 * - Active sessions list & direct session scope/evict controls
 * - **Pairing invitation** Dialog (desktop) / Sheet (mobile) with Owner/Operator/Viewer presets
 * - Cross-platform Add **Host** / Pair **Device** panel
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

  // Access policy draft state.
  const accessPolicy = signal<AccessPolicyDto | null>(null);
  const policyModeDraft = signal<"open" | "protected">("open");
  const relayRequiresAuthDraft = signal(false);
  const policySaving = signal(false);

  // Accounts & invitations.
  const accounts = signal<AccessAccountDto[]>([]);
  const invitations = signal<AccessInvitationSummaryDto[]>([]);
  const inviteOverlayOpen = signal(false);

  // Direct session scope / evict controls.
  const sessionIdDraft = signal("");
  const scopeProjectsDraft = signal("");
  const scopeWorkspacesDraft = signal("");
  const scopePathsDraft = signal("");
  const sessionBusy = signal(false);
  const sessionError = signal<string | null>(null);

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
    if (props.client) {
      return fn(props.client);
    }
    const host = activeHost();
    if (!host) {
      throw new Error(t("devices.noConnectedHost"));
    }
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

  cleanup(() => {
    disposed = true;
    loadSeq += 1;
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
        const [relay, status, accRes, invRes] = await Promise.all([
          client.getRelayStatus(),
          client.accessStatusGet(),
          client.accessAccountsList(false),
          client
            .accessInvitationList()
            .catch(() => ({ invitations: [] as AccessInvitationSummaryDto[] })),
        ]);
        return { relay, status, accRes, invRes };
      });
      if (!loaded || disposed || seq !== loadSeq) return;
      const { relay, status, accRes, invRes } = loaded;

      relayStatus.set(relay);
      relayEnabledDraft.set(relay.enabled);
      relayEndpointDraft.set(relay.endpoint);
      relayUseTlsDraft.set(relay.useTls);
      relayPublicUseTlsDraft.set(relay.publicUseTls);

      accessPolicy.set(status.policy);
      policyModeDraft.set(status.policy.mode === "protected" ? "protected" : "open");
      relayRequiresAuthDraft.set(status.policy.relayRequiresAuth);

      accounts.set(accRes.accounts);
      invitations.set(invRes.invitations.length > 0 ? invRes.invitations : (accRes.invitations ?? []));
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
      });
    }
  });

  const handleSaveRelay = async () => {
    if (!hasClientSource() || relaySaving()) return;
    const enabled = relayEnabledDraft();
    const endpoint = relayEndpointDraft().trim();
    if (enabled && !endpoint) {
      relayFormError.set(t("devices.relay.endpointRequired"));
      return;
    }
    relaySaving.set(true);
    relayFormError.set(null);
    noticeMsg.set(null);
    errorMsg.set(null);
    try {
      const updated = await withClient((client) =>
        client.updateRelayConfig({
          enabled,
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
      noticeMsg.set(t("devices.relay.savedNotice"));
    } catch (err) {
      if (disposed) return;
      const rejection = classifySecurityRejection(err);
      if (rejection) {
        securityRejection.set(rejection);
      } else {
        relayFormError.set(redactSecretsInMessage(err instanceof Error ? err.message : String(err)));
      }
    } finally {
      if (!disposed) relaySaving.set(false);
    }
  };

  const handleCopyRelayUrl = async (url: string) => {
    const ok = await pairingClient().copyText(url);
    relayCopied.set(ok);
  };

  const handleApplyPolicy = async () => {
    if (!hasClientSource() || policySaving()) return;
    policySaving.set(true);
    noticeMsg.set(null);
    errorMsg.set(null);
    try {
      const lockedOn = Boolean(accessPolicy()?.relayRequiresAuth);
      const nextRelayAuth = lockedOn || policyModeDraft() === "protected" ? true : relayRequiresAuthDraft();
      const result = await withClient((client) =>
        client.accessPolicySet({
          mode: policyModeDraft(),
          relayRequiresAuth: nextRelayAuth,
        }),
      );
      if (!result || disposed) return;
      accessPolicy.set(result.policy);
      policyModeDraft.set(result.policy.mode === "protected" ? "protected" : "open");
      relayRequiresAuthDraft.set(result.policy.relayRequiresAuth);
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

  const handleRevokeAccount = async (acc: AccessAccountDto) => {
    if (!hasClientSource()) return;
    const confirm = await AlertDialog.show({
      title: t("devices.accounts.revokeAccountTitle"),
      description: t("devices.accounts.revokeAccountBody", {
        label: acc.label,
        id: acc.id,
      }),
      actions: [
        { id: "cancel", label: t("devices.cancel"), role: "cancel" },
        { id: "revoke", label: t("devices.accounts.revokeAccount"), role: "destructive" },
      ],
    });
    if (confirm.action !== "revoke" || disposed) return;
    errorMsg.set(null);
    noticeMsg.set(null);
    try {
      await withClient((client) => client.accessAccountRevoke(acc.id));
      if (disposed) return;
      noticeMsg.set(t("devices.accounts.revokedAccountNotice", { id: acc.id }));
      await refreshAll();
    } catch (err) {
      if (!disposed) surfaceError(err);
    }
  };

  const handleRevokeCredential = async (cred: AccessCredentialDto) => {
    if (!hasClientSource()) return;
    const confirm = await AlertDialog.show({
      title: t("devices.accounts.revokeCredentialTitle"),
      description: t("devices.accounts.revokeCredentialBody", {
        label: cred.label,
        id: cred.id,
      }),
      actions: [
        { id: "cancel", label: t("devices.cancel"), role: "cancel" },
        { id: "revoke", label: t("devices.accounts.revokeCredential"), role: "destructive" },
      ],
    });
    if (confirm.action !== "revoke" || disposed) return;
    errorMsg.set(null);
    noticeMsg.set(null);
    try {
      await withClient((client) => client.accessCredentialRevoke(cred.id));
      if (disposed) return;
      noticeMsg.set(t("devices.accounts.revokedCredentialNotice", { id: cred.id }));
      await refreshAll();
    } catch (err) {
      if (!disposed) surfaceError(err);
    }
  };

  const handleEvictAccountSessions = async (acc: AccessAccountDto) => {
    if (!hasClientSource()) return;
    const confirm = await AlertDialog.show({
      title: t("devices.accounts.evictAccountTitle"),
      description: t("devices.accounts.evictAccountBody", {
        label: acc.label,
        id: acc.id,
      }),
      actions: [
        { id: "cancel", label: t("devices.cancel"), role: "cancel" },
        { id: "evict", label: t("devices.accounts.evictAccountSessions"), role: "destructive" },
      ],
    });
    if (confirm.action !== "evict" || disposed) return;
    errorMsg.set(null);
    noticeMsg.set(null);
    try {
      const res = await withClient((client) => client.accessSessionEvict({ accountId: acc.id }));
      if (!res || disposed) return;
      noticeMsg.set(t("devices.accounts.evictedSessionsNotice", { count: String(res.evicted) }));
      await refreshAll();
    } catch (err) {
      if (!disposed) surfaceError(err);
    }
  };

  const handleEvictSingleSession = async (sessionId: string) => {
    const targetId = sessionId.trim();
    if (!hasClientSource()) return;
    if (!targetId) {
      sessionError.set(t("devices.sessions.sessionIdRequired"));
      return;
    }
    const confirm = await AlertDialog.show({
      title: t("devices.sessions.evictTitle"),
      description: t("devices.sessions.evictBody", { id: targetId }),
      actions: [
        { id: "cancel", label: t("devices.cancel"), role: "cancel" },
        { id: "evict", label: t("devices.sessions.evictAction"), role: "destructive" },
      ],
    });
    if (confirm.action !== "evict" || disposed) return;
    sessionBusy.set(true);
    sessionError.set(null);
    noticeMsg.set(null);
    try {
      const res = await withClient((client) => client.accessSessionEvict({ sessionId: targetId }));
      if (!res || disposed) return;
      noticeMsg.set(
        t("devices.sessions.evictedNotice", {
          id: targetId,
          count: String(res.evicted),
        }),
      );
      await refreshAll();
    } catch (err) {
      if (!disposed) {
        sessionError.set(redactSecretsInMessage(err instanceof Error ? err.message : String(err)));
      }
    } finally {
      if (!disposed) sessionBusy.set(false);
    }
  };

  const handleSetSessionScope = async (clear: boolean) => {
    const targetId = sessionIdDraft().trim();
    if (!hasClientSource() || sessionBusy()) return;
    if (!targetId) {
      sessionError.set(t("devices.sessions.sessionIdRequired"));
      return;
    }
    sessionBusy.set(true);
    sessionError.set(null);
    noticeMsg.set(null);
    try {
      const res = await withClient((client) =>
        client.accessSessionSetScope(
          clear
            ? { sessionId: targetId, clear: true }
            : {
                sessionId: targetId,
                projectIds: parseCsvList(scopeProjectsDraft()),
                workspaceIds: parseCsvList(scopeWorkspacesDraft()),
                pathPrefixes: parseCsvList(scopePathsDraft()),
              },
        ),
      );
      if (!res || disposed) return;
      if (!res.updated) {
        sessionError.set(t("devices.sessions.scopeNotFound", { id: targetId }));
      } else {
        noticeMsg.set(
          clear
            ? t("devices.sessions.scopeCleared", { id: targetId })
            : t("devices.sessions.scopeUpdated", { id: targetId }),
        );
      }
    } catch (err) {
      if (!disposed) {
        sessionError.set(redactSecretsInMessage(err instanceof Error ? err.message : String(err)));
      }
    } finally {
      if (!disposed) sessionBusy.set(false);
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
    errorMsg.set(null);
    noticeMsg.set(null);
    try {
      await withClient((client) => client.accessInvitationRevoke(inv.id));
      if (disposed) return;
      noticeMsg.set(t("devices.invitations.revokedNotice", { id: inv.id }));
      await refreshAll();
    } catch (err) {
      if (!disposed) surfaceError(err);
    }
  };

  const relayAuthLocked = () => Boolean(accessPolicy()?.relayRequiresAuth);

  return (
    <View testID="devices-governance-section" class="gap-4">
      <Surface variant="card" class="gap-4 p-4">
        <View class="flex-row flex-wrap items-start justify-between gap-3">
          <View class="min-w-0 flex-1 gap-1">
            <Text role="header" class="text-sm font-semibold text-foreground">
              {t("devices.heading")}
            </Text>
            <Text class="text-xs text-muted-foreground">{t("devices.desc")}</Text>
          </View>
          {() => {
            if (!hasClientSource()) return null;
            return (
              <View class="flex-row items-center gap-2">
                <Button
                  testID="devices-refresh-btn"
                  variant="outline"
                  size="sm"
                  loading={loading()}
                  onPress={() => void refreshAll()}
                >
                  {loading() ? t("devices.refreshing") : t("devices.refresh")}
                </Button>
                <Button
                  testID="devices-open-invite-overlay-btn"
                  variant="primary"
                  size="sm"
                  onPress={() => inviteOverlayOpen.set(true)}
                >
                  {t("devices.invitations.createButton")}
                </Button>
              </View>
            );
          }}
        </View>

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
            <Surface testID="devices-notice-banner" variant="muted" class="p-2.5">
              <View role="status" class="flex-row items-center gap-1.5">
                <Icon name="check-circle" size="sm" tone="success" />
                <Text class="text-xs text-foreground">{noticeMsg()}</Text>
              </View>
            </Surface>
          ) : null
        }

        {() =>
          errorMsg() ? (
            <Surface testID="devices-error-banner" variant="muted" class="border-destructive bg-destructive/10 p-2.5">
              <View role="alert" class="flex-row items-center gap-1.5">
                <Icon name="alert-circle" size="sm" tone="destructive" />
                <Text class="text-xs text-destructive">{errorMsg()}</Text>
              </View>
            </Surface>
          ) : null
        }

        {() => {
          if (!hasClientSource()) {
            return (
              <Surface variant="muted" class="p-3">
                <Text class="text-xs text-muted-foreground">{t("devices.noConnectedHost")}</Text>
              </Surface>
            );
          }

          return (
            <View class="gap-4">
              {() =>
                loading() && !relayStatus() && !accessPolicy() ? (
                  <View class="flex-row items-center gap-2 py-2">
                    <Spinner size="sm" />
                    <Text class="text-xs text-muted-foreground">{t("ui.loading")}</Text>
                  </View>
                ) : null
              }
              {/* --- 1. Opt-in Relay Configuration --- */}
              <View class="gap-3 rounded-(--radius) border border-border bg-muted/20 p-3">
                <View class="flex-row flex-wrap items-center justify-between gap-2">
                  <View class="gap-0.5">
                    <Text role="header" class="text-xs font-semibold text-foreground">
                      {t("devices.relay.heading")}
                    </Text>
                    <Text class="text-xs text-muted-foreground">{t("devices.relay.desc")}</Text>
                  </View>
                  {() => {
                    const meta = relayStateMeta(relayStatus()?.state ?? "disabled");
                    return (
                      <StatusPill testID="devices-relay-status-pill" size="sm" dot tone={meta.tone}>
                        {t(meta.labelKey)}
                      </StatusPill>
                    );
                  }}
                </View>

                <Switch
                  testID="devices-relay-enabled-switch"
                  size="sm"
                  checked={relayEnabledDraft()}
                  onChange={({ checked }) => {
                    relayEnabledDraft.set(checked);
                    relayFormError.set(null);
                  }}
                >
                  {t("devices.relay.enabledLabel")}
                </Switch>

                <Field
                  label={t("devices.relay.endpointLabel")}
                  error={relayFormError() ?? undefined}
                  loading={relaySaving()}
                  onSubmit={handleSaveRelay}
                >
                  <Input
                    testID="devices-relay-endpoint-input"
                    size="sm"
                    value={relayEndpointDraft()}
                    placeholder={t("devices.relay.endpointPlaceholder")}
                    onChange={({ value }) => {
                      relayEndpointDraft.set(value);
                      relayFormError.set(null);
                    }}
                  />
                </Field>

                <View class="gap-2">
                  <View class="gap-0.5">
                    <Switch
                      testID="devices-relay-use-tls-switch"
                      size="sm"
                      checked={relayUseTlsDraft()}
                      onChange={({ checked }) => relayUseTlsDraft.set(checked)}
                    >
                      {t("devices.relay.useTlsLabel")}
                    </Switch>
                    <Text class="text-xs text-muted-foreground">{t("devices.relay.useTlsDesc")}</Text>
                  </View>

                  <View class="gap-0.5">
                    <Switch
                      testID="devices-relay-public-use-tls-switch"
                      size="sm"
                      checked={relayPublicUseTlsDraft()}
                      onChange={({ checked }) => relayPublicUseTlsDraft.set(checked)}
                    >
                      {t("devices.relay.publicUseTlsLabel")}
                    </Switch>
                    <Text class="text-xs text-muted-foreground">
                      {t("devices.relay.publicUseTlsDesc")}
                    </Text>
                  </View>
                </View>

                {() => {
                  const err = relayStatus()?.lastError;
                  return err ? (
                    <Text class="text-xs text-destructive">{redactSecretsInMessage(err)}</Text>
                  ) : null;
                }}

                {() => {
                  const pairingUrl = relayStatus()?.pairingUrl;
                  return pairingUrl ? (
                    <View class="flex-row flex-wrap items-center justify-between gap-2 rounded-(--radius) border border-border bg-background px-2.5 py-2">
                      <View class="min-w-0 flex-1 gap-0.5">
                        <Text class="text-xs font-medium text-foreground">
                          {t("devices.relay.pairingUrlLabel")}
                        </Text>
                        <Text class="text-xs font-mono text-muted-foreground">{pairingUrl}</Text>
                      </View>
                      <Button
                        testID="devices-relay-copy-url-btn"
                        variant="outline"
                        size="sm"
                        onPress={() => void handleCopyRelayUrl(pairingUrl)}
                      >
                        {relayCopied() ? t("devices.copied") : t("devices.relay.copyPairingUrl")}
                      </Button>
                    </View>
                  ) : null;
                }}

                <View class="flex-row justify-end">
                  <Button
                    testID="devices-relay-save-btn"
                    variant="primary"
                    size="sm"
                    loading={relaySaving()}
                    disabled={relaySaving()}
                    onPress={() => void handleSaveRelay()}
                  >
                    {relaySaving() ? t("devices.relay.saving") : t("devices.relay.saveAction")}
                  </Button>
                </View>
              </View>

              <Separator />

              {/* --- 2. Access Policy & One-way relay_requires_auth Lock --- */}
              <View class="gap-3 rounded-(--radius) border border-border bg-muted/20 p-3">
                <Text role="header" class="text-xs font-semibold text-foreground">
                  {t("devices.policy.heading")}
                </Text>

                <View class="flex-row flex-wrap items-center gap-3">
                  <Text class="text-xs text-muted-foreground">{t("devices.policy.modeLabel")}</Text>
                  <ToggleGroup
                    testID="devices-policy-mode-group"
                    size="sm"
                    value={policyModeDraft()}
                    onChange={({ value }) => {
                      policyModeDraft.set(value === "protected" ? "protected" : "open");
                      if (value === "protected") {
                        relayRequiresAuthDraft.set(true);
                      }
                    }}
                  >
                    <Toggle value="open" testID="devices-policy-mode-open">
                      {t("devices.policy.modeOpenLabel")}
                    </Toggle>
                    <Toggle value="protected" testID="devices-policy-mode-protected">
                      {t("devices.policy.modeProtectedLabel")}
                    </Toggle>
                  </ToggleGroup>
                </View>

                <View class="gap-1">
                  <Switch
                    testID="devices-policy-relay-auth-switch"
                    size="sm"
                    checked={relayAuthLocked() || relayRequiresAuthDraft()}
                    disabled={relayAuthLocked()}
                    onChange={({ checked }) => {
                      if (!relayAuthLocked()) {
                        relayRequiresAuthDraft.set(checked);
                      }
                    }}
                  >
                    {t("devices.policy.relayRequiresAuthLabel")}
                  </Switch>
                  <Text testID="devices-policy-relay-auth-hint" class="text-xs text-muted-foreground">
                    {relayAuthLocked()
                      ? t("devices.policy.relayRequiresAuthLocked")
                      : t("devices.policy.relayRequiresAuthUnlocked")}
                  </Text>
                </View>

                <View class="flex-row justify-end">
                  <Button
                    testID="devices-policy-save-btn"
                    variant="outline"
                    size="sm"
                    loading={policySaving()}
                    disabled={policySaving()}
                    onPress={() => void handleApplyPolicy()}
                  >
                    {t("devices.policy.saveAction")}
                  </Button>
                </View>
              </View>

              <Separator />

              {/* --- 3. Authorized Principals & Device Credentials --- */}
              <View class="gap-2.5">
                <Text role="header" class="text-xs font-semibold text-foreground">
                  {t("devices.accounts.heading")}
                </Text>

                {() => {
                  const list = accounts();
                  if (list.length === 0) {
                    return (
                      <Text class="text-xs text-muted-foreground">
                        {t("devices.accounts.empty")}
                      </Text>
                    );
                  }
                  return list.map((acc) => (
                    <View
                      testID={`devices-account-row-${acc.id}`}
                      class="gap-2 rounded-(--radius) border border-border bg-muted/30 p-3"
                    >
                      <View class="flex-row flex-wrap items-center justify-between gap-2">
                        <View class="flex-row flex-wrap items-center gap-2">
                          <Text class="text-sm font-medium text-foreground">{acc.label}</Text>
                          <Text class="text-xs font-mono text-muted-foreground">{acc.id}</Text>
                          <Badge variant={acc.service ? "info" : "secondary"} size="sm">
                            {acc.service
                              ? t("devices.accounts.serviceBadge")
                              : t("devices.accounts.principalBadge")}
                          </Badge>
                        </View>
                        <View class="flex-row flex-wrap items-center gap-1.5">
                          <Button
                            testID={`devices-evict-account-${acc.id}`}
                            variant="outline"
                            size="sm"
                            onPress={() => void handleEvictAccountSessions(acc)}
                          >
                            {t("devices.accounts.evictAccountSessions")}
                          </Button>
                          <Button
                            testID={`devices-revoke-account-${acc.id}`}
                            variant="destructive"
                            size="sm"
                            onPress={() => void handleRevokeAccount(acc)}
                          >
                            {t("devices.accounts.revokeAccount")}
                          </Button>
                        </View>
                      </View>

                      <View class="flex-row flex-wrap gap-1">
                        {acc.permissions && acc.permissions.length > 0 ? (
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

                      <View class="gap-1.5 pt-1">
                        <Text class="text-xs font-medium text-muted-foreground">
                          {t("devices.accounts.credentialsHeading")}
                        </Text>
                        {acc.credentials && acc.credentials.length > 0 ? (
                          acc.credentials.map((cred) => (
                            <View class="flex-row flex-wrap items-center justify-between gap-2 rounded-(--radius) border border-border bg-background px-2.5 py-2">
                              <View class="min-w-0 flex-1 gap-0.5">
                                <View class="flex-row flex-wrap items-center gap-1.5">
                                  <Text class="text-xs font-medium text-foreground">
                                    {cred.label}
                                  </Text>
                                  <Badge variant="secondary" size="sm">
                                    {cred.clientType || cred.alg}
                                  </Badge>
                                </View>
                                <Text class="text-xs text-muted-foreground tabular-nums">
                                  {t("devices.accounts.lastUsed", { time: cred.lastUsedAt || "—" })}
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
                          ))
                        ) : (
                          <Text class="text-xs text-muted-foreground">
                            {t("devices.accounts.noCredentials")}
                          </Text>
                        )}
                      </View>
                    </View>
                  ));
                }}
              </View>

              <Separator />

              {/* --- 4. Active Sessions & Scope Controls --- */}
              <View class="gap-2.5">
                <Text role="header" class="text-xs font-semibold text-foreground">
                  {t("devices.sessions.heading")}
                </Text>

                {() => {
                  const sessions = props.activeSessions ?? [];
                  if (sessions.length === 0) {
                    return (
                      <Text class="text-xs text-muted-foreground">
                        {t("devices.sessions.empty")}
                      </Text>
                    );
                  }
                  return sessions.map((sess) => (
                    <View
                      testID={`devices-session-row-${sess.sessionId}`}
                      class="flex-row flex-wrap items-center justify-between gap-2 rounded-(--radius) border border-border bg-muted/30 px-3 py-2"
                    >
                      <View class="min-w-0 flex-1 gap-0.5">
                        <View class="flex-row flex-wrap items-center gap-2">
                          <Text class="text-xs font-mono font-medium text-foreground">
                            {sess.sessionId}
                          </Text>
                          <Badge variant="outline" size="sm">
                            {sess.accountId}
                          </Badge>
                        </View>
                        <Text class="text-xs text-muted-foreground">
                          {sess.scope
                            ? t("devices.sessions.scopeLabel", { scope: sess.scope })
                            : t("devices.sessions.noScope")}
                        </Text>
                      </View>
                      <Button
                        testID={`devices-evict-session-${sess.sessionId}`}
                        variant="destructive"
                        size="sm"
                        onPress={() => void handleEvictSingleSession(sess.sessionId)}
                      >
                        {t("devices.sessions.evictAction")}
                      </Button>
                    </View>
                  ));
                }}

                <View class="gap-2 rounded-(--radius) border border-border bg-muted/20 p-3">
                  <Field
                    label={t("devices.sessions.sessionIdLabel")}
                    error={sessionError() ?? undefined}
                    loading={sessionBusy()}
                  >
                    <Input
                      testID="devices-session-id-input"
                      size="sm"
                      value={sessionIdDraft()}
                      placeholder={t("devices.sessions.sessionIdPlaceholder")}
                      onChange={({ value }) => {
                        sessionIdDraft.set(value);
                        sessionError.set(null);
                      }}
                    />
                  </Field>
                  <View class="flex-row flex-wrap gap-2">
                    <View class="min-w-44 flex-1">
                      <Field label={t("devices.sessions.projectIdsLabel")}>
                        <Input
                          testID="devices-session-projects-input"
                          size="sm"
                          value={scopeProjectsDraft()}
                          onChange={({ value }) => scopeProjectsDraft.set(value)}
                        />
                      </Field>
                    </View>
                    <View class="min-w-44 flex-1">
                      <Field label={t("devices.sessions.workspaceIdsLabel")}>
                        <Input
                          testID="devices-session-workspaces-input"
                          size="sm"
                          value={scopeWorkspacesDraft()}
                          onChange={({ value }) => scopeWorkspacesDraft.set(value)}
                        />
                      </Field>
                    </View>
                    <View class="min-w-44 flex-1">
                      <Field label={t("devices.sessions.pathPrefixesLabel")}>
                        <Input
                          testID="devices-session-paths-input"
                          size="sm"
                          value={scopePathsDraft()}
                          onChange={({ value }) => scopePathsDraft.set(value)}
                        />
                      </Field>
                    </View>
                  </View>
                  <View class="flex-row flex-wrap justify-end gap-2">
                    <Button
                      testID="devices-session-clear-scope-btn"
                      variant="outline"
                      size="sm"
                      disabled={sessionBusy()}
                      onPress={() => void handleSetSessionScope(true)}
                    >
                      {t("devices.sessions.clearScope")}
                    </Button>
                    <Button
                      testID="devices-session-apply-scope-btn"
                      variant="outline"
                      size="sm"
                      disabled={sessionBusy()}
                      onPress={() => void handleSetSessionScope(false)}
                    >
                      {t("devices.sessions.applyScope")}
                    </Button>
                    <Button
                      testID="devices-session-evict-btn"
                      variant="destructive"
                      size="sm"
                      disabled={sessionBusy()}
                      onPress={() => void handleEvictSingleSession(sessionIdDraft())}
                    >
                      {t("devices.sessions.evictAction")}
                    </Button>
                  </View>
                </View>
              </View>

              <Separator />

              {/* --- 5. Active Pairing Invitations --- */}
              <View class="gap-2">
                <Text role="header" class="text-xs font-semibold text-foreground">
                  {t("devices.invitations.heading")}
                </Text>
                {() => {
                  const list = invitations();
                  if (list.length === 0) {
                    return (
                      <Text class="text-xs text-muted-foreground">
                        {t("devices.invitations.empty")}
                      </Text>
                    );
                  }
                  return list.map((inv) => (
                    <View
                      testID={`devices-invitation-row-${inv.id}`}
                      class="flex-row flex-wrap items-center justify-between gap-2 rounded-(--radius) border border-border bg-muted/30 px-3 py-2"
                    >
                      <View class="min-w-0 flex-1 gap-0.5">
                        <Text class="text-xs font-medium text-foreground">
                          {inv.targetKind === "existing_account"
                            ? t("devices.invitations.targetExisting", {
                                id: inv.targetAccountId ?? inv.id,
                              })
                            : t("devices.invitations.targetNew", {
                                label: inv.targetLabel ?? inv.id,
                              })}
                        </Text>
                        <Text class="text-xs text-muted-foreground tabular-nums">
                          {t("devices.invitations.expiresAt", { time: inv.expiresAt })}
                        </Text>
                      </View>
                      <Button
                        testID={`devices-revoke-invitation-${inv.id}`}
                        variant="destructive"
                        size="sm"
                        onPress={() => void handleRevokeInvitation(inv)}
                      >
                        {t("devices.invitations.revokeAction")}
                      </Button>
                    </View>
                  ));
                }}
              </View>
            </View>
          );
        }}
      </Surface>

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

      <AddHostPairingPanel
        client={pairingClient()}
        onPaired={async (hostId, label) => {
          await refreshDirectoryMirror().catch(() => {});
          await props.onHostPaired?.(hostId, label);
        }}
      />
    </View>
  );
}
