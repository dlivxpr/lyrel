import { mount, reduceMotion, Scroll, signal, Storage, Text, View, type JSX } from "nsh";
import { setLocale } from "nsh/i18n";
import {
  QrCodec,
  type AccessAccountDto,
  type AccessInvitationCreateInputDto,
  type AccessInvitationSummaryDto,
  type AccessPolicyDto,
  type ConnectedHostDirectoryDto,
  type ConnectedHostSummaryDto,
  type ConnectedHostUpdateInputDto,
  type HubStatusDto,
  type ProjectTriggersValidationDto,
  type RelayStatusDto,
} from "lyrel-native";
import {
  ConnectedHostsPanel,
  HubAndTriggersPanel,
  type ConnectedHostsClient,
  type HubAndTriggersClient,
} from "../hosts";
import {
  DevicesGovernanceSection,
  type ActiveSessionEntry,
  type DevicesGovernanceClient,
  type PairingClient,
} from "./index";

export const SLICE4_VISUAL_FIXTURE_KEY = "lyrel.fixture.slice4.visual";

export type Slice4VisualMode = "devices" | "hosts_hub";

export interface Slice4VisualFixtureConfig {
  readonly mode: Slice4VisualMode;
  readonly reducedMotion?: boolean;
}

const SAMPLE_PK = "BwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwc=";
const SAMPLE_RELAY_LINK = `relay://relay.selfhost.local:8443/srv_s4vis?key=${encodeURIComponent(SAMPLE_PK)}&ssl=true&security=protected&invite=inv_s4_preview_tok`;
const SAMPLE_APP_LINK = `lyrel://pair#offer=eyJ2IjoyLCJzZXJ2ZXJJZCI6InNydl9zNHZpcyIsImRhZW1vblB1YmxpY0tleUI2NCI6IkJ3Y0hCd2NIQndjSEJ3Y0hCd2NIQndjSEJ3Y0hCd2NIQndjSEJ3Y0hCd2NIQndjPSIsInJlbGF5Ijp7ImVuZHBvaW50IjoicmVsYXkuc2VsZmhvc3QubG9jYWw6ODQ0MyIsInVzZVRscyI6dHJ1ZX0sImludml0ZSI6Imludl9zNF9wcmV2aWV3X3RvayJ9`;

function DevicesVisualView(props: { reducedMotion: boolean }): JSX.Element {
  let policyState: AccessPolicyDto = {
    mode: "protected",
    relayRequiresAuth: true,
    updatedAt: "2026-12-27T09:00:00Z",
  };

  let relayState: RelayStatusDto = {
    enabled: true,
    state: "connected",
    endpoint: "relay.selfhost.local:8443",
    useTls: true,
    publicUseTls: true,
    pairingUrl: SAMPLE_APP_LINK,
    lastError: null,
  };

  let accountsState: AccessAccountDto[] = [
    {
      id: "acc_owner",
      service: false,
      label: "Primary Owner",
      avatarRevision: null,
      permissions: [
        "daemon.read",
        "access.manage",
        "workspace.read",
        "workspace.write",
        "workspace.manage",
      ],
      createdAt: "2026-12-20T08:00:00Z",
      credentials: [
        {
          id: "cred_studio",
          accountId: "acc_owner",
          alg: "ed25519",
          publicKeyB64: SAMPLE_PK,
          label: "Studio Laptop (Win 11)",
          clientType: "desktop",
          createdAt: "2026-12-20T08:00:00Z",
          lastUsedAt: "2026-12-27T10:30:00Z",
          revokedAt: null,
        },
      ],
    },
    {
      id: "acc_operator",
      service: false,
      label: "Field Tablet",
      avatarRevision: null,
      permissions: ["daemon.read", "workspace.read", "workspace.write"],
      createdAt: "2026-12-25T14:15:00Z",
      credentials: [
        {
          id: "cred_tablet",
          accountId: "acc_operator",
          alg: "ed25519",
          publicKeyB64: SAMPLE_PK,
          label: "iPad Pro",
          clientType: "mobile",
          createdAt: "2026-12-25T14:15:00Z",
          lastUsedAt: "2026-12-27T09:12:00Z",
          revokedAt: null,
        },
      ],
    },
  ];

  let invitationsState: AccessInvitationSummaryDto[] = [
    {
      id: "inv_pending_1",
      targetKind: "new_account",
      targetAccountId: null,
      targetLabel: "CI Runner Monitor",
      targetPermissions: ["daemon.read", "workspace.read"],
      expiresAt: "2026-12-28T10:00:00Z",
      createdByAccountId: "acc_owner",
      createdAt: "2026-12-27T10:00:00Z",
    },
  ];

  let sessionsState: ActiveSessionEntry[] = [
    {
      sessionId: "sess_live_42",
      accountId: "acc_operator",
      clientType: "mobile",
      scope: "project:lyrel-core",
    },
  ];

  const mockClient: DevicesGovernanceClient = {
    async getRelayStatus() {
      return { ...relayState };
    },
    async updateRelayConfig(input) {
      relayState = {
        ...relayState,
        enabled: input.enabled,
        state: input.enabled ? "connected" : "disabled",
        endpoint: input.endpoint ?? relayState.endpoint,
        useTls: input.useTls ?? relayState.useTls,
        publicUseTls: input.publicUseTls ?? relayState.publicUseTls,
      };
      return { ...relayState };
    },
    async accessStatusGet() {
      return {
        policy: { ...policyState },
        currentAccount: {
          id: "acc_owner",
          service: false,
          label: "Primary Owner",
          avatarRevision: null,
          permissions: ["daemon.read", "access.manage", "workspace.read"],
        },
      };
    },
    async accessPolicySet(input) {
      policyState = {
        mode: input.mode === "protected" ? "protected" : "open",
        relayRequiresAuth: policyState.relayRequiresAuth || input.mode === "protected",
        updatedAt: "2026-12-27T10:40:00Z",
      };
      return {
        policy: { ...policyState },
        enrolledCredentialId: null,
        disconnectedSessionCount: 0,
      };
    },
    async accessAccountsList() {
      return {
        accounts: accountsState.map((a) => ({
          ...a,
          credentials: a.credentials ? a.credentials.map((c) => ({ ...c })) : null,
        })),
        invitations: invitationsState.map((i) => ({ ...i })),
        subscriptionId: null,
      };
    },
    async accessAccountRevoke(accountId) {
      accountsState = accountsState.filter((a) => a.id !== accountId);
      return { accountId, revoked: true };
    },
    async accessCredentialRevoke(credentialId) {
      accountsState = accountsState.map((a) => ({
        ...a,
        credentials: a.credentials ? a.credentials.filter((c) => c.id !== credentialId) : null,
      }));
      return { credentialId, revoked: true };
    },
    async accessInvitationCreate(input: AccessInvitationCreateInputDto) {
      const created: AccessInvitationSummaryDto = {
        id: "inv_vis_qr",
        targetKind: input.targetKind,
        targetAccountId: input.targetAccountId ?? null,
        targetLabel: input.targetLabel ?? null,
        targetPermissions: input.targetPermissions ?? null,
        expiresAt: "2026-12-28T10:45:00Z",
        createdByAccountId: "acc_owner",
        createdAt: "2026-12-27T10:45:00Z",
      };
      invitationsState = [created, ...invitationsState];
      const qrDataUrl = QrCodec.encodePairingQrDataUrl(SAMPLE_RELAY_LINK);
      return {
        invitation: created,
        token: "inv_once_visual_token",
        links: {
          app: SAMPLE_APP_LINK,
          relay: SAMPLE_RELAY_LINK,
          direct: null,
        },
        qrDataUrl,
      };
    },
    async accessInvitationList() {
      return { invitations: invitationsState.map((i) => ({ ...i })) };
    },
    async accessInvitationRevoke(invitationId) {
      invitationsState = invitationsState.filter((i) => i.id !== invitationId);
      return { invitationId, revoked: true };
    },
    async accessSessionEvict(input) {
      if (input.sessionId) {
        sessionsState = sessionsState.filter((s) => s.sessionId !== input.sessionId);
      }
      return { evicted: 1 };
    },
    async accessSessionSetScope(input) {
      return {
        sessionId: input.sessionId,
        updated: true,
        scopeJson: input.clear ? null : JSON.stringify({ projectIds: input.projectIds }),
      };
    },
  };

  const mockPairing: PairingClient = {
    parsePairingLink: (raw) => QrCodec.parsePairingLink(raw),
    decodeQrImageBase64: (b64) => QrCodec.decodeQrImageBase64(b64),
    async pairAndConnect(_hostId, label) {
      return {
        hostId: "host_vis_paired",
        label,
        transport: "relay",
        state: "connected",
        serverId: "srv_s4vis",
        subscriptionOwnership: "modern",
        minimumSecurityMode: "protected",
        linkKind: "relay",
      };
    },
    isScannerAvailable: () => false,
    async scanPairingQr() {
      throw new Error("ERR_FEATURE_UNAVAILABLE_ON_PLATFORM: camera unavailable on desktop");
    },
    async pickQrImageBase64() {
      return null;
    },
    async copyText() {
      return true;
    },
  };

  return (
    <DevicesGovernanceSection
      client={mockClient}
      pairingClient={mockPairing}
      activeSessions={sessionsState}
      reducedMotion={props.reducedMotion}
    />
  );
}

function HostsAndHubVisualView(): JSX.Element {
  const hosts = signal<ConnectedHostSummaryDto[]>([
    {
      registrationId: "reg_studio_mac",
      serverId: "srv_studio_mac_01",
      label: "Studio Mac Mini",
      sourceId: "owner",
      sourceKey: "studio-mac",
      enabled: true,
      status: "online",
      targetDescription: "relay://relay.selfhost.local:8443/srv_studio_mac_01?security=protected",
      lastOnlineAt: "2026-12-27T10:42:00Z",
      nextRetryAt: null,
      errorCode: null,
      errorMessage: null,
      metadataJson: "{}",
    },
    {
      registrationId: "reg_lab_peer",
      serverId: "srv_lab_pinned_old",
      label: "Build Lab Peer",
      sourceId: "owner",
      sourceKey: "build-lab",
      enabled: true,
      status: "error",
      targetDescription: "ws://10.0.12.44:6789/ws",
      lastOnlineAt: "2026-12-27T08:10:00Z",
      nextRetryAt: null,
      errorCode: "server_id_mismatch",
      errorMessage: "Remote daemon identity changed; explicit replaceIdentity is required",
      metadataJson: "{}",
    },
    {
      registrationId: "reg_routed_edge",
      serverId: "srv_edge_west",
      label: "Edge Worker West",
      sourceId: "route:acc_owner:srv_studio_mac_01:owner",
      sourceKey: "edge-west",
      enabled: true,
      status: "offline",
      targetDescription: "relay://relay.selfhost.local:8443/srv_edge_west?security=protected",
      lastOnlineAt: "2026-12-27T09:50:00Z",
      nextRetryAt: new Date(Date.now() + 42_000).toISOString(),
      errorCode: "host_offline",
      errorMessage: null,
      metadataJson: "{}",
    },
  ]);

  const hostsClient: ConnectedHostsClient = {
    async list(): Promise<ConnectedHostDirectoryDto> {
      return {
        selfInfo: { serverId: "srv_local_win11", label: "Local Windows 11" },
        hosts: hosts(),
        subscriptionId: null,
      };
    },
    async add(input) {
      const added: ConnectedHostSummaryDto = {
        registrationId: `reg_${Date.now()}`,
        serverId: null,
        label: input.label ?? null,
        sourceId: "owner",
        sourceKey: input.sourceKey ?? "added",
        enabled: true,
        status: "connecting",
        targetDescription: input.connection,
        lastOnlineAt: null,
        nextRetryAt: null,
        errorCode: null,
        errorMessage: null,
        metadataJson: "{}",
      };
      hosts.update((prev) => [...prev, added]);
      return added;
    },
    async update(input: ConnectedHostUpdateInputDto) {
      let updated!: ConnectedHostSummaryDto;
      hosts.update((prev) =>
        prev.map((row) => {
          if (row.registrationId !== input.registrationId) return row;
          updated = {
            ...row,
            label: input.clearLabel ? null : (input.label ?? row.label),
            enabled: input.enabled ?? row.enabled,
            targetDescription: input.connection ?? row.targetDescription,
            serverId: input.replaceIdentity ? "srv_lab_verified_new" : row.serverId,
            status: input.replaceIdentity ? "online" : row.status,
            errorCode: input.replaceIdentity ? null : row.errorCode,
            errorMessage: input.replaceIdentity ? null : row.errorMessage,
          };
          return updated;
        }),
      );
      return updated;
    },
    async remove(registrationId) {
      hosts.update((prev) => prev.filter((r) => r.registrationId !== registrationId));
      return { registrationId, removed: true };
    },
  };

  const hubState = signal<HubStatusDto>({
    state: "reconnecting",
    daemonId: "dm_win11_dev_01",
    hubOrigin: "https://hub.example.internal",
    permissions: [],
    connectedAt: "2026-12-27T09:15:00Z",
    lastError: "daemon session permissions do not match enrollment",
  });

  const sampleTriggers: ProjectTriggersValidationDto = {
    sourceDir: "lyrel",
    allValid: false,
    triggers: [
      {
        fileName: "nightly-review.yml",
        workflowId: "wf_nightly_review",
        valid: true,
        errors: [],
        warnings: [
          {
            severity: "warning",
            code: "compat_hint",
            path: "steps[0].timeout",
            line: 14,
            column: 5,
            message: "Using default step timeout (300s).",
          },
        ],
      },
      {
        fileName: "deploy-preview.yml",
        workflowId: "wf_deploy_preview",
        valid: false,
        errors: [
          {
            severity: "error",
            code: "unknown_step_type",
            path: "steps[1].kind",
            line: 22,
            column: 9,
            message: "Unsupported trigger step kind 'shell_exec'.",
          },
        ],
        warnings: [],
      },
    ],
  };

  const hubClient: HubAndTriggersClient = {
    async getStatus() {
      return hubState();
    },
    async connect(input) {
      const next: HubStatusDto = {
        state: "connected",
        daemonId: "dm_win11_dev_01",
        hubOrigin: input.hubUrl,
        permissions: input.permissions ?? [],
        connectedAt: "2026-12-27T10:45:00Z",
        lastError: null,
      };
      hubState.set(next);
      return next;
    },
    async disconnect(force) {
      const next: HubStatusDto = {
        ...hubState(),
        state: "not_connected",
        lastError: null,
      };
      hubState.set(next);
      return { status: next, warning: force ? "Force disconnected." : null };
    },
    async updatePermissions(input) {
      const current = new Set(hubState().permissions);
      for (const g of input.grant) current.add(g);
      for (const r of input.revoke) current.delete(r);
      const next: HubStatusDto = {
        ...hubState(),
        permissions: Array.from(current),
        state: "connected",
        lastError: null,
      };
      hubState.set(next);
      return next;
    },
    async validateTriggers() {
      return sampleTriggers;
    },
  };

  return (
    <View class="gap-4">
      <ConnectedHostsPanel client={hostsClient} />
      <HubAndTriggersPanel
        client={hubClient}
        defaultProjectRoot={"C:\\Projects\\lyrel"}
      />
    </View>
  );
}

function Slice4VisualScene(): JSX.Element {
  const cfg = signal<Slice4VisualFixtureConfig | null>(null);

  void Storage.getItem(SLICE4_VISUAL_FIXTURE_KEY).then((raw) => {
    setLocale("en");
    if (!raw) {
      cfg.set({ mode: "devices", reducedMotion: false });
      return;
    }
    try {
      cfg.set(JSON.parse(raw) as Slice4VisualFixtureConfig);
    } catch {
      cfg.set({ mode: "devices", reducedMotion: false });
    }
  });

  return (
    <Scroll testID="slice4-visual-root" class="flex-1 bg-background text-foreground">
      <View class="gap-4 p-4">
        {() => {
          const c = cfg();
          if (!c) {
            return (
              <View class="items-center justify-center p-8">
                <Text class="text-xs text-muted-foreground">Loading Slice 4 visual fixture…</Text>
              </View>
            );
          }
          const rm = Boolean(c.reducedMotion ?? reduceMotion());
          if (c.mode === "hosts_hub") {
            return <HostsAndHubVisualView />;
          }
          return <DevicesVisualView reducedMotion={rm} />;
        }}
      </View>
    </Scroll>
  );
}

mount(() => <Slice4VisualScene />);
