import { Clipboard } from "nsh";
import {
  HostRuntime,
  type HostServerFeaturesDto,
  type McpServerAccessSnapshotDto,
  type McpServerApprovalCodeCreateResultDto,
  type McpServerApprovalDecideInputDto,
  type McpServerApprovalDecideResultDto,
  type McpServerConfigureInputDto,
  type McpServerCredentialRevokeResultDto,
  type McpServerStatusDto,
  type McpServerTokenCreateInputDto,
  type McpServerTokenCreateResultDto,
  type TunnelExposureDto,
  type TunnelProviderInfoDto,
} from "lyrel-native";

/** Typed adapter over Slice 5 external MCP & tunnel `HostApi` endpoints. */
export interface ExternalMcpClient {
  readonly serverFeatures: HostServerFeaturesDto;
  mcpServerGetStatus(observe?: boolean | null): Promise<McpServerStatusDto>;
  mcpServerConfigure(input: McpServerConfigureInputDto): Promise<McpServerStatusDto>;
  mcpServerListAccess(observe?: boolean | null): Promise<McpServerAccessSnapshotDto>;
  mcpServerCreateToken(input: McpServerTokenCreateInputDto): Promise<McpServerTokenCreateResultDto>;
  mcpServerRevokeCredential(credentialId: string): Promise<McpServerCredentialRevokeResultDto>;
  mcpServerDecideApproval(
    input: McpServerApprovalDecideInputDto,
  ): Promise<McpServerApprovalDecideResultDto>;
  mcpServerCreateApprovalCode(
    permissions: string[],
  ): Promise<McpServerApprovalCodeCreateResultDto>;
  tunnelListProviders(): Promise<TunnelProviderInfoDto[]>;
  tunnelListExposures(observe?: boolean | null): Promise<TunnelExposureDto[]>;
}

/** Creates a live [`ExternalMcpClient`] bound to a connected `hostId` with explicit disposal. */
export function createHostExternalMcpClient(hostId: string): {
  client: ExternalMcpClient;
  dispose: () => void;
} {
  const api = HostRuntime.getApi(hostId);
  return {
    client: {
      serverFeatures: api.serverFeatures,
      mcpServerGetStatus: (observe) => api.mcpServerGetStatus(observe),
      mcpServerConfigure: (input) => api.mcpServerConfigure(input),
      mcpServerListAccess: (observe) => api.mcpServerListAccess(observe),
      mcpServerCreateToken: (input) => api.mcpServerCreateToken(input),
      mcpServerRevokeCredential: (credentialId) => api.mcpServerRevokeCredential(credentialId),
      mcpServerDecideApproval: (input) => api.mcpServerDecideApproval(input),
      mcpServerCreateApprovalCode: (permissions) => api.mcpServerCreateApprovalCode(permissions),
      tunnelListProviders: () => api.tunnelListProviders(),
      tunnelListExposures: (observe) => api.tunnelListExposures(observe),
    },
    dispose: () => api.dispose(),
  };
}

/** Default clipboard writer backed by NSH `Clipboard.writeText`. */
export async function defaultCopyText(text: string): Promise<boolean> {
  const result = await Clipboard.writeText(text);
  return result !== "failed";
}
