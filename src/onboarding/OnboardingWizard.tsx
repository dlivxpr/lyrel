/** First-launch setup: appearance, providers, projects, orchestration, and desktop-only mobile guidance. */
import { cleanup, effect, platform, Scroll, signal, Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import { parseClientError } from "../runtime/errors";
import {
  Badge,
  Button,
  currentDensity,
  Dialog,
  Icon,
  IconButton,
  Separator,
  Sheet,
} from "../ui";
import {
  createDefaultProviderCliDetector,
  type DetectedProviderItem,
  type ProviderCliDetector,
} from "./detectors";
import { AppearanceStep } from "./steps/AppearanceStep";
import { MobileStep } from "./steps/MobileStep";
import { OrchestrationStep } from "./steps/OrchestrationStep";
import { ProjectsStep } from "./steps/ProjectsStep";
import { ProvidersStep } from "./steps/ProvidersStep";
import { completeOnboarding, onboardingState, saveOnboardingProgress, skipOnboarding } from "./storage";

export interface OnboardingWizardProps {
  /** Controlled open state. */
  open: boolean;
  /** Optional initial step across the five-step desktop wizard. */
  initialStep?: 0 | 1 | 2 | 3 | 4;
  /** Optional injectable Provider CLI detector. */
  providerDetector?: ProviderCliDetector;
  /** Whether the wizard was explicitly reopened from Settings (shows Close alongside Skip). */
  reopened?: boolean;
  /** Optional reduced-motion override for visual capture fixtures. */
  reducedMotion?: boolean;
  /** Called when open state changes (e.g. Escape / backdrop dismiss). */
  onOpenChange?: (open: boolean) => void;
  /** Called after one-click skip completes and persists. */
  onSkipped?: () => void;
  /** Called after completion is persisted. */
  onCompleted?: () => void;
  /** Opens the project picker from the Projects step. */
  onAddProject?: () => void;
  /** Optional stable test identifier prefix. */
  testID?: string;
}

export function OnboardingWizard(props: OnboardingWizardProps): JSX.Element {
  const step = signal<0 | 1 | 2 | 3 | 4>(
    Math.min(
      props.initialStep ?? onboardingState().currentStep,
      platform.os === "ios" || platform.os === "android" ? 3 : 4,
    ) as 0 | 1 | 2 | 3 | 4,
  );

  // Step 1: Provider detection state.
  const providersLoading = signal(false);
  const providersSource = signal<"daemon" | "offline-catalog">("offline-catalog");
  const providers = signal<readonly DetectedProviderItem[]>([]);
  const providersSorted = signal(false);
  const expandedProviderId = signal<string | null>(null);
  const providersError = signal<string | null>(null);
  const orchestrationEnabled = signal(
    onboardingState().orchestration ?? { tools: true, skills: true, cli: true },
  );
  let providersFetchedForOpen = false;

  const defaultProviders = createDefaultProviderCliDetector();

  let disposed = false;
  cleanup(() => {
    disposed = true;
  });

  const isMobile = () => currentDensity().family === "mobile";
  const lastStep = () => (isMobile() ? 3 : 4);
  const baseId = () => props.testID ?? "onboarding-wizard";

  const runProviderDetection = async () => {
    if (providersLoading()) return;
    const detector = props.providerDetector ?? defaultProviders;
    providersLoading.set(true);
    providersError.set(null);
    try {
      const result = await detector.detect();
      if (disposed) return;
      providers.set(result.items);
      providersSource.set(result.source);
      providersError.set(result.error ?? null);
    } catch (err) {
      if (disposed) return;
      const parsed = parseClientError(err);
      providersError.set(parsed.message);
    } finally {
      if (!disposed) providersLoading.set(false);
    }
  };

  // Defer initial probe via `queueMicrotask` so mounting never triggers sync signal loops.
  effect(() => {
    const isOpen = props.open;
    const current = step();
    if (!isOpen) {
      providersFetchedForOpen = false;
      return;
    }
    if (!providersFetchedForOpen && current === 1) {
      providersFetchedForOpen = true;
      queueMicrotask(() => {
        if (!disposed && props.open) {
          void runProviderDetection();
        }
      });
    }
  });

  const handleSkip = () => {
    if (props.reopened) {
      props.onOpenChange?.(false);
      return;
    }
    const current = step();
    void skipOnboarding(current).then(() => {
      props.onOpenChange?.(false);
      props.onSkipped?.();
    });
  };

  const handleFinish = () => {
    void completeOnboarding({
      currentStep: step(),
      orchestration: orchestrationEnabled(),
    }).then(() => {
      props.onOpenChange?.(false);
      props.onCompleted?.();
    });
  };

  const goToStep = (next: 0 | 1 | 2 | 3 | 4) => {
    step.set(next);
    if (!props.reopened) saveOnboardingProgress(next, orchestrationEnabled());
  };

  const renderStepNav = (): JSX.Element => {
    const labels = [
      t("onboarding.setup.steps.appearance.label"),
      t("onboarding.setup.steps.providers.label"),
      t("onboarding.setup.steps.projects.label"),
      t("onboarding.setup.steps.orchestration.label"),
      t("onboarding.setup.steps.phone.label"),
    ] as const;

    return (
      <View class={isMobile() ? "flex-row flex-wrap gap-1" : "flex-col gap-1"} role="tablist">
        {(isMobile() ? labels.slice(0, 4) : labels).map((label, idx) => {
          const targetStep = idx as 0 | 1 | 2 | 3 | 4;
          const active = () => step() === targetStep;
          const done = () => step() > targetStep;
          return (
            <View
              testID={`${baseId()}-step-tab-${idx}`}
              role="tab"
              accessibilityState={{ selected: active() }}
              accessibilityLabel={label}
              class={`w-full flex-row items-center gap-2 rounded-full px-2 py-2 ${
                active() ? "bg-surface-2" : "hover:bg-surface-2/70"
              }`}
              onPress={() => goToStep(targetStep)}
            >
              <View
                class={`size-5 shrink-0 items-center justify-center rounded-full border ${
                  done() || active()
                    ? "border-primary bg-primary"
                    : "border-border bg-transparent"
                }`}
              >
                {() =>
                  done() ? (
                    <Icon name="check" size="xs" tone="primary-foreground" />
                  ) : (
                    <Text
                      class={`text-xs font-medium ${
                        active() ? "text-primary-foreground" : "text-muted-foreground"
                      }`}
                    >
                      {String(idx + 1)}
                    </Text>
                  )
                }
              </View>
              <Text
                class={`min-w-0 flex-1 truncate text-sm ${
                  active() ? "font-medium text-foreground" : "font-normal text-muted-foreground"
                }`}
              >
                {label}
              </Text>
            </View>
          );
        })}
      </View>
    );
  };

  const renderStepContent = (): JSX.Element => {
    const cur = step();
    if (cur === 0) return <AppearanceStep baseId={baseId()} />;
    if (cur === 1) {
      return (
        <ProvidersStep
          baseId={baseId()}
          loading={providersLoading}
          source={providersSource}
          providers={providers}
          sorted={providersSorted}
          expandedProviderId={expandedProviderId}
          error={providersError}
          onRefresh={() => void runProviderDetection()}
          onToggleSort={() => providersSorted.update((value) => !value)}
          onToggleExpand={(id) => expandedProviderId.set(id)}
        />
      );
    }
    if (cur === 2) {
      return <ProjectsStep baseId={baseId()} onAddProject={props.onAddProject} />;
    }
    if (cur === 3) {
      return (
        <OrchestrationStep
          baseId={baseId()}
          orchestration={orchestrationEnabled}
          onToggle={(key, checked) =>
            orchestrationEnabled.update((value) => ({ ...value, [key]: checked }))
          }
        />
      );
    }
    return <MobileStep baseId={baseId()} />;
  };

  const renderFooter = (): JSX.Element => (
    <View class="flex-row flex-wrap items-center justify-between gap-2">
      <Button
        testID={`${baseId()}-skip-btn`}
        variant="outline"
        size="sm"
        class="rounded-full"
        onPress={handleSkip}
      >
        {props.reopened ? t("onboarding.closeAction") : t("onboarding.setup.skip")}
      </Button>

      <View class="flex-row flex-wrap items-center gap-2">
        {() =>
          step() > 0 ? (
            <Button
              testID={`${baseId()}-back-btn`}
              variant="secondary"
              size="sm"
              class="rounded-full"
              onPress={() => goToStep((step() - 1) as 0 | 1 | 2 | 3 | 4)}
            >
              {t("onboarding.backAction")}
            </Button>
          ) : null
        }
        {() =>
          step() < lastStep() ? (
            <Button
              testID={`${baseId()}-next-btn`}
              variant="primary"
              size="sm"
              class="rounded-full"
              onPress={() => goToStep((step() + 1) as 0 | 1 | 2 | 3 | 4)}
            >
              {t("onboarding.setup.continue")}
            </Button>
          ) : (
            <Button
              testID={`${baseId()}-finish-btn`}
              variant="primary"
              size="sm"
              class="rounded-full"
              onPress={handleFinish}
            >
              {t("onboarding.setup.finish")}
            </Button>
          )
        }
      </View>
    </View>
  );

  const renderBody = (): JSX.Element => (
    <View testID={`${baseId()}-body`} class="min-h-0 flex-1 flex-row">
      {!isMobile() ? (
        <View class="w-[200px] shrink-0 border-r border-border bg-surface-1 p-3">
          <View class="mb-4 flex-row items-center gap-2 px-2 py-2">
            <View class="size-5 items-center justify-center rounded-md bg-primary">
              <Icon name="sparkles" size="xs" tone="primary-foreground" />
            </View>
            <Text role="header" class="truncate text-sm font-medium text-foreground">
              {t("onboarding.setup.title")}
            </Text>
          </View>
          {() => renderStepNav()}
        </View>
      ) : null}

      <View class="min-h-0 flex-1 flex-col bg-surface-0">
        {isMobile() ? (
          <>
            <View class="gap-1 px-5 py-4">
              <View class="flex-row flex-wrap items-center justify-between gap-2">
                <View class="flex-row items-center gap-2">
                  <Icon name="sparkles" size="md" tone="primary" />
                  <Text role="header" class="text-base font-semibold text-foreground">
                    {t("onboarding.setup.title")}
                  </Text>
                </View>
                <Badge testID={`${baseId()}-step-badge`} variant="secondary" size="sm">
                  {() =>
                    t("onboarding.stepIndicator", {
                      current: String(step() + 1),
                      total: String(lastStep() + 1),
                    })
                  }
                </Badge>
              </View>
              <Text class="text-xs text-muted-foreground">{t("onboarding.subtitle")}</Text>
            </View>
            <Separator />
          </>
        ) : null}

        <Scroll
          testID={`${baseId()}-content-scroll`}
          fadingEdgeLength={12}
          class="min-h-0 flex-1 px-6 pt-5"
          contentClass="pb-6"
        >
          <View class="gap-5">
            {!isMobile() ? (
              <View class="-mb-3 flex-row justify-end">
                <IconButton
                  testID={`${baseId()}-close-btn`}
                  icon="x"
                  size="sm"
                  variant="ghost"
                  accessibilityLabel={t("ui.dismiss")}
                  onPress={handleSkip}
                />
              </View>
            ) : null}
            {isMobile() ? <View>{() => renderStepNav()}</View> : null}
            {() => renderStepContent()}
          </View>
        </Scroll>

        {!isMobile() ? (
          <View class="shrink-0 border-t border-border bg-surface-0 px-6 py-3">
            {renderFooter()}
          </View>
        ) : null}
      </View>
    </View>
  );

  return (
    <>
      {() =>
        isMobile() ? (
          <Sheet
            testID={`${baseId()}-sheet`}
            open={props.open}
            side="bottom"
            detents={["large"]}
            grabber
            closeOnEscape
            closeOnBackdropPress
            autoFocus
            accessibilityLabel={t("onboarding.title")}
            onOpenChange={({ open }) => {
              if (!open) {
                handleSkip();
              }
            }}
            footer={renderFooter()}
          >
            {renderBody()}
          </Sheet>
        ) : (
          <Dialog
            testID={`${baseId()}-dialog`}
            open={props.open}
            animation="none"
            reducedMotion={props.reducedMotion}
            closeOnEscape
            closeOnBackdropPress
            autoFocus
            accessibilityLabel={t("onboarding.title")}
            accessibilityDescription={t("onboarding.dismissHint")}
            backdropClass="bg-overlay-backdrop"
            class="m-auto flex flex-col overflow-hidden rounded-xl border border-border-accent bg-surface-0 shadow-lg"
            style={{ width: 880, height: 640, maxWidth: 880, maxHeight: 640 }}
            onOpenChange={({ open }) => {
              if (!open) {
                handleSkip();
              }
            }}
          >
            {renderBody()}
          </Dialog>
        )
      }
    </>
  );
}
