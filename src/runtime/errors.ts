/**
 * Unified parser & user-facing feedback mapper for structured errors emitted by
 * `lyrel-native` and NSH capability enforcement (`ERR_ACCESS_DENIED`).
 */

export interface StructuredClientError {
  code: string;
  message: string;
  outcome?: string;
  serverId?: string;
  requestId?: string;
  daemonCode?: string;
  permission?: string;
  resource?: string;
  retryable: boolean;
  userTitle: string;
  userDetail: string;
}

/** Redacts query/URI and key-value secrets (invite tokens, passwords, tickets, private keys) from error strings. */
export function redactSecretsInMessage(raw: string): string {
  return raw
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
    return {
      code: "ERR_ACCESS_DENIED",
      message: redactSecretsInMessage(record.message ?? msg),
      permission,
      resource,
      retryable: false,
      userTitle: "Permission denied",
      userDetail: resource
        ? `Access to ${permission ?? "capability"} (${resource}) is blocked by the app manifest allowlist.`
        : `Access to ${permission ?? "capability"} is blocked by the app manifest allowlist.`,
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
      const retryable = Boolean(parsed.retryable) && outcome !== "unknown";

      return decorateUserFeedback({
        code,
        message: detail,
        outcome,
        serverId,
        requestId,
        daemonCode,
        retryable,
      });
    } catch {
      // Fall through to plain message parsing.
    }
  }

  if (msg.includes("ERR_ACCESS_DENIED")) {
    return decorateUserFeedback({
      code: "ERR_ACCESS_DENIED",
      message: redactSecretsInMessage(msg),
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
    case "ERR_ACCESS_DENIED":
      return {
        ...base,
        retryable: false,
        userTitle: "Permission denied",
        userDetail: `Blocked by app capability allowlist: ${base.message}`,
      };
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
