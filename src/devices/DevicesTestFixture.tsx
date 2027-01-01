import { effect, mount, Scroll, signal, Storage, Text, View, type JSX } from "nsh";
import { setLocale } from "nsh/i18n";
import { QrCodec, type AccessAccountDto, type AccessInvitationCreateInputDto, type AccessInvitationSummaryDto, type AccessPolicyDto, type RelayStatusDto } from "lyrel-native";
import {
  AddHostPairingPanel,
  DevicesGovernanceSection,
  type ActiveSessionEntry,
  type DevicesGovernanceClient,
  type PairingClient,
} from "./index";

export const DEVICES_FIXTURE_MODE_KEY = "lyrel.fixture.devices.mode";

const SAMPLE_PK = "BwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwc=";
const SAMPLE_RELAY_LINK = `relay://relay.selfhost.local:8443/srv_t09?key=${encodeURIComponent(SAMPLE_PK)}&ssl=true&security=protected&invite=inv_sample_secret_tok`;
const SAMPLE_APP_LINK = `lyrel://pair#offer=eyJ2IjoyLCJzZXJ2ZXJJZCI6InNydl90MDkiLCJkYWVtb25QdWJsaWNLZXlCNjQiOiJCd2NIQndjSEJ3Y0hCd2NIQndjSEJ3Y0hCd2NIQndjSEJ3Y0hCd2NIQndjPSIsInJlbGF5Ijp7ImVuZHBvaW50IjoicmVsYXkuc2VsZmhvc3QubG9jYWw6ODQ0MyIsInVzZVRscyI6dHJ1ZX0sImludml0ZSI6Imludl9zYW1wbGVfc2VjcmV0X3RvayJ9`;

function DevicesFixtureApp(): JSX.Element {
  const mode = signal<string | null>(null);
  let policyState: AccessPolicyDto = {
    mode: "open",
    relayRequiresAuth: false,
    updatedAt: "2026-12-27T00:00:00Z",
  };
  effect(() => {
    void Storage.getItem(DEVICES_FIXTURE_MODE_KEY).then((val) => {
      const resolved = val ?? "default";
      if (resolved === "relay_locked") {
        policyState = {
          mode: "open",
          relayRequiresAuth: true,
          updatedAt: "2026-12-27T00:00:00Z",
        };
      }
      setLocale("en");
      mode.set(resolved);
    });
  });

  // Recorded audit log exposed to test assertions via compact text lines.
  const lastRelayPayload = signal<string>("none");
  const lastPolicyPayload = signal<string>("none");
  const lastInvitePayload = signal<string>("none");
  const lastRevoked = signal<string>("none");
  const lastCopied = signal<string>("none");
  const lastPaired = signal<string>("none");
  const revokedCount = signal<number>(0);

  let relayState: RelayStatusDto = {
    enabled: false,
    state: "disabled",
    endpoint: "",
    useTls: true,
    publicUseTls: true,
    pairingUrl: null,
    lastError: null,
  };

  let accountsState: AccessAccountDto[] = [
    {
      id: "acc_owner",
      service: false,
      label: "Primary Owner",
      avatarRevision: null,
      permissions: ["daemon.read", "access.manage", "workspace.read"],
      createdAt: "2026-12-27T00:00:00Z",
      credentials: [
        {
          id: "cred_laptop",
          accountId: "acc_owner",
          alg: "ed25519",
          publicKeyB64: SAMPLE_PK,
          label: "Studio Laptop",
          clientType: "desktop",
          createdAt: "2026-12-27T00:00:00Z",
          lastUsedAt: "2026-12-27T01:00:00Z",
          revokedAt: null,
        },
      ],
    },
    {
      id: "acc_phone",
      service: false,
      label: "Field Phone",
      avatarRevision: null,
      permissions: ["daemon.read", "workspace.read"],
      createdAt: "2026-12-27T00:00:00Z",
      credentials: [],
    },
  ];

  let invitationsState: AccessInvitationSummaryDto[] = [
    {
      id: "inv_active_1",
      targetKind: "new_account",
      targetAccountId: null,
      targetLabel: "Tablet Guest",
      targetPermissions: ["daemon.read", "workspace.read"],
      expiresAt: "2026-12-28T00:00:00Z",
      createdByAccountId: "acc_owner",
      createdAt: "2026-12-27T00:00:00Z",
    },
  ];

  let passwordConfiguredState = false;
  let sessionsState: ActiveSessionEntry[] = [
    {
      sessionId: "sess_live_42",
      accountId: "acc_phone",
      clientType: "mobile",
      scope: "project:prj_alpha",
    },
  ];

  const mockClient: DevicesGovernanceClient = {
    async getRelayStatus() {
      return { ...relayState };
    },
    async updateRelayConfig(input) {
      lastRelayPayload.set(JSON.stringify(input));
      relayState = {
        enabled: input.enabled,
        state: input.enabled ? "connecting" : "disabled",
        endpoint: input.endpoint ?? relayState.endpoint,
        useTls: input.useTls ?? relayState.useTls,
        publicUseTls: input.publicUseTls ?? relayState.publicUseTls,
        pairingUrl: input.enabled ? SAMPLE_APP_LINK : null,
        lastError: null,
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
      lastPolicyPayload.set(JSON.stringify(input));
      const nextMode = input.mode === "protected" ? "protected" : "open";
      const nextRelay =
        policyState.relayRequiresAuth ||
        nextMode === "protected" ||
        input.relayRequiresAuth === true;
      policyState = {
        mode: nextMode,
        relayRequiresAuth: nextRelay,
        updatedAt: "2026-12-27T02:00:00Z",
      };
      return {
        policy: { ...policyState },
        enrolledCredentialId: null,
        disconnectedSessionCount: nextMode === "protected" ? 1 : 0,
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
      revokedCount.update((n) => n + 1);
      lastRevoked.set(`account:${accountId}`);
      accountsState = accountsState.filter((a) => a.id !== accountId);
      return { accountId, revoked: true };
    },
    async accessCredentialRevoke(credentialId) {
      revokedCount.update((n) => n + 1);
      lastRevoked.set(`credential:${credentialId}`);
      accountsState = accountsState.map((a) => ({
        ...a,
        credentials: a.credentials ? a.credentials.filter((c) => c.id !== credentialId) : null,
      }));
      return { credentialId, revoked: true };
    },
    async accessInvitationCreate(input: AccessInvitationCreateInputDto) {
      if (mode() === "invite_create_secret_error") {
        throw new Error(
          "create failed invite=DO_NOT_LEAK_INVITE_777 password=DO_NOT_LEAK_PW_888",
        );
      }
      lastInvitePayload.set(JSON.stringify(input));
      const newInv: AccessInvitationSummaryDto = {
        id: "inv_created_99",
        targetKind: input.targetKind,
        targetAccountId: input.targetAccountId ?? null,
        targetLabel: input.targetLabel ?? null,
        targetPermissions: input.targetPermissions ?? null,
        expiresAt: "2026-12-28T12:00:00Z",
        createdByAccountId: "acc_owner",
        createdAt: "2026-12-27T12:00:00Z",
      };
      invitationsState = [newInv, ...invitationsState];
      // Generate a real pure-Rust QR data URL via QrCodec!
      const qrDataUrl = QrCodec.encodePairingQrDataUrl(SAMPLE_RELAY_LINK);
      return {
        invitation: newInv,
        token: "inv_once_secret_token",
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
      revokedCount.update((n) => n + 1);
      lastRevoked.set(`invitation:${invitationId}`);
      invitationsState = invitationsState.filter((i) => i.id !== invitationId);
      return { invitationId, revoked: true };
    },
    async accessSessionEvict(input) {
      revokedCount.update((n) => n + 1);
      const target = input.sessionId ? `session:${input.sessionId}` : `account_sessions:${input.accountId}`;
      lastRevoked.set(target);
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
    async getDaemonStatus() {
      const tsOn = mode() === "tailscale_on";
      return {
        serverId: "srv_t09",
        version: "0.1.0",
        pid: 4242,
        startedAt: "2026-12-27T00:00:00Z",
        listen: "127.0.0.1:6789",
        desktopManaged: true,
        passwordConfigured: passwordConfiguredState,
        passwordManagedByEnv: false,
        tailscale: tsOn
          ? {
              ip: "100.64.0.10",
              address: "100.64.0.10:6789",
              state: "on",
              lockedBy: null,
              lockedBySource: null,
              mainIsSocket: false,
              disconnectsCurrentConnection: false,
            }
          : {
              ip: null,
              address: null,
              state: "unavailable",
              lockedBy: null,
              lockedBySource: null,
              mainIsSocket: false,
              disconnectsCurrentConnection: false,
            },
      };
    },
    async setTailscaleEnabled(enabled) {
      return {
        tailscale: {
          ip: enabled ? "100.64.0.10" : null,
          address: enabled ? "100.64.0.10:6789" : null,
          state: enabled ? "on" : "off",
          lockedBy: null,
          lockedBySource: null,
          mainIsSocket: false,
          disconnectsCurrentConnection: false,
        },
        confirmationRequired: false,
      };
    },
    async setDaemonPassword(password) {
      passwordConfiguredState = Boolean(password && password.length > 0);
      return {
        passwordConfigured: passwordConfiguredState,
        disconnectedSessionCount: passwordConfiguredState ? 1 : 0,
        enrolledCredentialId: null,
      };
    },
  };

  const mockPairing: PairingClient = {
    parsePairingLink: (raw) => QrCodec.parsePairingLink(raw),
    decodeQrImageBase64: (b64) => {
      if (mode() === "image_decode_4003") {
        throw new Error(
          'AUTH_REJECTED: {"code":"AUTH_REJECTED","message":"close 4003: record authentication failed","closeCode":4003,"retryable":false}',
        );
      }
      if (b64.includes("aW1hZ2Utb2s=")) {
        return SAMPLE_RELAY_LINK;
      }
      return QrCodec.decodeQrImageBase64(b64);
    },
    async pairAndConnect(_hostId, label, link) {
      if (mode() === "pair_reject_1008") {
        throw new Error(
          'AUTH_REJECTED: {"code":"AUTH_REJECTED","message":"close 1008: legacy handshake rejected","closeCode":1008,"retryable":false}',
        );
      }
      if (mode() === "pair_reject_4002") {
        throw new Error(
          'AUTH_REJECTED: {"code":"AUTH_REJECTED","message":"close 4002: protected_security_required invite=SECRET_PAIR_TOKEN","closeCode":4002,"retryable":false}',
        );
      }
      if (mode() === "pair_reject_pin") {
        throw new Error(
          'AUTH_REJECTED: {"code":"AUTH_REJECTED","message":"daemon public key pin mismatch","retryable":false}',
        );
      }
      lastPaired.set(`${label}|${link.slice(0, 12)}`);
      return {
        hostId: "host_paired_1",
        label,
        transport: "relay",
        state: "connected",
        serverId: "srv_t09",
        subscriptionOwnership: "modern",
        minimumSecurityMode: "protected",
        linkKind: "relay",
      };
    },
    isScannerAvailable: () => mode() === "scanner_permission_denied",
    async scanPairingQr() {
      if (mode() === "scanner_permission_denied") {
        throw new Error("ERR_ACCESS_DENIED: camera permission denied");
      }
      throw new Error(
        'ERR_FEATURE_UNAVAILABLE_ON_PLATFORM: {"code":"ERR_FEATURE_UNAVAILABLE_ON_PLATFORM","message":"camera scanner unavailable","retryable":false}',
      );
    },
    async pickQrImageBase64() {
      if (mode() === "image_decode_4003") {
        return { imageB64: "data:image/png;base64,ZmFrZQ==", mimeType: "image/png" };
      }
      return { imageB64: "data:image/png;base64,aW1hZ2Utb2s=", mimeType: "image/png" };
    },
    async copyText(text) {
      lastCopied.set(text);
      return true;
    },
  };

  return (
    <Scroll class="flex-1 bg-background">
      <View class="gap-4 p-4">
        {() =>
          mode() === null ? null : (
            <View class="gap-4">
              <DevicesGovernanceSection
                client={mockClient}
                pairingClient={mockPairing}
                activeSessions={sessionsState}
                onHostPaired={(hostId, label) => lastPaired.set(`${hostId}:${label}`)}
              />
              <AddHostPairingPanel
                client={mockPairing}
                onPaired={(hostId, label) => lastPaired.set(`${hostId}:${label}`)}
              />
            </View>
          )
        }
        <View testID="fixture-audit-log" class="gap-1 p-2">
          <Text testID="audit-relay">{() => `RELAY=${lastRelayPayload()}`}</Text>
          <Text testID="audit-policy">{() => `POLICY=${lastPolicyPayload()}`}</Text>
          <Text testID="audit-invite">{() => `INVITE=${lastInvitePayload()}`}</Text>
          <Text testID="audit-revoked">{() => `REVOKED=${lastRevoked()}|COUNT=${revokedCount()}`}</Text>
          <Text testID="audit-copied">{() => `COPIED=${lastCopied()}`}</Text>
          <Text testID="audit-paired">{() => `PAIRED=${lastPaired()}`}</Text>
        </View>
      </View>
    </Scroll>
  );
}

mount(() => DevicesFixtureApp);
