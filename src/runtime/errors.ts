/**
 * Unified parser & user-facing feedback mapper for structured errors emitted by
 * `lyrel-native` and NSH capability enforcement (`ERR_ACCESS_DENIED`).
 */
import type { TranslationKey } from "nsh/i18n";

export type CapabilityKey =
  | "clipboard"
  | "picker"
  | "notifications"
  | "openUrl"
  | "speech"
  | "audio"
  | "windows"
  | "network"
  | "application"
  | "fallback";

export interface AccessDeniedGuidance {
  readonly capability: CapabilityKey;
  readonly permission?: string;
  readonly resource?: string;
  readonly titleKey: TranslationKey;
  readonly descriptionKey: TranslationKey;
  readonly recoveryKey: TranslationKey;
  readonly fallbackTitle: string;
  readonly fallbackDetail: string;
  readonly fallbackRecovery: string;
  /** Whether Mobile OS system app settings (`AppSettings.open()`) can help recover this permission. */
  readonly supportsAppSettings: boolean;
}

export interface StructuredClientError {
  code: string;
  message: string;
  outcome?: string;
  serverId?: string;
  requestId?: string;
  daemonCode?: string;
  permission?: string;
  resource?: string;
  capability?: CapabilityKey;
  retryable: boolean;
  userTitle: string;
  userDetail: string;
}

interface CapabilityCatalogEntry {
  readonly titleKey: TranslationKey;
  readonly descriptionKey: TranslationKey;
  readonly recoveryKey: TranslationKey;
  readonly fallbackTitle: string;
  readonly fallbackDescription: string;
  readonly fallbackRecovery: string;
  readonly supportsAppSettings: boolean;
}

const CAPABILITY_CATALOG: Readonly<Record<CapabilityKey, CapabilityCatalogEntry>> = {
  clipboard: {
    titleKey: "permissions.capabilities.clipboard.title",
    descriptionKey: "permissions.capabilities.clipboard.description",
    recoveryKey: "permissions.capabilities.clipboard.recovery",
    fallbackTitle: "Clipboard access denied",
    fallbackDescription: "Lyrel could not read or write the system clipboard.",
    fallbackRecovery: "Allow clipboard access when prompted, or enable clipboard in nsh.json.",
    supportsAppSettings: true,
  },
  picker: {
    titleKey: "permissions.capabilities.picker.title",
    descriptionKey: "permissions.capabilities.picker.description",
    recoveryKey: "permissions.capabilities.picker.recovery",
    fallbackTitle: "File picker access denied",
    fallbackDescription: "Lyrel could not open the system file or photo picker.",
    fallbackRecovery: "Allow access in system settings, or verify picker in nsh.json.",
    supportsAppSettings: true,
  },
  notifications: {
    titleKey: "permissions.capabilities.notifications.title",
    descriptionKey: "permissions.capabilities.notifications.description",
    recoveryKey: "permissions.capabilities.notifications.recovery",
    fallbackTitle: "Notifications permission denied",
    fallbackDescription: "Lyrel cannot display system notifications or update the app badge.",
    fallbackRecovery: "Enable notifications in system settings, or verify notifications in nsh.json.",
    supportsAppSettings: true,
  },
  openUrl: {
    titleKey: "permissions.capabilities.openUrl.title",
    descriptionKey: "permissions.capabilities.openUrl.description",
    recoveryKey: "permissions.capabilities.openUrl.recovery",
    fallbackTitle: "External link blocked",
    fallbackDescription: "This link scheme is not allowed by Lyrel's capability allowlist.",
    fallbackRecovery: "Use an allowed https:// or http:// link, or review openUrl.schemes in nsh.json.",
    supportsAppSettings: false,
  },
  speech: {
    titleKey: "permissions.capabilities.speech.title",
    descriptionKey: "permissions.capabilities.speech.description",
    recoveryKey: "permissions.capabilities.speech.recovery",
    fallbackTitle: "Speech recognition denied",
    fallbackDescription: "Lyrel cannot access speech recognition on this Device.",
    fallbackRecovery: "Grant speech recognition in system settings, or verify speech in nsh.json.",
    supportsAppSettings: true,
  },
  audio: {
    titleKey: "permissions.capabilities.audio.title",
    descriptionKey: "permissions.capabilities.audio.description",
    recoveryKey: "permissions.capabilities.audio.recovery",
    fallbackTitle: "Microphone or audio access denied",
    fallbackDescription: "Lyrel cannot capture microphone input or play audio.",
    fallbackRecovery: "Grant microphone permission in system settings, or verify audio in nsh.json.",
    supportsAppSettings: true,
  },
  windows: {
    titleKey: "permissions.capabilities.windows.title",
    descriptionKey: "permissions.capabilities.windows.description",
    recoveryKey: "permissions.capabilities.windows.recovery",
    fallbackTitle: "Window management denied",
    fallbackDescription: "Opening or controlling desktop windows is blocked by the capability allowlist.",
    fallbackRecovery: "Enable windows in nsh.json, or continue in the main window.",
    supportsAppSettings: false,
  },
  network: {
    titleKey: "permissions.capabilities.network.title",
    descriptionKey: "permissions.capabilities.network.description",
    recoveryKey: "permissions.capabilities.network.recovery",
    fallbackTitle: "Network access blocked",
    fallbackDescription: "This Host address is not included in the app's network capability allowlist.",
    fallbackRecovery: "Connect to an allowed Host Daemon, or add the required host entry in nsh.json.",
    supportsAppSettings: false,
  },
  application: {
    titleKey: "permissions.capabilities.application.title",
    descriptionKey: "permissions.capabilities.application.description",
    recoveryKey: "permissions.capabilities.application.recovery",
    fallbackTitle: "System integration denied",
    fallbackDescription: "Access to application settings or startup integration is blocked by the capability allowlist.",
    fallbackRecovery: "Enable application in nsh.json to use this action.",
    supportsAppSettings: false,
  },
  fallback: {
    titleKey: "permissions.capabilities.fallback.title",
    descriptionKey: "permissions.capabilities.fallback.description",
    recoveryKey: "permissions.capabilities.fallback.recovery",
    fallbackTitle: "Capability access denied",
    fallbackDescription: "Access to this Device capability is blocked by permissions or the app manifest allowlist.",
    fallbackRecovery: "Grant the required permission in system settings or update capabilities in nsh.json.",
    supportsAppSettings: true,
  },
};

/** Maps a raw NSH capability permission string (including dotted forms like `network.hosts`) to a canonical [`CapabilityKey`]. */
export function normalizeCapabilityKey(permission?: string): CapabilityKey {
  if (!permission || typeof permission !== "string") return "fallback";
  const root = permission.trim().split(".")[0]?.toLowerCase() ?? "";
  switch (root) {
    case "clipboard":
      return "clipboard";
    case "picker":
      return "picker";
    case "notifications":
      return "notifications";
    case "openurl":
      return "openUrl";
    case "speech":
      return "speech";
    case "audio":
      return "audio";
    case "windows":
      return "windows";
    case "network":
      return "network";
    case "application":
      return "application";
    default:
      return "fallback";
  }
}

/** Returns `true` when an error represents an NSH capability refusal (`ERR_ACCESS_DENIED`). */
export function isAccessDeniedError(err: unknown): boolean {
  if (err && typeof err === "object" && "code" in err && err.code === "ERR_ACCESS_DENIED") {
    return true;
  }
  return rawMessage(err).includes("ERR_ACCESS_DENIED");
}

/** Resolves structured recoverable UI guidance for an `ERR_ACCESS_DENIED` error or capability name. */
export function getAccessDeniedGuidance(
  errorOrPermission: unknown,
  explicitResource?: string,
): AccessDeniedGuidance {
  let permission: string | undefined;
  let resource: string | undefined = explicitResource;

  if (typeof errorOrPermission === "string") {
    permission = errorOrPermission;
  } else if (errorOrPermission && typeof errorOrPermission === "object") {
    const rec = errorOrPermission as { permission?: unknown; resource?: unknown };
    if (typeof rec.permission === "string") permission = rec.permission;
    if (!resource && typeof rec.resource === "string") resource = rec.resource;
  }

  const capability = normalizeCapabilityKey(permission);
  const entry = CAPABILITY_CATALOG[capability];
  const safeResource = resource ? redactSecretsInMessage(resource) : undefined;
  const fallbackDetail = safeResource
    ? `${entry.fallbackDescription} Resource: ${safeResource}.`
    : entry.fallbackDescription;

  return {
    capability,
    permission,
    resource: safeResource,
    titleKey: entry.titleKey,
    descriptionKey: entry.descriptionKey,
    recoveryKey: entry.recoveryKey,
    fallbackTitle: entry.fallbackTitle,
    fallbackDetail,
    fallbackRecovery: entry.fallbackRecovery,
    supportsAppSettings: entry.supportsAppSettings,
  };
}

/** Redacts query/URI tokens, key-value secrets, `pmcp_` MCP tokens, and Bearer headers from error strings. */
export function redactSecretsInMessage(raw: string): string {
  return raw
    .replace(/pmcp_[A-Za-z0-9_-]{8,}/g, "pmcp_[redacted]")
    .replace(/(\bBearer\s+)[^\s"',}]+/gi, "$1[redacted]")
    .replace(/([?&#](?:invite|password|token|ticket|secret|key)=)[^&\s#"]+/gi, "$1[redacted]")
    .replace(/((?:invite|password|token|ticket)\s*[:=]\s*["']?)[^\s&"',}]+/gi, "$1[redacted]");
}

function rawMessage(err: unknown): string {
  if (typeof err === "string") return err;
  if (err && typeof err === "object" && "message" in err && typeof err.message === "string") {
    return err.message;
  }
  return String(err);
}

/**
 * Parses errors from `lyrel-native` (`CODE: {json}`) and NSH runtime capability
 * denials (`ERR_ACCESS_DENIED` with `permission`/`resource` properties).
 */
export function parseClientError(err: unknown): StructuredClientError {
  const msg = rawMessage(err);

  // NSH capability enforcement errors carry `code: "ERR_ACCESS_DENIED"`, `permission`, `resource`.
  if (err && typeof err === "object" && "code" in err && err.code === "ERR_ACCESS_DENIED") {
    const record = err as { permission?: string; resource?: string; message?: string };
    const permission = typeof record.permission === "string" ? record.permission : undefined;
    const resource = typeof record.resource === "string" ? record.resource : undefined;
    const guidance = getAccessDeniedGuidance(record, resource);
    return {
      code: "ERR_ACCESS_DENIED",
      message: redactSecretsInMessage(record.message ?? msg),
      permission,
      resource: guidance.resource,
      capability: guidance.capability,
      retryable: false,
      userTitle: "Permission denied",
      userDetail: guidance.resource
        ? `Access to ${permission ?? guidance.capability} (${guidance.resource}) is blocked by the app manifest allowlist. ${guidance.fallbackRecovery}`
        : `Access to ${permission ?? guidance.capability} is blocked by the app manifest allowlist. ${guidance.fallbackRecovery}`,
    };
  }

  // `lyrel-native` structured format: `CODE: { ...json }`
  const sep = msg.indexOf(": {");
  if (sep > 0) {
    const prefix = msg.slice(0, sep).trim();
    const jsonText = msg.slice(sep + 2);
    try {
      const parsed = JSON.parse(jsonText) as Partial<StructuredClientError>;
      const code = typeof parsed.code === "string" ? parsed.code : prefix;
      const detail = redactSecretsInMessage(
        typeof parsed.message === "string" ? parsed.message : msg,
      );
      const outcome = typeof parsed.outcome === "string" ? parsed.outcome : undefined;
      const serverId = typeof parsed.serverId === "string" ? parsed.serverId : undefined;
      const requestId = typeof parsed.requestId === "string" ? parsed.requestId : undefined;
      const daemonCode = typeof parsed.daemonCode === "string" ? parsed.daemonCode : undefined;
      const permission = typeof parsed.permission === "string" ? parsed.permission : undefined;
      const resource = typeof parsed.resource === "string" ? parsed.resource : undefined;
      const retryable = Boolean(parsed.retryable) && outcome !== "unknown";

      return decorateUserFeedback({
        code,
        message: detail,
        outcome,
        serverId,
        requestId,
        daemonCode,
        permission,
        resource,
        retryable,
      });
    } catch {
      // Fall through to plain message parsing.
    }
  }

  if (msg.includes("ERR_ACCESS_DENIED")) {
    const guidance = getAccessDeniedGuidance(msg);
    return decorateUserFeedback({
      code: "ERR_ACCESS_DENIED",
      message: redactSecretsInMessage(msg),
      capability: guidance.capability,
      retryable: false,
    });
  }

  return decorateUserFeedback({
    code: "UNKNOWN_ERROR",
    message: redactSecretsInMessage(msg),
    retryable: false,
  });
}

function decorateUserFeedback(
  base: Omit<StructuredClientError, "userTitle" | "userDetail">,
): StructuredClientError {
  switch (base.code) {
    case "DAEMON_CONNECTION_LOST":
      return {
        ...base,
        retryable: false,
        userTitle: "Connection lost — outcome unknown",
        userDetail: base.serverId
          ? `Lost connection to host ${base.serverId}. The request was not automatically retried.`
          : "Lost connection to host. The request was not automatically retried.",
      };
    case "ERR_ACCESS_DENIED": {
      const guidance = getAccessDeniedGuidance(base.permission, base.resource);
      return {
        ...base,
        capability: guidance.capability,
        resource: guidance.resource,
        retryable: false,
        userTitle: "Permission denied",
        userDetail: `Blocked by app capability allowlist: ${base.message}`,
      };
    }
    case "ERR_FEATURE_UNAVAILABLE_ON_PLATFORM":
      return {
        ...base,
        retryable: false,
        userTitle: "Unavailable on this platform",
        userDetail: base.message,
      };
    case "EXTERNAL_DAEMON_ATTACH_ONLY":
      return {
        ...base,
        retryable: false,
        userTitle: "External daemon protected",
        userDetail: "This daemon is externally managed (attach-only) and will not be stopped.",
      };
    case "RPC_TIMEOUT":
      return {
        ...base,
        retryable: false,
        userTitle: "Request timed out",
        userDetail: "The operation timed out while the connection remains open.",
      };
    default:
      return {
        ...base,
        userTitle: base.code === "UNKNOWN_ERROR" ? "Operation failed" : base.code,
        userDetail: base.message,
      };
  }
}

/**
 * Wraps an async client action so `ERR_ACCESS_DENIED` and structured native errors
 * are surfaced explicitly rather than swallowed.
 */
export async function runWithClientErrorHandling<T>(
  action: () => Promise<T>,
  onError?: (error: StructuredClientError) => void,
): Promise<{ ok: true; value: T } | { ok: false; error: StructuredClientError }> {
  try {
    const value = await action();
    return { ok: true, value };
  } catch (err) {
    const parsed = parseClientError(err);
    onError?.(parsed);
    return { ok: false, error: parsed };
  }
}
