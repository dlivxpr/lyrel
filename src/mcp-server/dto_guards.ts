import type {
  McpServerAccessSnapshotDto,
  McpServerApprovalDto,
  McpServerCredentialDto,
  McpServerStatusDto,
  TunnelExposureDto,
} from "lyrel-native";
import { redactSecretsInMessage } from "../runtime/errors";
import type { StatusPillTone } from "../ui";
import type {
  ConnectClientId,
  PublicUrlErrorReason,
  TokenLabelErrorReason,
} from "./connect_apps";
import type { McpServerPermissionPreset } from "./permissions";

export const NONE_TUNNEL_VALUE = "__none__";

export function tunnelStateMeta(state: string): {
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

export function presetLabelKey(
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

export function publicUrlErrorKey(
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

export function tokenLabelErrorKey(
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

export function clientTabLabelKey(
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

export function appendMcpPath(originOrUrl: string): string {
  const trimmed = originOrUrl.trim().replace(/\/+$/, "");
  if (trimmed.endsWith("/mcp")) return trimmed;
  return `${trimmed}/mcp`;
}

export function safeErrorText(err: unknown): string {
  return redactSecretsInMessage(err instanceof Error ? err.message : String(err));
}

export function isPlainRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function isStringArray(value: unknown): value is string[] {
  return Array.isArray(value) && value.every((item) => typeof item === "string");
}

export function isMcpServerStatusDto(value: unknown): value is McpServerStatusDto {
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

export function isMcpServerCredentialDto(value: unknown): value is McpServerCredentialDto {
  return (
    isPlainRecord(value) &&
    typeof value.id === "string" &&
    typeof value.label === "string" &&
    isStringArray(value.permissions) &&
    typeof value.createdAt === "string"
  );
}

export function isMcpServerApprovalDto(value: unknown): value is McpServerApprovalDto {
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

export function isMcpServerAccessSnapshotDto(value: unknown): value is McpServerAccessSnapshotDto {
  return (
    isPlainRecord(value) &&
    Array.isArray(value.credentials) &&
    value.credentials.every(isMcpServerCredentialDto) &&
    Array.isArray(value.approvals) &&
    value.approvals.every(isMcpServerApprovalDto)
  );
}

export function isTunnelExposureDto(value: unknown): value is TunnelExposureDto {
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
