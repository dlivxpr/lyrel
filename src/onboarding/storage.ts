/**
 * Persisted completion / skip flag and shared reactive state for the skippable
 * first-launch Onboarding wizard.
 */
import { signal, Storage } from "nsh";

export const ONBOARDING_STORAGE_KEY = "lyrel.onboarding.state.v1";

export type OnboardingStatus = "pending" | "completed" | "skipped";

export interface OnboardingState {
  readonly status: OnboardingStatus;
  readonly currentStep: 0 | 1 | 2;
  readonly updatedAtMs: number;
}

const DEFAULT_ONBOARDING_STATE: OnboardingState = {
  status: "pending",
  currentStep: 0,
  updatedAtMs: 0,
};

/** Parses persisted onboarding JSON safely, falling back to `"pending"`. */
export function parseOnboardingState(raw: string | null): OnboardingState {
  if (!raw || !raw.trim()) return DEFAULT_ONBOARDING_STATE;
  try {
    const parsed = JSON.parse(raw) as Partial<OnboardingState>;
    const status: OnboardingStatus =
      parsed.status === "completed" || parsed.status === "skipped"
        ? parsed.status
        : "pending";
    const stepRaw = parsed.currentStep;
    const currentStep: 0 | 1 | 2 =
      stepRaw === 1 ? 1 : stepRaw === 2 ? 2 : 0;
    const updatedAtMs =
      typeof parsed.updatedAtMs === "number" && Number.isFinite(parsed.updatedAtMs)
        ? parsed.updatedAtMs
        : 0;
    return { status, currentStep, updatedAtMs };
  } catch {
    return DEFAULT_ONBOARDING_STATE;
  }
}

/** Returns `true` when onboarding should open automatically on launch. */
export function shouldShowOnboardingOnLaunch(
  state: OnboardingState,
  opts?: { hasProjects?: boolean; isMobile?: boolean },
): boolean {
  if (opts?.isMobile) return false;
  if (opts?.hasProjects) return false;
  return state.status === "pending";
}

/** Loads persisted onboarding state from `Storage`. */
export async function loadOnboardingState(): Promise<OnboardingState> {
  try {
    const raw = await Storage.getItem(ONBOARDING_STORAGE_KEY);
    return parseOnboardingState(raw);
  } catch {
    return DEFAULT_ONBOARDING_STATE;
  }
}

/** Persists onboarding state to `Storage` (best-effort fail-open). */
export async function saveOnboardingState(state: OnboardingState): Promise<void> {
  try {
    await Storage.setItem(ONBOARDING_STORAGE_KEY, JSON.stringify(state));
  } catch {
    // Ignore restricted storage errors so onboarding never blocks app startup.
  }
}

const onboardingStateSignal = signal<OnboardingState>(DEFAULT_ONBOARDING_STATE);
const onboardingOpenSignal = signal(false);
const onboardingReopenedSignal = signal(false);

/** Reactive persisted onboarding state snapshot. */
export function onboardingState(): OnboardingState {
  return onboardingStateSignal();
}

/** Reactive visibility flag for the shell-mounted Onboarding wizard. */
export function onboardingOpen(): boolean {
  return onboardingOpenSignal();
}

/** Whether the wizard was explicitly reopened from Settings (vs auto-launched). */
export function onboardingReopened(): boolean {
  return onboardingReopenedSignal();
}

/** Hydrates persisted onboarding state and auto-opens only when `"pending"` and not gated. */
export async function hydrateOnboardingOnLaunch(opts?: {
  hasProjects?: boolean;
  isMobile?: boolean;
}): Promise<OnboardingState> {
  const loaded = await loadOnboardingState();
  onboardingStateSignal.set(loaded);
  if (shouldShowOnboardingOnLaunch(loaded, opts)) {
    onboardingReopenedSignal.set(false);
    onboardingOpenSignal.set(true);
  }
  return loaded;
}

/** Auto-closes an auto-launched onboarding modal if initial host sync discovers existing projects. */
export function dismissOnboardingIfProjectsHydrated(hasProjects: boolean): void {
  if (hasProjects && onboardingOpenSignal() && !onboardingReopenedSignal()) {
    onboardingOpenSignal.set(false);
  }
}

/** Re-opens the Onboarding wizard from Settings (starting at Step 1). */
export function reopenOnboarding(): void {
  onboardingReopenedSignal.set(true);
  onboardingOpenSignal.set(true);
}

/** Closes the Onboarding wizard without altering its saved status if reopened. */
export function closeOnboarding(): void {
  onboardingOpenSignal.set(false);
  onboardingReopenedSignal.set(false);
}

/** Persists `"skipped"` and closes the wizard immediately. */
export async function skipOnboarding(step: 0 | 1 | 2 = 0): Promise<OnboardingState> {
  const next: OnboardingState = {
    status: "skipped",
    currentStep: step,
    updatedAtMs: Date.now(),
  };
  onboardingStateSignal.set(next);
  onboardingOpenSignal.set(false);
  onboardingReopenedSignal.set(false);
  await saveOnboardingState(next);
  return next;
}

/** Persists `"completed"` and closes the wizard immediately. */
export async function completeOnboarding(): Promise<OnboardingState> {
  const next: OnboardingState = {
    status: "completed",
    currentStep: 2,
    updatedAtMs: Date.now(),
  };
  onboardingStateSignal.set(next);
  onboardingOpenSignal.set(false);
  onboardingReopenedSignal.set(false);
  await saveOnboardingState(next);
  return next;
}

/** Resets in-memory onboarding signals (intended for deterministic tests). */
export function resetOnboardingMemoryState(): void {
  onboardingStateSignal.set(DEFAULT_ONBOARDING_STATE);
  onboardingOpenSignal.set(false);
  onboardingReopenedSignal.set(false);
}
