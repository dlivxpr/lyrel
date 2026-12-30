/**
 * Persisted completion / skip flag and shared reactive state for the skippable
 * first-launch Onboarding wizard.
 */
import { signal, Storage } from "nsh";

export const ONBOARDING_STORAGE_KEY = "lyrel.onboarding.state.v1";

export type OnboardingStatus = "pending" | "completed" | "skipped";

export interface OnboardingState {
  readonly status: OnboardingStatus;
  readonly currentStep: 0 | 1 | 2 | 3 | 4;
  readonly orchestration?: Readonly<{ tools: boolean; skills: boolean; cli: boolean }>;
  readonly mobileStepCompleted?: boolean;
  readonly updatedAtMs: number;
}

const DEFAULT_ONBOARDING_STATE: OnboardingState = {
  status: "pending",
  currentStep: 0,
  mobileStepCompleted: false,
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
    const currentStep = stepRaw === 1 || stepRaw === 2 || stepRaw === 3 || stepRaw === 4 ? stepRaw : 0;
    const updatedAtMs =
      typeof parsed.updatedAtMs === "number" && Number.isFinite(parsed.updatedAtMs)
        ? parsed.updatedAtMs
        : 0;
    return {
      status,
      currentStep,
      orchestration: parsed.orchestration ? {
        tools: parsed.orchestration.tools !== false,
        skills: parsed.orchestration.skills !== false,
        cli: parsed.orchestration.cli !== false,
      } : undefined,
      mobileStepCompleted: parsed.mobileStepCompleted === true,
      updatedAtMs,
    };
  } catch {
    return DEFAULT_ONBOARDING_STATE;
  }
}

interface OnboardingLaunchGate {
  readonly isConnected: boolean;
  readonly hasHydratedWorkspaces: boolean;
  readonly hasProjects: boolean;
  readonly isMobile: boolean;
}

export function shouldShowOnboardingOnLaunch(
  state: OnboardingState,
  gate: OnboardingLaunchGate,
): boolean {
  return state.status === "pending" && gate.isConnected && gate.hasHydratedWorkspaces &&
    !gate.hasProjects && !gate.isMobile;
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

export async function hydrateOnboardingState(): Promise<void> {
  onboardingStateSignal.set(await loadOnboardingState());
}

/** Opens at most once per root launch; never dismisses a wizard already in use. */
export function launchOnboardingIfReady(gate: OnboardingLaunchGate): boolean {
  if (onboardingOpenSignal() || !shouldShowOnboardingOnLaunch(onboardingStateSignal(), gate)) {
    return false;
  }
  onboardingReopenedSignal.set(false);
  onboardingOpenSignal.set(true);
  return true;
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

/** Saves the current step for an unfinished first-run wizard. */
export function saveOnboardingProgress(currentStep: OnboardingState["currentStep"], orchestration: OnboardingState["orchestration"]): void {
  const previous = onboardingStateSignal();
  if (previous.status !== "pending" || onboardingReopenedSignal()) return;
  const next = { ...previous, currentStep, orchestration, updatedAtMs: Date.now() };
  onboardingStateSignal.set(next);
  void saveOnboardingState(next);
}

/** Persists `"skipped"` and closes the wizard immediately. */
export async function skipOnboarding(step: 0 | 1 | 2 | 3 | 4 = 0): Promise<OnboardingState> {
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
export async function completeOnboarding(options: {
  currentStep: OnboardingState["currentStep"];
  orchestration: OnboardingState["orchestration"];
}): Promise<OnboardingState> {
  const next: OnboardingState = {
    status: "completed",
    currentStep: options.currentStep,
    orchestration: options.orchestration,
    mobileStepCompleted: options.currentStep === 4,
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
