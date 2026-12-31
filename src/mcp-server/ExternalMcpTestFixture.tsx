import { effect, mount, Scroll, setColorScheme, signal, Storage, Text, View, type JSX } from "nsh";
import { setLocale } from "nsh/i18n";
import type {
  HostServerFeaturesDto,
  McpServerAccessSnapshotDto,
  McpServerStatusDto,
  TunnelExposureDto,
  TunnelProviderInfoDto,
} from "lyrel-native";
import { ExternalMcpSettingsSection, type ExternalMcpClient } from "./index";

export const MCP_FIXTURE_MODE_KEY = "lyrel.fixture.mcp.mode";
export const MCP_FIXTURE_SCHEME_KEY = "lyrel.fixture.mcp.scheme";
export const MCP_FIXTURE_REDUCED_KEY = "lyrel.fixture.mcp.reduced";

const SAMPLE_TOKEN = "pmcp_0123456789abcdef_AbCdEfGhIjKlMnOpQrStUvWxYz0123456789-_ABCDE";
const SAMPLE_APPROVAL_CODE = "K7M2P-9QX4V";

function ExternalMcpFixtureApp(): JSX.Element {
  const mode = signal<string | null>(null);
  const reducedMotion = signal(false);

  const lastConfigurePayload = signal("none");
  const configureCount = signal(0);
  const lastTokenPayload = signal("none");
  const lastDecisionPayload = signal("none");
  const lastApprovalCodePayload = signal("none");
  const lastRevoked = signal("none");
  const revokedCount = signal(0);
  const lastCopied = signal("none");

  let serverFeatures: HostServerFeaturesDto = {
    mcpServer: true,
    mcpServerOauth: true,
    tunnelProviders: true,
    usageSetting: true,
    usageSources: true,
    usageReportUpdates: true,
    providerUsageList: true,
    workspaceScriptManagement: true,
    workspaceScriptTunnels: true,
    speechSettings: true,
    workflows: true,
    tailscale: true,
    connectedClients: true,
    daemonPasswordManagement: true,
    daemonStatusRpc: true,
    terminalsSurviveRestart: true,
  };

  let statusState: McpServerStatusDto = {
    enabled: true,
    tunnel: {
      providerId: "cloudflared",
      state: "ready",
      url: "https://gentle-breeze.trycloudflare.com",
      stability: "ephemeral",
      detail: "Quick tunnel active",
      error: null,
    },
    publicUrl: null,
    mcpUrls: [
      "http://127.0.0.1:6789/mcp",
      "https://gentle-breeze.trycloudflare.com/mcp",
    ],
    auth: {
      bearerTokens: true,
      oauth: true,
      defaultPermissions: [],
    },
    subscriptionId: "sub_mcp_status_1",
  };

  let accessState: McpServerAccessSnapshotDto = {
    credentials: [
      {
        id: "cred_tok_1",
        label: "Claude Code Laptop",
        authKind: "token",
        redirectHost: null,
        permissions: ["daemon.read", "workspace.read", "workspace.write"],
        createdAt: "2026-12-27T00:00:00Z",
        lastUsedAt: "2026-12-27T01:15:00Z",
        expiresAt: null,
      },
      {
        id: "cred_oauth_1",
        label: "Codex CLI",
        authKind: "oauth",
        redirectHost: "127.0.0.1",
        permissions: ["daemon.read", "workspace.read"],
        createdAt: "2026-12-27T00:30:00Z",
        lastUsedAt: null,
        expiresAt: null,
      },
    ],
    approvals: [
      {
        id: "appr_live_1",
        clientName: "Claude Desktop",
        redirectHost: "claude.ai",
        verificationCode: "482-917",
        createdAt: "2026-12-27T01:20:00Z",
        expiresAt: "2026-12-27T01:23:00Z",
      },
    ],
    subscriptionId: "sub_mcp_access_1",
  };

  const providersState: TunnelProviderInfoDto[] = [
    {
      id: "cloudflared",
      pluginId: "cloudflared-tunnel",
      label: "Cloudflare Tunnel",
      description: "Quick tunnel via cloudflared",
      docsUrl: null,
      availability: {
        status: "available",
        detail: "2025.4.0",
        reason: null,
        installUrl: null,
        fixHint: null,
      },
    },
    {
      id: "tailscale-funnel",
      pluginId: "tailscale-funnel",
      label: "Tailscale Funnel",
      description: "Foreground Tailscale Funnel exposure",
      docsUrl: null,
      availability: {
        status: "unavailable",
        detail: null,
        reason: "Tailscale daemon is not running",
        installUrl: null,
        fixHint: "Start Tailscale and enable Funnel in your tailnet ACL.",
      },
    },
  ];

  const exposuresState: TunnelExposureDto[] = [];

  effect(() => {
    void Promise.all([
      Storage.getItem(MCP_FIXTURE_MODE_KEY),
      Storage.getItem(MCP_FIXTURE_SCHEME_KEY),
      Storage.getItem(MCP_FIXTURE_REDUCED_KEY),
    ]).then(([rawMode, scheme, reduced]) => {
      const resolved = rawMode ?? "default";
      if (scheme === "dark" || scheme === "light") {
        setColorScheme(scheme);
      }
      if (reduced === "true") {
        reducedMotion.set(true);
      }
      if (resolved === "tunnel_error") {
        statusState = {
          ...statusState,
          tunnel: {
            providerId: "cloudflared",
            state: "error",
            url: null,
            stability: "ephemeral",
            detail: null,
            error: "cloudflared exited unexpectedly (status 1)",
          },
        };
      } else if (resolved === "stable_tunnel") {
        statusState = {
          ...statusState,
          tunnel: {
            providerId: "tailscale-funnel",
            state: "ready",
            url: "https://workstation.tailnet.ts.net",
            stability: "stable",
            detail: "Funnel active on 443",
            error: null,
          },
          mcpUrls: [
            "http://127.0.0.1:6789/mcp",
            "https://workstation.tailnet.ts.net/mcp",
          ],
        };
      } else if (resolved === "both_auth_off") {
        statusState = {
          ...statusState,
          tunnel: null,
          mcpUrls: ["http://127.0.0.1:6789/mcp"],
          auth: {
            bearerTokens: false,
            oauth: false,
            defaultPermissions: ["daemon.read"],
          },
        };
      } else if (resolved === "no_oauth_feature") {
        serverFeatures = { ...serverFeatures, mcpServerOauth: false };
        statusState = {
          ...statusState,
          auth: { ...statusState.auth, oauth: false },
        };
      } else if (resolved === "no_mcp_feature") {
        serverFeatures = { ...serverFeatures, mcpServer: false };
      } else if (resolved === "hostile_url") {
        statusState = {
          ...statusState,
          tunnel: null,
          publicUrl: null,
          mcpUrls: ["https://ex.test/mcp?x='$(whoami)'`id`"],
        };
      }
      setLocale("en");
      mode.set(resolved);
    });
  });

  let pendingUrlResolve: (() => void) | null = null;

  const mockClient: ExternalMcpClient = {
    get serverFeatures() {
      return serverFeatures;
    },
    async mcpServerGetStatus() {
      return {
        ...statusState,
        tunnel: statusState.tunnel ? { ...statusState.tunnel } : null,
        auth: {
          ...statusState.auth,
          defaultPermissions: [...statusState.auth.defaultPermissions],
        },
        mcpUrls: [...statusState.mcpUrls],
      };
    },
    async mcpServerConfigure(input) {
      lastConfigurePayload.set(JSON.stringify(input));
      configureCount.update((n) => n + 1);

      if (mode() === "slow_url_save" && input.publicUrl) {
        await new Promise<void>((resolve) => {
          pendingUrlResolve = resolve;
          setTimeout(resolve, 150);
        });
        pendingUrlResolve = null;
      }

      const nextEnabled = input.enabled ?? statusState.enabled;
      let nextTunnel = statusState.tunnel;
      if (input.clearTunnelProviderId) {
        nextTunnel = null;
      } else if (input.tunnelProviderId) {
        nextTunnel = {
          providerId: input.tunnelProviderId,
          state: "connecting",
          url: null,
          stability: input.tunnelProviderId === "tailscale-funnel" ? "stable" : "ephemeral",
          detail: "Starting tunnel...",
          error: null,
        };
      }

      let nextPublicUrl = statusState.publicUrl;
      if (input.clearPublicUrl) {
        nextPublicUrl = null;
      } else if (input.publicUrl) {
        nextPublicUrl = input.publicUrl;
      }

      const nextAuth = {
        bearerTokens: input.auth?.bearerTokens ?? statusState.auth.bearerTokens,
        oauth: input.auth?.oauth ?? statusState.auth.oauth,
        defaultPermissions: input.auth?.defaultPermissions ?? statusState.auth.defaultPermissions,
      };

      const nextUrls = nextEnabled
        ? [
            "http://127.0.0.1:6789/mcp",
            ...(nextPublicUrl ? [`${nextPublicUrl}/mcp`] : []),
            ...(nextTunnel?.url ? [`${nextTunnel.url}/mcp`] : []),
          ]
        : [];

      statusState = {
        ...statusState,
        enabled: nextEnabled,
        tunnel: nextTunnel,
        publicUrl: nextPublicUrl,
        mcpUrls: nextUrls,
        auth: nextAuth,
      };
      return this.mcpServerGetStatus(false);
    },
    async mcpServerListAccess() {
      return {
        credentials: accessState.credentials.map((c) => ({
          ...c,
          permissions: [...c.permissions],
        })),
        approvals: accessState.approvals.map((a) => ({ ...a })),
        subscriptionId: accessState.subscriptionId,
      };
    },
    async mcpServerCreateToken(input) {
      lastTokenPayload.set(JSON.stringify(input));
      const newCred = {
        id: "cred_created_99",
        label: input.label,
        authKind: "token",
        redirectHost: null,
        permissions: [...input.permissions],
        createdAt: "2026-12-27T02:00:00Z",
        lastUsedAt: null,
        expiresAt: input.expiresAt ?? null,
      };
      accessState = {
        ...accessState,
        credentials: [newCred, ...accessState.credentials],
      };
      return { credential: newCred, token: SAMPLE_TOKEN };
    },
    async mcpServerRevokeCredential(credentialId) {
      revokedCount.update((n) => n + 1);
      lastRevoked.set(credentialId);
      accessState = {
        ...accessState,
        credentials: accessState.credentials.filter((c) => c.id !== credentialId),
      };
      return { credentialId, revoked: true };
    },
    async mcpServerDecideApproval(input) {
      lastDecisionPayload.set(JSON.stringify(input));
      accessState = {
        ...accessState,
        approvals: accessState.approvals.filter((a) => a.id !== input.approvalId),
      };
      return { approvalId: input.approvalId };
    },
    async mcpServerCreateApprovalCode(permissions) {
      lastApprovalCodePayload.set(JSON.stringify({ permissions }));
      return {
        code: SAMPLE_APPROVAL_CODE,
        expiresAt: "2026-12-27T02:10:00Z",
      };
    },
    async tunnelListProviders() {
      return providersState.map((p) => ({
        ...p,
        availability: { ...p.availability },
      }));
    },
    async tunnelListExposures() {
      return exposuresState.map((e) => ({ ...e }));
    },
  };

  void pendingUrlResolve;

  return (
    <Scroll testID="mcp-fixture-scroll" class="flex-1 bg-background">
      <View class="gap-4 p-4">
        {() =>
          mode() === null ? null : (
            <ExternalMcpSettingsSection
              client={mockClient}
              reducedMotion={reducedMotion()}
              copyText={async (text) => {
                lastCopied.set(text);
                return true;
              }}
            />
          )
        }
        <View testID="mcp-fixture-audit" class="gap-1 p-2">
          <Text testID="audit-config">{() => `CONFIG=${lastConfigurePayload()}|COUNT=${configureCount()}`}</Text>
          <Text testID="audit-token">{() => `TOKEN=${lastTokenPayload()}`}</Text>
          <Text testID="audit-decision">{() => `DECISION=${lastDecisionPayload()}`}</Text>
          <Text testID="audit-code">{() => `CODE=${lastApprovalCodePayload()}`}</Text>
          <Text testID="audit-revoked">{() => `REVOKED=${lastRevoked()}|COUNT=${revokedCount()}`}</Text>
          <Text testID="audit-copied">{() => `COPIED=${lastCopied()}`}</Text>
        </View>
      </View>
    </Scroll>
  );
}

mount(() => ExternalMcpFixtureApp);
