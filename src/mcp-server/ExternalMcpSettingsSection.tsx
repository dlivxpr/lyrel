import { cleanup, effect, Scroll, signal, Text, View, type JSX } from "nsh";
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
import { hostsMirror } from "../components/directory_state";
import { redactSecretsInMessage } from "../runtime/errors";
import {
  AlertDialog,
  Badge,
  Button,
  Checkbox,
  currentDensity,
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
  Tab,
  Tabs,
  type StatusPillTone,
} from "../ui";
import {
  createHostExternalMcpClient,
  defaultCopyText,
  type ExternalMcpClient,
} from "./api";
import {
  buildConnectSnippet,
  CONNECT_CLIENT_ORDER,
  resolveConnectAuthMode,
  validatePublicUrl,
  validateTokenLabel,
  type ConnectClientId,
  type PublicUrlErrorReason,
  type TokenLabelErrorReason,
} from "./connect_apps";
import {
  ALL_DAEMON_PERMISSIONS,
  expandMcpServerPreset,
  matchMcpServerPermissionPreset,
  MCP_SERVER_PERMISSION_PRESET_ORDER,
  normalizePermissions,
  PERMISSION_I18N_KEYS,
  togglePermission,
  type DaemonPermission,
  type McpServerPermissionPreset,
} from "./permissions";

const NONE_TUNNEL_VALUE = "__none__";

/** Props for [`ExternalMcpSettingsSection`]. */
export interface ExternalMcpSettingsSectionProps {
  /** Optional explicit host ID selected in Settings (STD-04). When set and offline, never falls back to another host. */
  hostId?: string | null;
  /** Optional explicit client (defaults to connected Host in `hostsMirror()`). */
  client?: ExternalMcpClient;
  /** Optional clipboard writer override for headless tests. */
  copyText?: (text: string) => Promise<boolean>;
  /** Optional reduced-motion override forwarded to modal overlays. */
  reducedMotion?: boolean;
}

function tunnelStateMeta(state: string): {
  tone: StatusPillTone;
  labelKey:
    | "tunnels.stateConnecting"
    | "tunnels.stateReady"
    | "tunnels.stateReconnecting"
    | "tunnels.stateError"
    | "tunnels.stateClosed";
} {
  switch (state) {
    case "ready":
      return { tone: "success", labelKey: "tunnels.stateReady" };
    case "connecting":
      return { tone: "info", labelKey: "tunnels.stateConnecting" };
    case "reconnecting":
      return { tone: "warning", labelKey: "tunnels.stateReconnecting" };
    case "error":
      return { tone: "destructive", labelKey: "tunnels.stateError" };
    default:
      return { tone: "muted", labelKey: "tunnels.stateClosed" };
  }
}

function presetLabelKey(
  preset: McpServerPermissionPreset,
):
  | "mcpServer.permissions.presetRead"
  | "mcpServer.permissions.presetOrchestrate"
  | "mcpServer.permissions.presetFull" {
  switch (preset) {
    case "read":
      return "mcpServer.permissions.presetRead";
    case "orchestrate":
      return "mcpServer.permissions.presetOrchestrate";
    case "full":
      return "mcpServer.permissions.presetFull";
  }
}

function publicUrlErrorKey(
  reason: PublicUrlErrorReason,
):
  | "mcpServer.publicUrl.errorEmpty"
  | "mcpServer.publicUrl.errorTooLong"
  | "mcpServer.publicUrl.errorControl"
  | "mcpServer.publicUrl.errorScheme"
  | "mcpServer.publicUrl.errorUserinfo"
  | "mcpServer.publicUrl.errorPath"
  | "mcpServer.publicUrl.errorHost"
  | "mcpServer.publicUrl.errorPort"
  | "mcpServer.publicUrl.errorHttpLoopback" {
  switch (reason) {
    case "empty":
      return "mcpServer.publicUrl.errorEmpty";
    case "too_long":
      return "mcpServer.publicUrl.errorTooLong";
    case "control_or_whitespace":
      return "mcpServer.publicUrl.errorControl";
    case "invalid_scheme":
      return "mcpServer.publicUrl.errorScheme";
    case "userinfo_forbidden":
      return "mcpServer.publicUrl.errorUserinfo";
    case "path_query_hash_forbidden":
      return "mcpServer.publicUrl.errorPath";
    case "invalid_host":
      return "mcpServer.publicUrl.errorHost";
    case "invalid_port":
      return "mcpServer.publicUrl.errorPort";
    case "http_requires_loopback":
      return "mcpServer.publicUrl.errorHttpLoopback";
  }
}

function tokenLabelErrorKey(
  reason: TokenLabelErrorReason,
):
  | "mcpServer.tokens.labelRequired"
  | "mcpServer.tokens.labelNul"
  | "mcpServer.tokens.labelTooLong" {
  switch (reason) {
    case "empty":
      return "mcpServer.tokens.labelRequired";
    case "nul":
      return "mcpServer.tokens.labelNul";
    case "too_long":
      return "mcpServer.tokens.labelTooLong";
  }
}

function clientTabLabelKey(
  clientId: ConnectClientId,
):
  | "mcpServer.connectGuides.clientClaudeCode"
  | "mcpServer.connectGuides.clientCodex"
  | "mcpServer.connectGuides.clientGenericHttp"
  | "mcpServer.connectGuides.clientCursor"
  | "mcpServer.connectGuides.clientOpenClaw"
  | "mcpServer.connectGuides.clientHermes" {
  switch (clientId) {
    case "claude-code":
      return "mcpServer.connectGuides.clientClaudeCode";
    case "codex":
      return "mcpServer.connectGuides.clientCodex";
    case "generic-http":
      return "mcpServer.connectGuides.clientGenericHttp";
    case "cursor":
      return "mcpServer.connectGuides.clientCursor";
    case "openclaw":
      return "mcpServer.connectGuides.clientOpenClaw";
    case "hermes":
      return "mcpServer.connectGuides.clientHermes";
  }
}

function appendMcpPath(originOrUrl: string): string {
  const trimmed = originOrUrl.trim().replace(/\/+$/, "");
  if (trimmed.endsWith("/mcp")) return trimmed;
  return `${trimmed}/mcp`;
}

function safeErrorText(err: unknown): string {
  return redactSecretsInMessage(err instanceof Error ? err.message : String(err));
}

function isPlainRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function isStringArray(value: unknown): value is string[] {
  return Array.isArray(value) && value.every((item) => typeof item === "string");
}

function isMcpServerStatusDto(value: unknown): value is McpServerStatusDto {
  if (!isPlainRecord(value)) return false;
  if (typeof value.enabled !== "boolean") return false;
  if (!isStringArray(value.mcpUrls)) return false;
  if (!isPlainRecord(value.auth)) return false;
  if (typeof value.auth.bearerTokens !== "boolean") return false;
  if (typeof value.auth.oauth !== "boolean") return false;
  if (!isStringArray(value.auth.defaultPermissions)) return false;
  if (value.tunnel !== null && value.tunnel !== undefined) {
    if (!isPlainRecord(value.tunnel)) return false;
    if (typeof value.tunnel.providerId !== "string" || typeof value.tunnel.state !== "string") {
      return false;
    }
  }
  return true;
}

function isMcpServerCredentialDto(value: unknown): value is McpServerCredentialDto {
  return (
    isPlainRecord(value) &&
    typeof value.id === "string" &&
    typeof value.label === "string" &&
    isStringArray(value.permissions) &&
    typeof value.createdAt === "string"
  );
}

function isMcpServerApprovalDto(value: unknown): value is McpServerApprovalDto {
  return (
    isPlainRecord(value) &&
    typeof value.id === "string" &&
    typeof value.clientName === "string" &&
    typeof value.redirectHost === "string" &&
    typeof value.verificationCode === "string" &&
    typeof value.createdAt === "string" &&
    typeof value.expiresAt === "string"
  );
}

function isMcpServerAccessSnapshotDto(value: unknown): value is McpServerAccessSnapshotDto {
  return (
    isPlainRecord(value) &&
    Array.isArray(value.credentials) &&
    value.credentials.every(isMcpServerCredentialDto) &&
    Array.isArray(value.approvals) &&
    value.approvals.every(isMcpServerApprovalDto)
  );
}

function isTunnelExposureDto(value: unknown): value is TunnelExposureDto {
  return (
    isPlainRecord(value) &&
    typeof value.id === "string" &&
    typeof value.providerId === "string" &&
    typeof value.state === "string" &&
    isPlainRecord(value.target) &&
    typeof value.target.host === "string" &&
    typeof value.target.port === "number" &&
    typeof value.createdAt === "string" &&
    typeof value.updatedAt === "string"
  );
}

/**
 * External MCP Server settings & client connect guides surface mounted inside
 * Settings. Covers master enable/disable, active `mcpUrls`, dual auth switches
 * with tunnel guard, built-in tunnel selection & retry, custom `publicUrl`
 * validation & tri-state clear, `pmcp_` token creation with single-reveal
 * dialog, live `ddd-ddd` OAuth approval queue, `XXXXX-XXXXX` pre-authorized
 * approval codes, `AlertDialog`-guarded credential revocation, and safely
 * escaped connect guides.
 */
export function ExternalMcpSettingsSection(
  props: ExternalMcpSettingsSectionProps,
): JSX.Element {
  const loading = signal(false);
  const noticeMsg = signal<string | null>(null);
  const errorMsg = signal<string | null>(null);
  const copiedKey = signal<string | null>(null);

  // Server capability & status mirror.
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

  // Custom publicUrl draft state.
  const publicUrlDraft = signal("");
  const publicUrlError = signal<string | null>(null);
  const publicUrlSaving = signal(false);

  // Create static token form & single-reveal state.
  const tokenLabelDraft = signal("");
  const tokenPermissions = signal<DaemonPermission[]>(expandMcpServerPreset("read"));
  const tokenFormError = signal<string | null>(null);
  const tokenCreating = signal(false);
  const revealedToken = signal<McpServerTokenCreateResultDto | null>(null);

  // Pre-authorized approval code draft & single-display state.
  const approvalCodePermissions = signal<DaemonPermission[]>(expandMcpServerPreset("read"));
  const approvalCodeError = signal<string | null>(null);
  const approvalCodeCreating = signal(false);
  const generatedApprovalCode = signal<McpServerApprovalCodeCreateResultDto | null>(null);

  // Per-approval selected permissions keyed by approval ID (never inside reusable rows).
  const approvalSelections = signal<Record<string, DaemonPermission[]>>({});
  const approvalBusyId = signal<string | null>(null);

  // Connect guides tab state.
  const activeGuideClient = signal<ConnectClientId>("claude-code");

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
    // Ensure plaintext secrets never linger past unmount.
    revealedToken.set(null);
    generatedApprovalCode.set(null);
  });

  const refreshAll = async () => {
    if (!hasClientSource()) return;
    if (!mcpSupported()) return;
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

    // Prevent disabling both auth toggles while a public tunnel is configured.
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

  const renderPermissionMatrix = (
    prefix: string,
    getPerms: () => DaemonPermission[],
    setPerms: (next: DaemonPermission[]) => void,
  ): JSX.Element => (
    <View class="gap-2">
      <View class="flex-row flex-wrap items-center justify-between gap-2">
        <Text class="text-xs font-medium text-foreground">
          {t("mcpServer.permissions.heading")}
        </Text>
        <Text
          testID={`${prefix}-permission-count`}
          class="text-xs text-muted-foreground tabular-nums"
        >
          {() => t("mcpServer.permissions.selectedCount", { count: String(getPerms().length) })}
        </Text>
      </View>

      <View class="flex-row flex-wrap items-center gap-1.5">
        <Text class="text-xs text-muted-foreground">
          {t("mcpServer.permissions.presetLabel")}
        </Text>
        {MCP_SERVER_PERMISSION_PRESET_ORDER.map((preset) => (
          <Button
            testID={`${prefix}-preset-${preset}`}
            variant="outline"
            size="sm"
            selected={matchMcpServerPermissionPreset(getPerms()) === preset}
            onPress={() => setPerms(expandMcpServerPreset(preset))}
          >
            {t(presetLabelKey(preset))}
          </Button>
        ))}
      </View>

      <Text class="text-xs text-muted-foreground">{t("mcpServer.permissions.presetHint")}</Text>

      <View class="gap-1.5 rounded-(--radius) border border-border bg-muted/30 p-2.5">
        {ALL_DAEMON_PERMISSIONS.map((perm) => (
          <Checkbox
            testID={`${prefix}-perm-${perm}`}
            size="sm"
            checked={getPerms().includes(perm)}
            accessibilityLabel={perm}
            onChange={({ checked }) => setPerms(togglePermission(getPerms(), perm, checked))}
          >
            <View class="flex-row flex-wrap items-center gap-1.5">
              <Text class="text-xs font-medium text-foreground">
                {t(PERMISSION_I18N_KEYS[perm])}
              </Text>
              <Text class="text-xs font-mono text-muted-foreground">{perm}</Text>
            </View>
          </Checkbox>
        ))}
      </View>
    </View>
  );

  const renderRevealContent = (): JSX.Element => {
    const created = revealedToken();
    if (!created) return <View />;
    return (
      <View testID="mcp-token-reveal-body" class="gap-3 p-4">
        <View class="gap-1">
          <Text role="header" class="text-base font-semibold text-foreground">
            {t("mcpServer.tokens.revealTitle")}
          </Text>
          <Text class="text-xs text-muted-foreground">
            {t("mcpServer.tokens.revealLabel", { label: created.credential.label })}
          </Text>
        </View>

        <Surface variant="muted" class="border-warning/60 bg-warning/15 p-3">
          <View class="flex-row items-start gap-2">
            <Icon name="alert-triangle" size="sm" tone="warning" />
            <Text class="flex-1 text-xs text-foreground">
              {t("mcpServer.tokens.revealWarning")}
            </Text>
          </View>
        </Surface>

        <View class="gap-2 rounded-(--radius) border border-border bg-background p-3">
          <Text testID="mcp-token-reveal-value" class="text-xs font-mono text-foreground">
            {created.token}
          </Text>
          <View class="flex-row justify-end">
            <Button
              testID="mcp-token-reveal-copy-btn"
              variant="outline"
              size="sm"
              onPress={() => void copyWithFeedback("revealed-token", created.token)}
            >
              {() => (
                <View class="flex-row items-center gap-1">
                  <Icon
                    name={copiedKey() === "revealed-token" ? "check" : "copy"}
                    size="sm"
                    tone="foreground"
                  />
                  <Text class="text-xs text-foreground">
                    {copiedKey() === "revealed-token"
                      ? t("mcpServer.copied")
                      : copiedKey() === "fail:revealed-token"
                        ? t("mcpServer.copyFailed")
                        : t("mcpServer.copy")}
                  </Text>
                </View>
              )}
            </Button>
          </View>
        </View>

        <View class="flex-row justify-end">
          <Button
            testID="mcp-token-reveal-close-btn"
            variant="primary"
            size="sm"
            onPress={closeRevealDialog}
          >
            {t("mcpServer.tokens.revealClose")}
          </Button>
        </View>
      </View>
    );
  };

  return (
    <View testID="external-mcp-settings-section" class="gap-4">
      <Surface variant="card" class="gap-4 p-4">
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
                {loading() ? t("mcpServer.refreshing") : t("mcpServer.refresh")}
              </Button>
            ) : null
          }
        </View>

        {() =>
          noticeMsg() ? (
            <Surface testID="mcp-notice-banner" variant="muted" class="p-2.5">
              <View role="status" class="flex-row items-center gap-1.5">
                <Icon name="check-circle" size="sm" tone="success" />
                <Text class="text-xs text-foreground">{noticeMsg()}</Text>
              </View>
            </Surface>
          ) : null
        }

        {() =>
          errorMsg() ? (
            <Surface
              testID="mcp-error-banner"
              variant="muted"
              class="border-destructive bg-destructive/10 p-2.5"
            >
              <View role="alert" class="flex-row items-center gap-1.5">
                <Icon name="alert-circle" size="sm" tone="destructive" />
                <Text class="flex-1 text-xs text-destructive">{errorMsg()}</Text>
              </View>
            </Surface>
          ) : null
        }

        {() => {
          if (!hasClientSource()) {
            return (
              <Surface variant="muted" class="p-3">
                <Text class="text-xs text-muted-foreground">
                  {t("mcpServer.noConnectedHost")}
                </Text>
              </Surface>
            );
          }

          if (!mcpSupported()) {
            return (
              <Surface testID="mcp-unsupported-banner" variant="muted" class="p-3">
                <Text class="text-xs text-muted-foreground">
                  {t("mcpServer.unsupportedHost")}
                </Text>
              </Surface>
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

          const bothAuthOff = !st.auth.bearerTokens && !st.auth.oauth;
          const activeTunnel = st.tunnel ?? null;
          const selectedTunnelVal = activeTunnel?.providerId ?? NONE_TUNNEL_VALUE;
          const tunnelItems = [
            { value: NONE_TUNNEL_VALUE, title: t("tunnels.noneOption") },
            ...providers().map((p) => ({
              value: p.id,
              title:
                p.availability.status === "available"
                  ? p.label
                  : `${p.label} (${t("tunnels.unavailableBadge")})`,
              disabled: p.availability.status !== "available" && p.id !== activeTunnel?.providerId,
            })),
          ];
          const guideUrl = guideEndpointUrl();
          const guideMode = resolveConnectAuthMode(st.auth.bearerTokens, st.auth.oauth);

          return (
            <View class="gap-4">
              {/* --- 1. Master Enable/Disable & Active mcpUrls --- */}
              <View class="gap-3 rounded-(--radius) border border-border bg-muted/20 p-3">
                <View class="gap-0.5">
                  <Switch
                    testID="mcp-enabled-switch"
                    size="sm"
                    checked={st.enabled}
                    disabled={configBusy()}
                    onChange={({ checked }) => void handleToggleEnabled(checked)}
                  >
                    {t("mcpServer.enabledLabel")}
                  </Switch>
                  <Text class="text-xs text-muted-foreground">{t("mcpServer.enabledDesc")}</Text>
                </View>

                <View class="gap-1.5">
                  <Text class="text-xs font-medium text-foreground">
                    {t("mcpServer.urls.heading")}
                  </Text>
                  {st.mcpUrls.length === 0 ? (
                    <Text class="text-xs text-muted-foreground">{t("mcpServer.urls.empty")}</Text>
                  ) : (
                    st.mcpUrls.map((url, idx) => {
                      const key = `url:${idx}`;
                      return (
                        <View
                          testID={`mcp-url-row-${idx}`}
                          class="flex-row flex-wrap items-center justify-between gap-2 rounded-(--radius) border border-border bg-background px-2.5 py-2"
                        >
                          <Text class="min-w-0 flex-1 text-xs font-mono text-foreground">
                            {url}
                          </Text>
                          <Button
                            testID={`mcp-copy-url-${idx}`}
                            variant="outline"
                            size="sm"
                            onPress={() => void copyWithFeedback(key, url)}
                          >
                            {() => (
                              <View class="flex-row items-center gap-1">
                                <Icon
                                  name={copiedKey() === key ? "check" : "copy"}
                                  size="sm"
                                  tone="foreground"
                                />
                                <Text class="text-xs text-foreground">
                                  {copiedKey() === key
                                    ? t("mcpServer.copied")
                                    : copiedKey() === `fail:${key}`
                                      ? t("mcpServer.copyFailed")
                                      : t("mcpServer.urls.copyUrl")}
                                </Text>
                              </View>
                            )}
                          </Button>
                        </View>
                      );
                    })
                  )}
                </View>
              </View>

              <Separator />

              {/* --- 2. Dual Auth Toggles & Tunnel Guard --- */}
              <View class="gap-3 rounded-(--radius) border border-border bg-muted/20 p-3">
                <Text role="header" class="text-xs font-semibold text-foreground">
                  {t("mcpServer.auth.heading")}
                </Text>

                <View class="gap-0.5">
                  <Switch
                    testID="mcp-auth-bearer-switch"
                    size="sm"
                    checked={st.auth.bearerTokens}
                    disabled={configBusy()}
                    onChange={({ checked }) => void handleToggleAuth("bearerTokens", checked)}
                  >
                    {t("mcpServer.auth.bearerTokensLabel")}
                  </Switch>
                  <Text class="text-xs text-muted-foreground">
                    {t("mcpServer.auth.bearerTokensDesc")}
                  </Text>
                </View>

                <View class="gap-0.5">
                  <Switch
                    testID="mcp-auth-oauth-switch"
                    size="sm"
                    checked={st.auth.oauth}
                    disabled={configBusy() || !oauthSupported()}
                    onChange={({ checked }) => void handleToggleAuth("oauth", checked)}
                  >
                    {t("mcpServer.auth.oauthLabel")}
                  </Switch>
                  <Text class="text-xs text-muted-foreground">
                    {oauthSupported()
                      ? t("mcpServer.auth.oauthDesc")
                      : t("mcpServer.auth.oauthUnsupported")}
                  </Text>
                </View>

                {() =>
                  authGuardError() ? (
                    <Surface
                      testID="mcp-tunnel-guard-error"
                      variant="muted"
                      class="border-destructive bg-destructive/10 p-2.5"
                    >
                      <View role="alert" class="flex-row items-center gap-1.5">
                        <Icon name="alert-circle" size="sm" tone="destructive" />
                        <Text class="flex-1 text-xs text-destructive">{authGuardError()}</Text>
                      </View>
                    </Surface>
                  ) : null
                }

                {bothAuthOff ? (
                  <Surface
                    testID="mcp-both-auth-off-warning"
                    variant="muted"
                    class="gap-1 border-warning/60 bg-warning/15 p-2.5"
                  >
                    <View class="flex-row items-start gap-1.5">
                      <Icon name="alert-triangle" size="sm" tone="warning" />
                      <Text class="flex-1 text-xs text-foreground">
                        {t("mcpServer.auth.bothOffWarning")}
                      </Text>
                    </View>
                    <Text class="text-xs font-mono text-muted-foreground">
                      {t("mcpServer.auth.defaultPermissionsLabel", {
                        perms:
                          st.auth.defaultPermissions.length > 0
                            ? st.auth.defaultPermissions.join(", ")
                            : t("mcpServer.auth.defaultPermissionsNone"),
                      })}
                    </Text>
                  </Surface>
                ) : null}
              </View>

              <Separator />

              {/* --- 3. Built-in Tunnel Provider & Custom publicUrl --- */}
              <View class="gap-3 rounded-(--radius) border border-border bg-muted/20 p-3">
                <View class="flex-row flex-wrap items-center justify-between gap-2">
                  <View class="min-w-0 flex-1 gap-0.5">
                    <Text role="header" class="text-xs font-semibold text-foreground">
                      {t("tunnels.heading")}
                    </Text>
                    <Text class="text-xs text-muted-foreground">{t("tunnels.desc")}</Text>
                  </View>
                  {activeTunnel ? (
                    (() => {
                      const meta = tunnelStateMeta(activeTunnel.state);
                      return (
                        <StatusPill
                          testID="mcp-tunnel-state-pill"
                          size="sm"
                          dot
                          tone={meta.tone}
                        >
                          {t(meta.labelKey)}
                        </StatusPill>
                      );
                    })()
                  ) : null}
                </View>

                {!tunnelsSupported() ? (
                  <Text testID="mcp-tunnels-unsupported-note" class="text-xs text-muted-foreground">
                    {t("tunnels.unsupportedNote")}
                  </Text>
                ) : null}

                <Field label={t("tunnels.providerLabel")} disabled={configBusy()}>
                  <Select
                    testID="mcp-tunnel-provider-select"
                    size="sm"
                    items={tunnelItems}
                    value={selectedTunnelVal}
                    disabled={configBusy() || (!tunnelsSupported() && providers().length === 0)}
                    onChange={({ value }) => void handleSelectTunnel(value)}
                  />
                </Field>

                {providers().length > 0 ? (
                  <View class="gap-1.5">
                    {providers().map((p) => (
                      <View
                        testID={`mcp-tunnel-provider-${p.id}`}
                        class="gap-1 rounded-(--radius) border border-border bg-background px-2.5 py-2"
                      >
                        <View class="flex-row flex-wrap items-center justify-between gap-2">
                          <Text class="text-xs font-medium text-foreground">{p.label}</Text>
                          <Badge
                            variant={p.availability.status === "available" ? "success" : "warning"}
                            size="sm"
                          >
                            {p.availability.status === "available"
                              ? t("tunnels.availableBadge")
                              : t("tunnels.unavailableBadge")}
                          </Badge>
                        </View>
                        {p.availability.status === "unavailable" && p.availability.reason ? (
                          <Text class="text-xs text-muted-foreground">
                            {t("tunnels.reasonLabel", { reason: p.availability.reason })}
                          </Text>
                        ) : null}
                        {p.availability.status === "unavailable" && p.availability.fixHint ? (
                          <Text class="text-xs text-muted-foreground">
                            {t("tunnels.fixHint", { hint: p.availability.fixHint })}
                          </Text>
                        ) : null}
                      </View>
                    ))}
                  </View>
                ) : null}

                {activeTunnel ? (
                  <View testID="mcp-active-tunnel-details" class="gap-2">
                    {activeTunnel.url ? (
                      <Text class="text-xs font-mono text-foreground">
                        {t("tunnels.publicUrlLabel", { url: activeTunnel.url })}
                      </Text>
                    ) : null}
                    {activeTunnel.stability ? (
                      <Text
                        testID="mcp-tunnel-stability-hint"
                        class="text-xs text-muted-foreground"
                      >
                        {activeTunnel.stability === "stable"
                          ? t("tunnels.stabilityStable")
                          : t("tunnels.stabilityEphemeral")}
                      </Text>
                    ) : null}
                    {activeTunnel.state === "error" ? (
                      <Surface
                        testID="mcp-tunnel-error-banner"
                        variant="muted"
                        class="gap-2 border-destructive bg-destructive/10 p-2.5"
                      >
                        <View role="alert" class="flex-row items-start gap-1.5">
                          <Icon name="alert-circle" size="sm" tone="destructive" />
                          <View class="flex-1 gap-0.5">
                            <Text class="text-xs font-semibold text-destructive">
                              {t("tunnels.errorHeading")}
                            </Text>
                            <Text class="text-xs text-destructive">
                              {safeErrorText(activeTunnel.error ?? t("tunnels.stateError"))}
                            </Text>
                          </View>
                        </View>
                        <View class="flex-row justify-end">
                          <Button
                            testID="mcp-tunnel-retry-btn"
                            variant="outline"
                            size="sm"
                            loading={tunnelRetrying()}
                            disabled={tunnelRetrying()}
                            onPress={() => void handleRetryTunnel()}
                          >
                            {tunnelRetrying()
                              ? t("tunnels.retrying")
                              : t("tunnels.retryAction")}
                          </Button>
                        </View>
                      </Surface>
                    ) : null}
                  </View>
                ) : null}

                <Separator />

                <View class="gap-2">
                  <Text class="text-xs font-semibold text-foreground">
                    {t("mcpServer.publicUrl.heading")}
                  </Text>
                  <Field
                    label={t("mcpServer.publicUrl.label")}
                    description={t("mcpServer.publicUrl.description")}
                    error={publicUrlError() ?? undefined}
                    loading={publicUrlSaving()}
                    onSubmit={handleSavePublicUrl}
                  >
                    <Input
                      testID="mcp-public-url-input"
                      size="sm"
                      value={publicUrlDraft()}
                      placeholder={t("mcpServer.publicUrl.placeholder")}
                      onChange={({ value }) => {
                        publicUrlDraft.set(value);
                        publicUrlError.set(null);
                      }}
                    />
                  </Field>
                  <View class="flex-row flex-wrap justify-end gap-2">
                    <Button
                      testID="mcp-public-url-clear-btn"
                      variant="outline"
                      size="sm"
                      disabled={publicUrlSaving() || (!st.publicUrl && !publicUrlDraft())}
                      onPress={() => void handleClearPublicUrl()}
                    >
                      {t("mcpServer.publicUrl.clearAction")}
                    </Button>
                    <Button
                      testID="mcp-public-url-save-btn"
                      variant="primary"
                      size="sm"
                      loading={publicUrlSaving()}
                      disabled={publicUrlSaving()}
                      onPress={() => void handleSavePublicUrl()}
                    >
                      {publicUrlSaving()
                        ? t("mcpServer.publicUrl.saving")
                        : t("mcpServer.publicUrl.saveAction")}
                    </Button>
                  </View>
                </View>
              </View>

              <Separator />

              {/* --- 4. Create Static pmcp_ Token --- */}
              <View class="gap-3 rounded-(--radius) border border-border bg-muted/20 p-3">
                <View class="gap-0.5">
                  <Text role="header" class="text-xs font-semibold text-foreground">
                    {t("mcpServer.tokens.heading")}
                  </Text>
                  <Text class="text-xs text-muted-foreground">{t("mcpServer.tokens.desc")}</Text>
                </View>

                <Field
                  label={t("mcpServer.tokens.labelField")}
                  required
                  error={tokenFormError() ?? undefined}
                  loading={tokenCreating()}
                  onSubmit={handleCreateToken}
                >
                  <Input
                    testID="mcp-token-label-input"
                    size="sm"
                    value={tokenLabelDraft()}
                    placeholder={t("mcpServer.tokens.labelPlaceholder")}
                    onChange={({ value }) => {
                      tokenLabelDraft.set(value);
                      tokenFormError.set(null);
                    }}
                  />
                </Field>

                {renderPermissionMatrix(
                  "mcp-token",
                  () => tokenPermissions(),
                  (next) => {
                    tokenPermissions.set(next);
                    tokenFormError.set(null);
                  },
                )}

                <View class="flex-row justify-end">
                  <Button
                    testID="mcp-token-create-btn"
                    variant="primary"
                    size="sm"
                    loading={tokenCreating()}
                    disabled={tokenCreating()}
                    onPress={() => void handleCreateToken()}
                  >
                    {tokenCreating()
                      ? t("mcpServer.tokens.creating")
                      : t("mcpServer.tokens.createAction")}
                  </Button>
                </View>
              </View>

              <Separator />

              {/* --- 5. Live OAuth Approval Queue --- */}
              <View class="gap-2.5">
                <View class="gap-0.5">
                  <Text role="header" class="text-xs font-semibold text-foreground">
                    {t("mcpServer.approvals.heading")}
                  </Text>
                  <Text class="text-xs text-muted-foreground">
                    {t("mcpServer.approvals.desc")}
                  </Text>
                </View>

                {() => {
                  const approvals = access().approvals;
                  if (approvals.length === 0) {
                    return (
                      <Text testID="mcp-approvals-empty" class="text-xs text-muted-foreground">
                        {t("mcpServer.approvals.empty")}
                      </Text>
                    );
                  }
                  return approvals.map((approval) => (
                    <View
                      testID={`mcp-approval-row-${approval.id}`}
                      class="gap-2.5 rounded-(--radius) border border-border bg-muted/30 p-3"
                    >
                      <View class="flex-row flex-wrap items-center justify-between gap-2">
                        <View class="min-w-0 flex-1 gap-0.5">
                          <Text class="text-xs font-semibold text-foreground">
                            {t("mcpServer.approvals.clientLabel", { name: approval.clientName })}
                          </Text>
                          <Text class="text-xs text-muted-foreground">
                            {t("mcpServer.approvals.redirectLabel", {
                              host: approval.redirectHost,
                            })}
                          </Text>
                          <Text class="text-xs text-muted-foreground tabular-nums">
                            {t("mcpServer.approvals.expiresAt", { time: approval.expiresAt })}
                          </Text>
                        </View>
                        <Badge
                          testID={`mcp-approval-code-${approval.id}`}
                          variant="info"
                          size="md"
                        >
                          {approval.verificationCode}
                        </Badge>
                      </View>

                      {renderPermissionMatrix(
                        `mcp-approval-${approval.id}`,
                        () => permissionsForApproval(approval.id),
                        (next) => setApprovalPermissions(approval.id, next),
                      )}

                      <View class="flex-row flex-wrap justify-end gap-2">
                        <Button
                          testID={`mcp-approval-deny-${approval.id}`}
                          variant="outline"
                          size="sm"
                          disabled={approvalBusyId() === approval.id}
                          onPress={() => void handleDecideApproval(approval, "deny")}
                        >
                          {t("mcpServer.approvals.denyAction")}
                        </Button>
                        <Button
                          testID={`mcp-approval-approve-${approval.id}`}
                          variant="primary"
                          size="sm"
                          loading={approvalBusyId() === approval.id}
                          disabled={approvalBusyId() === approval.id}
                          onPress={() => void handleDecideApproval(approval, "approve")}
                        >
                          {t("mcpServer.approvals.approveAction")}
                        </Button>
                      </View>
                    </View>
                  ));
                }}
              </View>

              <Separator />

              {/* --- 6. Pre-authorized Approval Code (XXXXX-XXXXX) --- */}
              <View class="gap-3 rounded-(--radius) border border-border bg-muted/20 p-3">
                <View class="gap-0.5">
                  <Text role="header" class="text-xs font-semibold text-foreground">
                    {t("mcpServer.approvalCodes.heading")}
                  </Text>
                  <Text class="text-xs text-muted-foreground">
                    {t("mcpServer.approvalCodes.desc")}
                  </Text>
                </View>

                {renderPermissionMatrix(
                  "mcp-code",
                  () => approvalCodePermissions(),
                  (next) => {
                    approvalCodePermissions.set(next);
                    approvalCodeError.set(null);
                  },
                )}

                {() =>
                  approvalCodeError() ? (
                    <Text role="alert" class="text-xs text-destructive">
                      {approvalCodeError()}
                    </Text>
                  ) : null
                }

                <View class="flex-row justify-end">
                  <Button
                    testID="mcp-approval-code-generate-btn"
                    variant="outline"
                    size="sm"
                    loading={approvalCodeCreating()}
                    disabled={approvalCodeCreating()}
                    onPress={() => void handleCreateApprovalCode()}
                  >
                    {approvalCodeCreating()
                      ? t("mcpServer.approvalCodes.generating")
                      : t("mcpServer.approvalCodes.generateAction")}
                  </Button>
                </View>

                {() => {
                  const created = generatedApprovalCode();
                  if (!created) return null;
                  return (
                    <Surface
                      testID="mcp-approval-code-display"
                      variant="muted"
                      class="gap-2 border-info/60 bg-info/10 p-3"
                    >
                      <View class="flex-row flex-wrap items-center justify-between gap-2">
                        <View class="gap-0.5">
                          <Text class="text-xs font-medium text-foreground">
                            {t("mcpServer.approvalCodes.codeLabel")}
                          </Text>
                          <Text
                            testID="mcp-approval-code-value"
                            class="text-base font-mono font-semibold text-foreground tabular-nums"
                          >
                            {created.code}
                          </Text>
                          <Text class="text-xs text-muted-foreground tabular-nums">
                            {t("mcpServer.approvalCodes.expiresAt", { time: created.expiresAt })}
                          </Text>
                        </View>
                        <View class="flex-row items-center gap-1.5">
                          <Button
                            testID="mcp-approval-code-copy-btn"
                            variant="outline"
                            size="sm"
                            onPress={() => void copyWithFeedback("approval-code", created.code)}
                          >
                            {() =>
                              copiedKey() === "approval-code"
                                ? t("mcpServer.copied")
                                : copiedKey() === "fail:approval-code"
                                  ? t("mcpServer.copyFailed")
                                  : t("mcpServer.copy")
                            }
                          </Button>
                          <Button
                            testID="mcp-approval-code-dismiss-btn"
                            variant="ghost"
                            size="sm"
                            onPress={dismissApprovalCode}
                          >
                            {t("mcpServer.dismiss")}
                          </Button>
                        </View>
                      </View>
                      <Text class="text-xs text-muted-foreground">
                        {t("mcpServer.approvalCodes.warning")}
                      </Text>
                    </Surface>
                  );
                }}
              </View>

              <Separator />

              {/* --- 7. Saved Credentials List --- */}
              <View class="gap-2.5">
                <Text role="header" class="text-xs font-semibold text-foreground">
                  {t("mcpServer.credentials.heading")}
                </Text>

                {() => {
                  const creds = access().credentials;
                  if (creds.length === 0) {
                    return (
                      <Text testID="mcp-credentials-empty" class="text-xs text-muted-foreground">
                        {t("mcpServer.credentials.empty")}
                      </Text>
                    );
                  }
                  return creds.map((cred) => (
                    <View
                      testID={`mcp-credential-row-${cred.id}`}
                      class="gap-2 rounded-(--radius) border border-border bg-muted/30 p-3"
                    >
                      <View class="flex-row flex-wrap items-center justify-between gap-2">
                        <View class="min-w-0 flex-1 gap-0.5">
                          <View class="flex-row flex-wrap items-center gap-2">
                            <Text class="text-sm font-medium text-foreground">{cred.label}</Text>
                            <Badge
                              variant={cred.authKind === "oauth" ? "info" : "secondary"}
                              size="sm"
                            >
                              {cred.authKind === "oauth"
                                ? t("mcpServer.credentials.kindOauth")
                                : t("mcpServer.credentials.kindToken")}
                            </Badge>
                          </View>
                          {cred.authKind === "oauth" && cred.redirectHost ? (
                            <Text class="text-xs text-muted-foreground">
                              {t("mcpServer.credentials.redirectHost", {
                                host: cred.redirectHost,
                              })}
                            </Text>
                          ) : null}
                          <Text class="text-xs text-muted-foreground tabular-nums">
                            {t("mcpServer.credentials.lastUsed", {
                              time: cred.lastUsedAt ?? t("mcpServer.credentials.neverUsed"),
                            })}
                          </Text>
                        </View>
                        <Button
                          testID={`mcp-revoke-credential-${cred.id}`}
                          variant="destructive"
                          size="sm"
                          onPress={() => void handleRevokeCredential(cred)}
                        >
                          {t("mcpServer.credentials.revokeAction")}
                        </Button>
                      </View>
                      <View class="flex-row flex-wrap gap-1">
                        {cred.permissions.map((perm) => (
                          <Badge variant="outline" size="sm">
                            {perm}
                          </Badge>
                        ))}
                      </View>
                    </View>
                  ));
                }}
              </View>

              <Separator />

              {/* --- 8. Client Connect Guides --- */}
              <View class="gap-3">
                <View class="gap-0.5">
                  <Text role="header" class="text-xs font-semibold text-foreground">
                    {t("mcpServer.connectGuides.heading")}
                  </Text>
                  <Text class="text-xs text-muted-foreground">
                    {t("mcpServer.connectGuides.desc")}
                  </Text>
                </View>

                {!guideUrl ? (
                  <Text testID="mcp-guides-no-url" class="text-xs text-muted-foreground">
                    {t("mcpServer.connectGuides.noUrl")}
                  </Text>
                ) : (
                  <View class="gap-2.5">
                    <Text class="text-xs text-muted-foreground">
                      {guideMode === "token"
                        ? t("mcpServer.connectGuides.modeToken")
                        : guideMode === "oauth"
                          ? t("mcpServer.connectGuides.modeOauth")
                          : t("mcpServer.connectGuides.modeNone")}
                    </Text>

                    <Scroll horizontal fadingEdgeLength={12}>
                      <Tabs
                        testID="mcp-guides-tabs"
                        variant="pill"
                        size="sm"
                        value={activeGuideClient()}
                        accessibilityLabel={t("mcpServer.connectGuides.heading")}
                        onChange={({ value }) =>
                          activeGuideClient.set(value as ConnectClientId)
                        }
                      >
                        {CONNECT_CLIENT_ORDER.map((cid) => (
                          <Tab testID={`mcp-guide-tab-${cid}`} value={cid}>
                            {t(clientTabLabelKey(cid))}
                          </Tab>
                        ))}
                      </Tabs>
                    </Scroll>

                    {() => {
                      const guide = buildConnectSnippet(activeGuideClient(), {
                        url: guideUrl,
                        mode: guideMode,
                      });
                      const copyKey = `guide:${guide.clientId}`;
                      return (
                        <View class="gap-2 rounded-(--radius) border border-border bg-muted/40 p-3">
                          <Text
                            testID="mcp-guide-snippet"
                            class="text-xs font-mono text-foreground"
                          >
                            {guide.snippet}
                          </Text>
                          <View class="flex-row justify-end">
                            <Button
                              testID="mcp-guide-copy-btn"
                              variant="outline"
                              size="sm"
                              onPress={() => void copyWithFeedback(copyKey, guide.snippet)}
                            >
                              {() => (
                                <View class="flex-row items-center gap-1">
                                  <Icon
                                    name={copiedKey() === copyKey ? "check" : "copy"}
                                    size="sm"
                                    tone="foreground"
                                  />
                                  <Text class="text-xs text-foreground">
                                    {copiedKey() === copyKey
                                      ? t("mcpServer.copied")
                                      : copiedKey() === `fail:${copyKey}`
                                        ? t("mcpServer.copyFailed")
                                        : t("mcpServer.copy")}
                                  </Text>
                                </View>
                              )}
                            </Button>
                          </View>
                        </View>
                      );
                    }}
                  </View>
                )}
              </View>
            </View>
          );
        }}
      </Surface>

      {/* --- Single-Reveal Token Dialog (Desktop) / Sheet (Mobile) --- */}
      {() =>
        isMobile() ? (
          <Sheet
            testID="mcp-token-reveal-sheet"
            open={revealedToken() !== null}
            side="bottom"
            detents={["medium", "large"]}
            grabber
            accessibilityLabel={t("mcpServer.tokens.revealTitle")}
            onOpenChange={({ open }) => {
              if (!open) closeRevealDialog();
            }}
          >
            {() => renderRevealContent()}
          </Sheet>
        ) : (
          <Dialog
            testID="mcp-token-reveal-dialog"
            open={revealedToken() !== null}
            reducedMotion={props.reducedMotion}
            accessibilityLabel={t("mcpServer.tokens.revealTitle")}
            onOpenChange={({ open }) => {
              if (!open) closeRevealDialog();
            }}
          >
            {() => renderRevealContent()}
          </Dialog>
        )
      }
    </View>
  );
}
