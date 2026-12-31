import { Clipboard, Picker } from "nsh";
import {
  HostRuntime,
  QrCodec,
  QrScanner,
  type AccessAccountRevokeResultDto,
  type AccessAccountsListResultDto,
  type AccessCredentialRevokeResultDto,
  type AccessInvitationCreateInputDto,
  type AccessInvitationCreateResultDto,
  type AccessInvitationListResultDto,
  type AccessInvitationRevokeResultDto,
  type AccessPolicySetInputDto,
  type AccessPolicySetResultDto,
  type AccessSessionEvictInputDto,
  type AccessSessionEvictResultDto,
  type AccessSessionScopeInputDto,
  type AccessSessionSetScopeResultDto,
  type AccessStatusDto,
  type DaemonClientsListResultDto,
  type DaemonPasswordSetResultDto,
  type DaemonStatusDto,
  type PairAndConnectResultDto,
  type ParsedPairingLinkDto,
  type RelayConfigInputDto,
  type RelayStatusDto,
  type TailscaleSetResultDto,
} from "lyrel-native";
import { encodeBytesToBase64 } from "./permissions";

/** Optional live session entry projected when supplied by a host snapshot or test harness. */
export interface ActiveSessionEntry {
  sessionId: string;
  accountId: string;
  label?: string;
  clientType?: string;
  scope?: string | null;
}

/** Narrow, typed adapter over `HostApi`, `HostRuntime`, `QrCodec`, `QrScanner`, `Clipboard`, and `Picker`. */
export interface DevicesGovernanceClient {
  getRelayStatus(): Promise<RelayStatusDto>;
  updateRelayConfig(input: RelayConfigInputDto): Promise<RelayStatusDto>;
  accessStatusGet(): Promise<AccessStatusDto>;
  accessPolicySet(input: AccessPolicySetInputDto): Promise<AccessPolicySetResultDto>;
  accessAccountsList(observe?: boolean | null): Promise<AccessAccountsListResultDto>;
  accessAccountRevoke(accountId: string): Promise<AccessAccountRevokeResultDto>;
  accessCredentialRevoke(credentialId: string): Promise<AccessCredentialRevokeResultDto>;
  accessInvitationCreate(
    input: AccessInvitationCreateInputDto,
  ): Promise<AccessInvitationCreateResultDto>;
  accessInvitationList(): Promise<AccessInvitationListResultDto>;
  accessInvitationRevoke(invitationId: string): Promise<AccessInvitationRevokeResultDto>;
  accessSessionEvict(input: AccessSessionEvictInputDto): Promise<AccessSessionEvictResultDto>;
  accessSessionSetScope(
    input: AccessSessionScopeInputDto,
  ): Promise<AccessSessionSetScopeResultDto>;
  getDaemonStatus?(
    includeProviders?: boolean | null,
    forceRefresh?: boolean | null,
  ): Promise<DaemonStatusDto>;
  setTailscaleEnabled?(
    enabled: boolean,
    confirmed?: boolean | null,
  ): Promise<TailscaleSetResultDto>;
  listDaemonClients?(
    observe?: boolean | null,
    includeInternal?: boolean | null,
  ): Promise<DaemonClientsListResultDto>;
  setDaemonPassword?(
    password: string | null,
    currentPassword?: string | null,
  ): Promise<DaemonPasswordSetResultDto>;
}

/** Narrow, typed adapter for cross-platform pairing, QR image decoding, and camera scanning. */
export interface PairingClient {
  parsePairingLink(raw: string): ParsedPairingLinkDto;
  decodeQrImageBase64(imageB64: string): string;
  pairAndConnect(
    hostId: string | null,
    label: string,
    link: string,
  ): Promise<PairAndConnectResultDto>;
  isScannerAvailable(): boolean;
  scanPairingQr(): Promise<ParsedPairingLinkDto>;
  pickQrImageBase64(): Promise<{ imageB64: string; mimeType: string } | null>;
  copyText(text: string): Promise<boolean>;
}

/** Creates a live [`DevicesGovernanceClient`] bound to a connected `hostId` with explicit handle disposal. */
export function createHostDevicesClient(hostId: string): {
  client: DevicesGovernanceClient;
  dispose: () => void;
} {
  const api = HostRuntime.getApi(hostId);
  return {
    client: {
      getRelayStatus: () => api.getRelayStatus(),
      updateRelayConfig: (input) => api.updateRelayConfig(input),
      accessStatusGet: () => api.accessStatusGet(),
      accessPolicySet: (input) => api.accessPolicySet(input),
      accessAccountsList: (observe) => api.accessAccountsList(observe),
      accessAccountRevoke: (accountId) => api.accessAccountRevoke(accountId),
      accessCredentialRevoke: (credentialId) => api.accessCredentialRevoke(credentialId),
      accessInvitationCreate: (input) => api.accessInvitationCreate(input),
      accessInvitationList: () => api.accessInvitationList(),
      accessInvitationRevoke: (invitationId) => api.accessInvitationRevoke(invitationId),
      accessSessionEvict: (input) => api.accessSessionEvict(input),
      accessSessionSetScope: (input) => api.accessSessionSetScope(input),
      getDaemonStatus: (includeProviders, forceRefresh) =>
        api.getDaemonStatus(includeProviders, forceRefresh),
      setTailscaleEnabled: (enabled, confirmed) =>
        api.setTailscaleEnabled(enabled, confirmed),
      listDaemonClients: (observe, includeInternal) =>
        api.listDaemonClients(observe, includeInternal),
      setDaemonPassword: (password, currentPassword) =>
        api.setDaemonPassword(password, currentPassword),
    },
    dispose: () => api.dispose(),
  };
}

/** Shared default [`PairingClient`] backed directly by `lyrel-native`, `Clipboard`, and `Picker`. */
export const defaultPairingClient: PairingClient = {
  parsePairingLink: (raw) => QrCodec.parsePairingLink(raw),
  decodeQrImageBase64: (imageB64) => QrCodec.decodeQrImageBase64(imageB64),
  pairAndConnect: (hostId, label, link) => HostRuntime.pairAndConnect(hostId, label, link),
  isScannerAvailable: () => QrScanner.isAvailable(),
  scanPairingQr: () => QrScanner.scanPairingQr(),
  async pickQrImageBase64() {
    const picked = await Picker.pickImages({
      multiple: false,
      limit: 1,
      format: "compatible",
    });
    if (!picked || picked.length === 0) return null;
    const item = picked[0];
    const buf = await item.file.arrayBuffer();
    const mimeType = item.file.type || "image/png";
    const imageB64 = encodeBytesToBase64(new Uint8Array(buf));
    return { imageB64: `data:${mimeType};base64,${imageB64}`, mimeType };
  },
  async copyText(text: string): Promise<boolean> {
    const result = await Clipboard.writeText(text);
    return result !== "failed";
  },
};
