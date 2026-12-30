/** Pure projections for the bounded provider authentication client seam. */

export interface AuthenticationSourceLike {
  readonly id: string;
  readonly pluginId?: string | null;
  readonly label?: string | null;
  readonly status?: string | null;
}

export interface AuthenticationAttemptLike {
  readonly id: string;
  readonly state?: string | null;
  readonly message?: string | null;
  readonly error?: string | null;
}

export type AuthenticationAttemptState =
  | "waiting"
  | "pending"
  | "succeeded"
  | "failed"
  | "cancelled"
  | "expired"
  | "unknown";

const TERMINAL_STATES: Record<string, true> = {
  succeeded: true,
  failed: true,
  cancelled: true,
  expired: true,
};

/** Matches daemon auth sources to a provider without inventing a second identity map. */
export function findAuthenticationSource(
  sources: readonly AuthenticationSourceLike[],
  providerId: string,
): AuthenticationSourceLike | null {
  const target = providerId.trim().toLowerCase();
  if (!target) return null;
  return (
    sources.find(
      (source) =>
        source.id.trim().toLowerCase() === target ||
        source.pluginId?.trim().toLowerCase() === target,
    ) ?? null
  );
}

/** Normalizes the protocol state before rendering a stable client status. */
export function normalizeAuthenticationAttemptState(
  state: unknown,
): AuthenticationAttemptState {
  const value = typeof state === "string" ? state.trim().toLowerCase() : "";
  return value === "waiting" || value === "pending" || value === "succeeded" ||
    value === "failed" || value === "cancelled" || value === "expired"
    ? value
    : "unknown";
}

/** Terminal attempts must not be restored as active client state. */
export function isAuthenticationAttemptTerminal(state: unknown): boolean {
  const normalized = normalizeAuthenticationAttemptState(state);
  return TERMINAL_STATES[normalized] === true;
}

/** Returns a deterministic status message for an attempt, preferring errors. */
export function authenticationAttemptMessage(
  attempt: AuthenticationAttemptLike | null,
  unsupportedMessage: string,
): string {
  if (!attempt) return unsupportedMessage;
  const error = attempt.error?.trim();
  if (error) return error;
  const message = attempt.message?.trim();
  return message || normalizeAuthenticationAttemptState(attempt.state);
}
