import { cleanup, effect, signal, Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import {
  HostRuntime,
  type McpServerAccessSnapshotDto,
  type McpServerApprovalCodeCreateResultDto,
  type McpServerApprovalDto,
  type McpServerCredentialDto,
  type McpServerStatusDto,
  type McpServerTokenCreateResultDto,
  type TunnelExposureDto,
  type TunnelProviderInfoDto,
} from "lyrel-native";
import { hostsMirror } from "../store/workspace_catalog_store";
import {
  Alert,
  AlertDialog,
  Button,
  currentDensity,
  Icon,
  SettingsCard,
  SettingsRow,
  SettingsSection,
  Spinner,
  StatusPill,
  Switch,
} from "../ui";
import {
  createHostExternalMcpClient,
  defaultCopyText,
  type ExternalMcpClient,
} from "./api";
import {
  resolveConnectAuthMode,
  validatePublicUrl,
  validateTokenLabel,
  type ConnectClientId,
} from "./connect_apps";
import { ConnectAppSheet } from "./ConnectAppSheet";
import {
  appendMcpPath,
  isMcpServerAccessSnapshotDto,
  isMcpServerStatusDto,
  isPlainRecord,
  isTunnelExposureDto,
  NONE_TUNNEL_VALUE,
  publicUrlErrorKey,
  safeErrorText,
  tokenLabelErrorKey,
} from "./dto_guards";
import { McpAuthGuardCard } from "./McpAuthGuardCard";
import { McpConnectGuidesSection } from "./McpConnectGuidesSection";
import { McpCredentialsCard } from "./McpCredentialsCard";
import { McpEndpointTunnelCard } from "./McpEndpointTunnelCard";
import { McpOauthApprovalsCard } from "./McpOauthApprovalsCard";
import { McpTokenCreateCard, McpTokenCreateDialog } from "./McpTokenCreateDialog";
import {
  expandMcpServerPreset,
  normalizePermissions,
  type DaemonPermission,
} from "./permissions";

/** Props for [`ExternalMcpSettingsSection`]. */
export interface ExternalMcpSettingsSectionProps {
  /** Optional explicit host ID selected in Settings. When set and offline, never falls back to another host. */
  hostId?: string | null;
  /** Optional explicit client (defaults to connected Host in `hostsMirror()`). */
  client?: ExternalMcpClient;
  /** Optional clipboard writer override for headless tests. */
  copyText?: (text: string) => Promise<boolean>;
  /** Optional reduced-motion override forwarded to modal overlays. */
  reducedMotion?: boolean;
}

/**
 * External MCP Server settings & client connect guides surface mounted inside Settings.
 */
export function ExternalMcpSettingsSection(
  props: ExternalMcpSettingsSectionProps,
): JSX.Element {
  const loading = signal(false);
  const noticeMsg = signal<string | null>(null);
  const errorMsg = signal<string | null>(null);
  const copiedKey = signal<string | null>(null);

  const status = signal<McpServerStatusDto | null>(null);
  const access = signal<McpServerAccessSnapshotDto>({
    credentials: [],
    approvals: [],
    subscriptionId: null,
  });
  const providers = signal<TunnelProviderInfoDto[]>([]);
  const exposures = signal<TunnelExposureDto[]>([]);
  const configBusy = signal(false);
  const authGuardError = signal<string | null>(null);
  const tunnelRetrying = signal(false);

  const publicUrlDraft = signal("");
  const publicUrlError = signal<string | null>(null);
  const publicUrlSaving = signal(false);
  const publicUrlExpanded = signal(false);

  const tokenLabelDraft = signal("");
  const tokenPermissions = signal<DaemonPermission[]>(expandMcpServerPreset("read"));
  const tokenFormError = signal<string | null>(null);
  const tokenCreating = signal(false);
  const revealedToken = signal<McpServerTokenCreateResultDto | null>(null);

  const approvalCodePermissions = signal<DaemonPermission[]>(expandMcpServerPreset("read"));
  const approvalCodeError = signal<string | null>(null);
  const approvalCodeCreating = signal(false);
  const generatedApprovalCode = signal<McpServerApprovalCodeCreateResultDto | null>(null);

  const approvalSelections = signal<Record<string, DaemonPermission[]>>({});
  const approvalBusyId = signal<string | null>(null);

  const activeGuideClient = signal<ConnectClientId>("claude-code");
  const connectSheetOpen = signal(false);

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
  const isMobile = () => currentDensity().family === "mobile";

  const currentFeatures = () => {
    if (props.client) return props.client.serverFeatures;
    return activeHost()?.serverFeatures ?? null;
  };
  const mcpSupported = () => {
    const features = currentFeatures();
    if (!features) return true;
    return Boolean(features.mcpServer);
  };
  const oauthSupported = () => {
    const features = currentFeatures();
    if (!features) return true;
    return Boolean(features.mcpServerOauth);
  };
  const tunnelsSupported = () => {
    const features = currentFeatures();
    if (!features) return true;
    return Boolean(features.tunnelProviders);
  };

  const withClient = async <T,>(
    fn: (client: ExternalMcpClient) => Promise<T>,
  ): Promise<T | null> => {
    if (props.client) return fn(props.client);
    const host = activeHost();
    if (!host) return null;
    let handle: { client: ExternalMcpClient; dispose: () => void };
    try {
      handle = createHostExternalMcpClient(host.hostId);
    } catch {
      return null;
    }
    try {
      return await fn(handle.client);
    } finally {
      handle.dispose();
    }
  };

  const copyWithFeedback = async (key: string, value: string) => {
    const writer = props.copyText ?? defaultCopyText;
    try {
      const ok = await writer(value);
      copiedKey.set(ok ? key : `fail:${key}`);
    } catch {
      copiedKey.set(`fail:${key}`);
    }
  };

  const applyStatusSnapshot = (next: McpServerStatusDto) => {
    status.set(next);
    publicUrlDraft.set(next.publicUrl ?? "");
    publicUrlError.set(null);
  };

  const permissionsForApproval = (approvalId: string): DaemonPermission[] => {
    const existing = approvalSelections()[approvalId];
    return existing ? existing : expandMcpServerPreset("read");
  };

  const setApprovalPermissions = (approvalId: string, next: DaemonPermission[]) => {
    approvalSelections.update((prev) => ({
      ...prev,
      [approvalId]: normalizePermissions(next),
    }));
  };

  let loadSeq = 0;
  let disposed = false;
  let runtimeEventStop: (() => void) | null = null;
  let subscribedHostId: string | null = null;

  const stopEventListener = () => {
    if (runtimeEventStop) {
      runtimeEventStop();
      runtimeEventStop = null;
    }
    subscribedHostId = null;
  };

  cleanup(() => {
    disposed = true;
    loadSeq += 1;
    stopEventListener();
    revealedToken.set(null);
    generatedApprovalCode.set(null);
  });

  const refreshAll = async () => {
    if (!hasClientSource() || !mcpSupported()) return;
    const seq = ++loadSeq;
    loading.set(true);
    errorMsg.set(null);
    try {
      const loaded = await withClient(async (client) => {
        const [st, acc] = await Promise.all([
          client.mcpServerGetStatus(true),
          client.mcpServerListAccess(true),
        ]);
        let provList: TunnelProviderInfoDto[] = [];
        let expList: TunnelExposureDto[] = [];
        if (client.serverFeatures.tunnelProviders) {
          const [pRes, eRes] = await Promise.all([
            client.tunnelListProviders().catch(() => [] as TunnelProviderInfoDto[]),
            client.tunnelListExposures(true).catch(() => [] as TunnelExposureDto[]),
          ]);
          provList = pRes;
          expList = eRes;
        }
        return { st, acc, provList, expList };
      });
      if (!loaded || disposed || seq !== loadSeq) return;
      applyStatusSnapshot(loaded.st);
      access.set(loaded.acc);
      providers.set(loaded.provList);
      exposures.set(loaded.expList);
    } catch (err) {
      if (disposed || seq !== loadSeq) return;
      errorMsg.set(safeErrorText(err));
    } finally {
      if (!disposed && seq === loadSeq) {
        loading.set(false);
      }
    }
  };

  const ensureEventListener = (hostId: string) => {
    if (props.client || subscribedHostId === hostId) return;
    stopEventListener();
    subscribedHostId = hostId;
    void HostRuntime.onEvent((evt) => {
      if (disposed || evt.hostId !== hostId || !evt.detail) return;
      try {
        const parsed: unknown = JSON.parse(evt.detail);
        if (!isPlainRecord(parsed)) return;
        if (evt.kind === "mcpServerStatusChanged" && isMcpServerStatusDto(parsed.status)) {
          applyStatusSnapshot(parsed.status);
        } else if (
          evt.kind === "mcpServerAccessChanged" &&
          isMcpServerAccessSnapshotDto(parsed)
        ) {
          access.set(parsed);
        } else if (evt.kind === "tunnelExposureChanged" && isTunnelExposureDto(parsed.exposure)) {
          const nextExp = parsed.exposure;
          exposures.update((list) => {
            const idx = list.findIndex((item) => item.id === nextExp.id);
            if (idx === -1) return [...list, nextExp];
            const copy = [...list];
            copy[idx] = nextExp;
            return copy;
          });
        }
      } catch {
        // Ignore malformed event payloads.
      }
    })
      .then((stop) => {
        if (disposed || subscribedHostId !== hostId) {
          stop();
        } else {
          runtimeEventStop = stop;
        }
      })
      .catch(() => {
        subscribedHostId = null;
      });
  };

  effect(() => {
    const hasExplicitClient = Boolean(props.client);
    const host = activeHost();
    if (hasExplicitClient || host) {
      if (host && !hasExplicitClient) {
        ensureEventListener(host.hostId);
      }
      queueMicrotask(() => {
        if (!disposed) void refreshAll();
      });
    } else {
      stopEventListener();
      queueMicrotask(() => {
        if (disposed) return;
        status.set(null);
        access.set({ credentials: [], approvals: [], subscriptionId: null });
        providers.set([]);
        exposures.set([]);
      });
    }
  });

  const handleToggleEnabled = async (enabled: boolean) => {
    if (configBusy() || !hasClientSource()) return;
    configBusy.set(true);
    noticeMsg.set(null);
    errorMsg.set(null);
    authGuardError.set(null);
    try {
      const updated = await withClient((client) => client.mcpServerConfigure({ enabled }));
      if (!updated || disposed) return;
      applyStatusSnapshot(updated);
      noticeMsg.set(t("mcpServer.auth.saveNotice"));
    } catch (err) {
      if (!disposed) errorMsg.set(safeErrorText(err));
    } finally {
      if (!disposed) configBusy.set(false);
    }
  };

  const handleToggleAuth = async (kind: "bearerTokens" | "oauth", checked: boolean) => {
    const current = status();
    if (!current || configBusy() || !hasClientSource()) return;
    if (kind === "oauth" && !oauthSupported()) return;

    const nextBearer = kind === "bearerTokens" ? checked : current.auth.bearerTokens;
    const nextOauth = kind === "oauth" ? checked : current.auth.oauth;
    const hasTunnel = Boolean(current.tunnel?.providerId);

    if (hasTunnel && !nextBearer && !nextOauth) {
      authGuardError.set(t("mcpServer.auth.tunnelGuardError"));
      return;
    }

    configBusy.set(true);
    authGuardError.set(null);
    noticeMsg.set(null);
    errorMsg.set(null);
    try {
      const updated = await withClient((client) =>
        client.mcpServerConfigure({
          auth: kind === "bearerTokens" ? { bearerTokens: checked } : { oauth: checked },
        }),
      );
      if (!updated || disposed) return;
      applyStatusSnapshot(updated);
      noticeMsg.set(t("mcpServer.auth.saveNotice"));
    } catch (err) {
      if (!disposed) errorMsg.set(safeErrorText(err));
    } finally {
      if (!disposed) configBusy.set(false);
    }
  };

  const handleSelectTunnel = async (value: string | null) => {
    const current = status();
    if (!current || configBusy() || !hasClientSource()) return;
    const clearing = !value || value === NONE_TUNNEL_VALUE;
    if (!clearing && !current.auth.bearerTokens && !current.auth.oauth) {
      authGuardError.set(t("mcpServer.auth.tunnelGuardError"));
      return;
    }
    if (clearing && !current.tunnel?.providerId) return;
    if (!clearing && current.tunnel?.providerId === value) return;

    configBusy.set(true);
    authGuardError.set(null);
    noticeMsg.set(null);
    errorMsg.set(null);
    try {
      const updated = await withClient((client) =>
        client.mcpServerConfigure(
          clearing ? { clearTunnelProviderId: true } : { tunnelProviderId: value },
        ),
      );
      if (!updated || disposed) return;
      applyStatusSnapshot(updated);
      noticeMsg.set(t("mcpServer.auth.saveNotice"));
    } catch (err) {
      if (!disposed) errorMsg.set(safeErrorText(err));
    } finally {
      if (!disposed) configBusy.set(false);
    }
  };

  const handleRetryTunnel = async () => {
    const providerId = status()?.tunnel?.providerId;
    if (!providerId || tunnelRetrying() || !hasClientSource()) return;
    tunnelRetrying.set(true);
    errorMsg.set(null);
    noticeMsg.set(null);
    try {
      const updated = await withClient((client) =>
        client.mcpServerConfigure({ tunnelProviderId: providerId }),
      );
      if (!updated || disposed) return;
      applyStatusSnapshot(updated);
      noticeMsg.set(t("mcpServer.auth.saveNotice"));
    } catch (err) {
      if (!disposed) errorMsg.set(safeErrorText(err));
    } finally {
      if (!disposed) tunnelRetrying.set(false);
    }
  };

  const handleSavePublicUrl = async () => {
    if (publicUrlSaving() || !hasClientSource()) return;
    const validation = validatePublicUrl(publicUrlDraft());
    if (!validation.ok) {
      publicUrlError.set(t(publicUrlErrorKey(validation.reason)));
      return;
    }
    publicUrlSaving.set(true);
    publicUrlError.set(null);
    noticeMsg.set(null);
    errorMsg.set(null);
    try {
      const updated = await withClient((client) =>
        client.mcpServerConfigure({ publicUrl: validation.normalized }),
      );
      if (!updated || disposed) return;
      applyStatusSnapshot(updated);
      noticeMsg.set(t("mcpServer.auth.saveNotice"));
    } catch (err) {
      if (!disposed) publicUrlError.set(safeErrorText(err));
    } finally {
      if (!disposed) publicUrlSaving.set(false);
    }
  };

  const handleClearPublicUrl = async () => {
    if (publicUrlSaving() || !hasClientSource()) return;
    publicUrlSaving.set(true);
    publicUrlError.set(null);
    noticeMsg.set(null);
    errorMsg.set(null);
    try {
      const updated = await withClient((client) =>
        client.mcpServerConfigure({ clearPublicUrl: true }),
      );
      if (!updated || disposed) return;
      applyStatusSnapshot(updated);
      noticeMsg.set(t("mcpServer.publicUrl.clearedNotice"));
    } catch (err) {
      if (!disposed) publicUrlError.set(safeErrorText(err));
    } finally {
      if (!disposed) publicUrlSaving.set(false);
    }
  };

  const handleCreateToken = async () => {
    if (tokenCreating() || !hasClientSource()) return;
    const labelCheck = validateTokenLabel(tokenLabelDraft());
    if (!labelCheck.ok) {
      tokenFormError.set(t(tokenLabelErrorKey(labelCheck.reason)));
      return;
    }
    const explicitPerms = normalizePermissions(tokenPermissions());
    if (explicitPerms.length === 0) {
      tokenFormError.set(t("mcpServer.permissions.noneSelected"));
      return;
    }

    tokenCreating.set(true);
    tokenFormError.set(null);
    noticeMsg.set(null);
    errorMsg.set(null);
    try {
      const created = await withClient((client) =>
        client.mcpServerCreateToken({
          label: labelCheck.value,
          permissions: explicitPerms,
        }),
      );
      if (!created || disposed) return;
      tokenLabelDraft.set("");
      revealedToken.set(created);
      noticeMsg.set(t("mcpServer.tokens.createdNotice", { label: created.credential.label }));
      await refreshAll();
    } catch (err) {
      if (!disposed) tokenFormError.set(safeErrorText(err));
    } finally {
      if (!disposed) tokenCreating.set(false);
    }
  };

  const closeRevealDialog = () => {
    revealedToken.set(null);
    if (copiedKey() === "revealed-token") {
      copiedKey.set(null);
    }
  };

  const handleDecideApproval = async (
    approval: McpServerApprovalDto,
    decision: "approve" | "deny",
  ) => {
    if (approvalBusyId() || !hasClientSource()) return;
    const explicitPerms =
      decision === "approve" ? normalizePermissions(permissionsForApproval(approval.id)) : undefined;
    if (decision === "approve" && (!explicitPerms || explicitPerms.length === 0)) {
      errorMsg.set(t("mcpServer.permissions.noneSelected"));
      return;
    }

    approvalBusyId.set(approval.id);
    errorMsg.set(null);
    noticeMsg.set(null);
    try {
      await withClient((client) =>
        client.mcpServerDecideApproval(
          decision === "approve"
            ? { approvalId: approval.id, decision: "approve", permissions: explicitPerms }
            : { approvalId: approval.id, decision: "deny" },
        ),
      );
      if (disposed) return;
      noticeMsg.set(
        decision === "approve"
          ? t("mcpServer.approvals.approvedNotice", { id: approval.id })
          : t("mcpServer.approvals.deniedNotice", { id: approval.id }),
      );
      approvalSelections.update((prev) => {
        const next = { ...prev };
        delete next[approval.id];
        return next;
      });
      await refreshAll();
    } catch (err) {
      if (!disposed) errorMsg.set(safeErrorText(err));
    } finally {
      if (!disposed) approvalBusyId.set(null);
    }
  };

  const handleCreateApprovalCode = async () => {
    if (approvalCodeCreating() || !hasClientSource()) return;
    const explicitPerms = normalizePermissions(approvalCodePermissions());
    if (explicitPerms.length === 0) {
      approvalCodeError.set(t("mcpServer.permissions.noneSelected"));
      return;
    }
    approvalCodeCreating.set(true);
    approvalCodeError.set(null);
    errorMsg.set(null);
    try {
      const created = await withClient((client) =>
        client.mcpServerCreateApprovalCode(explicitPerms),
      );
      if (!created || disposed) return;
      generatedApprovalCode.set(created);
    } catch (err) {
      if (!disposed) approvalCodeError.set(safeErrorText(err));
    } finally {
      if (!disposed) approvalCodeCreating.set(false);
    }
  };

  const dismissApprovalCode = () => {
    generatedApprovalCode.set(null);
    if (copiedKey() === "approval-code") {
      copiedKey.set(null);
    }
  };

  const handleRevokeCredential = async (cred: McpServerCredentialDto) => {
    if (!hasClientSource()) return;
    const result = await AlertDialog.show({
      title: t("mcpServer.credentials.revokeTitle"),
      description: t("mcpServer.credentials.revokeBody", {
        label: cred.label,
        id: cred.id,
      }),
      actions: [
        { id: "cancel", label: t("mcpServer.cancel"), role: "cancel" },
        { id: "revoke", label: t("mcpServer.credentials.revokeAction"), role: "destructive" },
      ],
    });
    if (result.action !== "revoke" || disposed) return;
    errorMsg.set(null);
    noticeMsg.set(null);
    try {
      await withClient((client) => client.mcpServerRevokeCredential(cred.id));
      if (disposed) return;
      noticeMsg.set(t("mcpServer.credentials.revokedNotice", { id: cred.id }));
      await refreshAll();
    } catch (err) {
      if (!disposed) errorMsg.set(safeErrorText(err));
    }
  };

  const guideEndpointUrl = (): string | null => {
    const st = status();
    if (!st) return null;
    if (st.publicUrl) return appendMcpPath(st.publicUrl);
    if (st.tunnel?.url) return appendMcpPath(st.tunnel.url);
    if (st.mcpUrls.length > 0) return st.mcpUrls[0];
    return null;
  };

  return (
    <View testID="external-mcp-settings-section" class="gap-6">
      <View class="flex-row flex-wrap items-start justify-between gap-3">
        <View class="min-w-0 flex-1 gap-1">
          <View class="flex-row flex-wrap items-center gap-2">
            <Text role="header" class="text-sm font-semibold text-foreground">
              {t("mcpServer.heading")}
            </Text>
            {() => {
              const st = status();
              if (!st) return null;
              return (
                <StatusPill
                  testID="mcp-server-status-pill"
                  size="sm"
                  dot
                  tone={st.enabled ? "success" : "muted"}
                >
                  {st.enabled ? t("mcpServer.statusEnabled") : t("mcpServer.statusDisabled")}
                </StatusPill>
              );
            }}
          </View>
          <Text class="text-xs text-muted-foreground">{t("mcpServer.desc")}</Text>
        </View>
        {() =>
          hasClientSource() && mcpSupported() ? (
            <Button
              testID="mcp-refresh-btn"
              variant="outline"
              size="sm"
              loading={loading()}
              onPress={() => void refreshAll()}
            >
              <Icon name="rotate-cw" size="sm" tone="muted-foreground" />
              <Text class="text-xs font-medium text-foreground">
                {loading() ? t("mcpServer.refreshing") : t("mcpServer.refresh")}
              </Text>
            </Button>
          ) : null
        }
      </View>

      {() =>
        noticeMsg() ? (
          <Alert testID="mcp-notice-banner" variant="success">
            {noticeMsg()}
          </Alert>
        ) : null
      }

      {() =>
        errorMsg() ? (
          <Alert testID="mcp-error-banner" variant="error">
            {errorMsg()}
          </Alert>
        ) : null
      }

      {() => {
        if (!hasClientSource()) {
          return (
            <SettingsCard>
              <View class="px-4 py-3.5">
                <Text class="text-xs text-muted-foreground">
                  {t("mcpServer.noConnectedHost")}
                </Text>
              </View>
            </SettingsCard>
          );
        }

        if (!mcpSupported()) {
          return (
            <SettingsCard testID="mcp-unsupported-banner">
              <View class="px-4 py-3.5">
                <Text class="text-xs text-muted-foreground">
                  {t("mcpServer.unsupportedHost")}
                </Text>
              </View>
            </SettingsCard>
          );
        }

        const st = status();
        if (!st && loading()) {
          return (
            <View class="flex-row items-center gap-2 py-2">
              <Spinner size="sm" />
              <Text class="text-xs text-muted-foreground">{t("ui.loading")}</Text>
            </View>
          );
        }
        if (!st) return null;

        const guideUrl = guideEndpointUrl();
        const guideMode = resolveConnectAuthMode(st.auth.bearerTokens, st.auth.oauth);

        return (
          <View class="gap-6">
            <SettingsSection title={t("mcpServer.server.section")}>
              <SettingsCard>
                <SettingsRow
                  leading={<Icon name="server" size="sm" tone="muted-foreground" />}
                  label={t("mcpServer.enabledLabel")}
                  hint={t("mcpServer.enabledDesc")}
                  control={
                    <Switch
                      testID="mcp-enabled-switch"
                      size="sm"
                      checked={st.enabled}
                      disabled={configBusy()}
                      accessibilityLabel={t("mcpServer.enabledLabel")}
                      onChange={({ checked }) => void handleToggleEnabled(checked)}
                    />
                  }
                />
              </SettingsCard>
            </SettingsSection>

            <McpEndpointTunnelCard
              status={st}
              providers={providers()}
              loading={loading()}
              tunnelsSupported={tunnelsSupported()}
              configBusy={configBusy()}
              tunnelRetrying={tunnelRetrying()}
              copiedKey={copiedKey()}
              publicUrlDraft={publicUrlDraft()}
              publicUrlError={publicUrlError()}
              publicUrlSaving={publicUrlSaving()}
              publicUrlExpanded={publicUrlExpanded()}
              onCopy={(key, val) => void copyWithFeedback(key, val)}
              onRefresh={() => void refreshAll()}
              onSelectTunnel={(val) => void handleSelectTunnel(val)}
              onRetryTunnel={() => void handleRetryTunnel()}
              onExpandPublicUrl={() => publicUrlExpanded.set(true)}
              onPublicUrlDraftChange={(val) => {
                publicUrlDraft.set(val);
                publicUrlError.set(null);
              }}
              onSavePublicUrl={() => void handleSavePublicUrl()}
              onClearPublicUrl={() => void handleClearPublicUrl()}
            />

            <McpAuthGuardCard
              status={st}
              oauthSupported={oauthSupported()}
              configBusy={configBusy()}
              authGuardError={authGuardError()}
              onToggleAuth={(kind, checked) => void handleToggleAuth(kind, checked)}
            />

            <McpTokenCreateCard
              tokenLabelDraft={tokenLabelDraft()}
              tokenPermissions={tokenPermissions()}
              tokenFormError={tokenFormError()}
              tokenCreating={tokenCreating()}
              onLabelChange={(value) => {
                tokenLabelDraft.set(value);
                tokenFormError.set(null);
              }}
              onPermissionsChange={(next) => {
                tokenPermissions.set(next);
                tokenFormError.set(null);
              }}
              onCreateToken={() => void handleCreateToken()}
            />

            <McpOauthApprovalsCard
              approvals={access().approvals}
              approvalBusyId={approvalBusyId()}
              getApprovalPermissions={permissionsForApproval}
              setApprovalPermissions={setApprovalPermissions}
              onDecideApproval={(approval, decision) => void handleDecideApproval(approval, decision)}
              approvalCodePermissions={approvalCodePermissions()}
              approvalCodeError={approvalCodeError()}
              approvalCodeCreating={approvalCodeCreating()}
              generatedApprovalCode={generatedApprovalCode()}
              copiedKey={copiedKey()}
              onApprovalCodePermissionsChange={(next) => {
                approvalCodePermissions.set(next);
                approvalCodeError.set(null);
              }}
              onCreateApprovalCode={() => void handleCreateApprovalCode()}
              onCopy={(key, val) => void copyWithFeedback(key, val)}
              onDismissApprovalCode={dismissApprovalCode}
            />

            <McpCredentialsCard
              credentials={access().credentials}
              onRevokeCredential={(cred) => void handleRevokeCredential(cred)}
            />

            <McpConnectGuidesSection
              guideUrl={guideUrl}
              guideMode={guideMode}
              activeGuideClient={activeGuideClient()}
              copiedKey={copiedKey()}
              onActiveClientChange={(cid) => activeGuideClient.set(cid)}
              onOpenConnectSheet={() => connectSheetOpen.set(true)}
              onCopy={(key, val) => void copyWithFeedback(key, val)}
            />

            <ConnectAppSheet
              open={connectSheetOpen() && Boolean(guideUrl)}
              url={guideUrl ?? ""}
              publicUrl={st.publicUrl ?? st.tunnel?.url ?? null}
              bearerTokens={st.auth.bearerTokens}
              oauth={st.auth.oauth}
              oauthSupported={oauthSupported()}
              copyText={async (text) => {
                await copyWithFeedback("connect-sheet", text);
              }}
              onOpenChange={(open) => connectSheetOpen.set(open)}
              reducedMotion={props.reducedMotion}
            />
          </View>
        );
      }}

      <McpTokenCreateDialog
        isMobile={isMobile()}
        revealedToken={revealedToken()}
        copiedKey={copiedKey()}
        reducedMotion={props.reducedMotion}
        onCopy={(key, val) => void copyWithFeedback(key, val)}
        onClose={closeRevealDialog}
      />
    </View>
  );
}
