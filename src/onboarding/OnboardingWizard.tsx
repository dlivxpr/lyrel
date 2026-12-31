/** First-launch setup: appearance, providers, projects, orchestration, and desktop-only mobile guidance. */
import { cleanup, effect, platform, Scroll, signal, Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import type { LocalDaemonProbeDto } from "lyrel-native";
import { AddHostPairingPanel, type PairingClient } from "../devices";
import { projectsMirror } from "../components/directory_state";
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
  Spinner,
  Switch,
  StatusPill,
  Surface,
  type StatusPillTone,
} from "../ui";
import {
  createDefaultLocalDaemonController,
  createDefaultProviderCliDetector,
  type DetectedProviderItem,
  type LocalDaemonController,
  type ProviderCliDetector,
} from "./detectors";
import { completeOnboarding, onboardingState, saveOnboardingProgress, skipOnboarding } from "./storage";
import { PASEO_THEME_OPTIONS } from "../ui/themes";
import { setThemePreset, themePreset } from "../store/appearance_store";

export interface OnboardingWizardProps {
  /** Controlled open state. */
  open: boolean;
  /** Optional initial step across the five-step desktop wizard. */
  initialStep?: 0 | 1 | 2 | 3 | 4;
  /** Optional injectable Provider CLI detector. */
  providerDetector?: ProviderCliDetector;
  /** Optional injectable local Daemon controller. */
  daemonController?: LocalDaemonController;
  /** Optional injectable pairing client passed to `AddHostPairingPanel`. */
  pairingClient?: PairingClient;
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
  /** Called after a successful Relay/Host pairing in Step 3. */
  onPaired?: (hostId: string, label: string) => void | Promise<void>;
  /** Keeps the pre-v0.23 three-step fixture flow isolated from the production wizard. */
  legacyThreeStep?: boolean;
  /** Optional stable test identifier prefix. */
  testID?: string;
}

function providerTone(item: DetectedProviderItem): StatusPillTone {
  switch (item.state) {
    case "available":
      return "success";
    case "unavailable":
      return "warning";
    default:
      return "muted";
  }
}

function providerBadgeLabel(item: DetectedProviderItem): string {
  switch (item.state) {
    case "available":
      return t("onboarding.steps.providers.availableBadge");
    case "unavailable":
      return t("onboarding.steps.providers.unavailableBadge");
    default:
      return t("onboarding.steps.providers.unknownBadge");
  }
}

export function OnboardingWizard(props: OnboardingWizardProps): JSX.Element {
  const step = signal<0 | 1 | 2 | 3 | 4>(Math.min(
    props.initialStep ?? onboardingState().currentStep,
    platform.os === "ios" || platform.os === "android" ? (props.legacyThreeStep ? 2 : 3) : 4,
  ) as 0 | 1 | 2 | 3 | 4);

  // Step 1: Provider detection state.
  const providersLoading = signal(false);
  const providersSource = signal<"daemon" | "offline-catalog">("offline-catalog");
  const providers = signal<readonly DetectedProviderItem[]>([]);
  const providersSorted = signal(false);
  const expandedProviderId = signal<string | null>(null);
  const providersError = signal<string | null>(null);
  const orchestrationEnabled = signal(onboardingState().orchestration ?? { tools: true, skills: true, cli: true });
  let providersFetchedForOpen = false;

  // Step 2: Local Daemon state.
  const daemonSupported = () => (props.daemonController ?? defaultDaemon).isSupported();
  const daemonListen = () => (props.daemonController ?? defaultDaemon).defaultListen();
  const daemonLoading = signal(false);
  const daemonAction = signal<"idle" | "probing" | "starting" | "stopping">("idle");
  const daemonProbe = signal<LocalDaemonProbeDto | null>(null);
  const daemonNotice = signal<string | null>(null);
  const daemonError = signal<string | null>(null);
  let daemonProbedForOpen = false;

  const defaultProviders = createDefaultProviderCliDetector();
  const defaultDaemon = createDefaultLocalDaemonController();

  let disposed = false;
  cleanup(() => {
    disposed = true;
  });

  const isMobile = () => currentDensity().family === "mobile";
  const lastStep = () => props.legacyThreeStep ? 2 : isMobile() ? 3 : 4;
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

  const runDaemonProbe = async () => {
    const controller = props.daemonController ?? defaultDaemon;
    if (!controller.isSupported()) {
      daemonProbe.set(null);
      daemonError.set(null);
      return;
    }
    if (daemonLoading()) return;
    daemonLoading.set(true);
    daemonAction.set("probing");
    daemonError.set(null);
    try {
      const probed = await controller.probe();
      if (disposed) return;
      daemonProbe.set(probed);
    } catch (err) {
      if (disposed) return;
      const parsed = parseClientError(err);
      daemonError.set(parsed.message);
    } finally {
      if (!disposed) {
        daemonLoading.set(false);
        daemonAction.set("idle");
      }
    }
  };

  const handleStartDaemon = async () => {
    const controller = props.daemonController ?? defaultDaemon;
    if (!controller.isSupported() || daemonLoading()) return;
    daemonLoading.set(true);
    daemonAction.set("starting");
    daemonError.set(null);
    daemonNotice.set(null);
    try {
      const started = await controller.startManaged(controller.defaultListen());
      if (disposed) return;
      daemonProbe.set(started);
      daemonNotice.set(
        t("onboarding.steps.daemon.startSuccess", {
          address: started.listen ?? controller.defaultListen(),
        }),
      );
    } catch (err) {
      if (disposed) return;
      const parsed = parseClientError(err);
      daemonError.set(parsed.message);
    } finally {
      if (!disposed) {
        daemonLoading.set(false);
        daemonAction.set("idle");
      }
    }
  };

  const handleStopDaemon = async () => {
    const controller = props.daemonController ?? defaultDaemon;
    if (!controller.isSupported() || daemonLoading()) return;
    daemonLoading.set(true);
    daemonAction.set("stopping");
    daemonError.set(null);
    daemonNotice.set(null);
    try {
      await controller.stopManaged(true);
      if (disposed) return;
      daemonProbe.set({
        found: false,
        desktopManaged: false,
        attachOnly: false,
        pid: null,
        listen: null,
        serverId: null,
        ownerEndpoint: null,
        version: null,
      });
      daemonNotice.set(t("onboarding.steps.daemon.stopSuccess"));
    } catch (err) {
      if (disposed) return;
      const parsed = parseClientError(err);
      daemonError.set(parsed.message);
    } finally {
      if (!disposed) {
        daemonLoading.set(false);
        daemonAction.set("idle");
      }
    }
  };

  // Defer initial probes via `queueMicrotask` so mounting never triggers sync signal loops.
  effect(() => {
    const isOpen = props.open;
    const current = step();
    if (!isOpen) {
      providersFetchedForOpen = false;
      daemonProbedForOpen = false;
      return;
    }
    if (!providersFetchedForOpen && current === (props.legacyThreeStep ? 0 : 1)) {
      providersFetchedForOpen = true;
      queueMicrotask(() => {
        if (!disposed && props.open) {
          void runProviderDetection();
        }
      });
    }
    if (!daemonProbedForOpen && props.legacyThreeStep && current === 1) {
      daemonProbedForOpen = true;
      queueMicrotask(() => {
        if (!disposed && props.open) {
          void runDaemonProbe();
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
    if (!props.legacyThreeStep && !props.reopened) saveOnboardingProgress(next, orchestrationEnabled());
  };

  const renderStepNav = (): JSX.Element => {
    const labels = props.legacyThreeStep
      ? [
        t("onboarding.steps.providers.navLabel"),
        t("onboarding.steps.daemon.navLabel"),
        t("onboarding.steps.relay.navLabel"),
      ] as const
      : [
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
                active()
                  ? "bg-surface-2"
                  : "hover:bg-surface-2/70"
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

  const renderAppearanceStep = (): JSX.Element => (
    <View testID={`${baseId()}-step-appearance`} class="gap-3">
      <View class="gap-1">
        <Text role="header" class="text-xl font-medium text-foreground">{t("onboarding.setup.steps.appearance.title")}</Text>
        <Text class="text-sm text-muted-foreground">{t("onboarding.setup.steps.appearance.description")}</Text>
      </View>
      <View class="flex-row flex-wrap gap-2.5">
        {PASEO_THEME_OPTIONS.map((option) => {
          const isSelected = () => themePreset() === option.id;
          const label = t(option.labelKey as Parameters<typeof t>[0]);
          return (
            <Button
              testID={`${baseId()}-theme-${option.id}`}
              variant="ghost"
              size="sm"
              selected={isSelected()}
              accessibilityLabel={label}
              class={`h-auto w-[118px] flex-col items-start gap-1.5 rounded-xl p-1.5 ${
                isSelected()
                  ? "border-2 border-ring bg-surface-2/60"
                  : "border border-transparent hover:bg-surface-2/40"
              }`}
              onPress={() => setThemePreset(option.id)}
            >
              <View class="w-full gap-1.5">
                {option.preview.isSplitSystem ? (
                  <View
                    testID={`${baseId()}-theme-card-system-split`}
                    class="h-14 w-full flex-row overflow-hidden rounded-lg border border-border/60"
                  >
                    <View
                      class="h-full flex-1 flex-row"
                      style={{ backgroundColor: "#ffffff" }}
                    >
                      <View
                        class="h-full w-4 gap-1 p-1"
                        style={{ backgroundColor: "#f4f4f5" }}
                      >
                        <View class="h-1 w-2 rounded-full" style={{ backgroundColor: "#18181b" }} />
                        <View class="h-1 w-1.5 rounded-full" style={{ backgroundColor: "#a1a1aa" }} />
                      </View>
                      <View class="flex-1 gap-1 p-1.5">
                        <View class="h-1 w-6 rounded-full" style={{ backgroundColor: "#18181b" }} />
                        <View class="h-1 w-4 rounded-full" style={{ backgroundColor: "#a1a1aa" }} />
                      </View>
                    </View>
                    <View
                      class="h-full flex-1 flex-row"
                      style={{ backgroundColor: option.preview.canvas }}
                    >
                      <View
                        class="h-full w-4 gap-1 p-1"
                        style={{ backgroundColor: option.preview.sidebar }}
                      >
                        <View class="h-1 w-2 rounded-full" style={{ backgroundColor: option.preview.line1 }} />
                        <View class="h-1 w-1.5 rounded-full" style={{ backgroundColor: option.preview.line2 }} />
                      </View>
                      <View class="flex-1 justify-between p-1.5">
                        <View class="gap-1">
                          <View class="h-1 w-6 rounded-full" style={{ backgroundColor: option.preview.line1 }} />
                          <View class="h-1 w-4 rounded-full" style={{ backgroundColor: option.preview.line2 }} />
                        </View>
                        <View class="h-1.5 w-3 self-end rounded-full" style={{ backgroundColor: option.preview.accent }} />
                      </View>
                    </View>
                  </View>
                ) : (
                  <View
                    class="h-14 w-full flex-row overflow-hidden rounded-lg border border-border/60"
                    style={{ backgroundColor: option.preview.canvas }}
                  >
                    <View
                      class="h-full w-7 gap-1 p-1.5"
                      style={{ backgroundColor: option.preview.sidebar }}
                    >
                      <View class="h-1 w-4 rounded-full" style={{ backgroundColor: option.preview.line1 }} />
                      <View class="h-1 w-3.5 rounded-full" style={{ backgroundColor: option.preview.line2 }} />
                      <View class="h-1 w-3 rounded-full" style={{ backgroundColor: option.preview.line2 }} />
                    </View>
                    <View class="flex-1 justify-between p-1.5">
                      <View class="gap-1">
                        <View class="h-1 w-12 rounded-full" style={{ backgroundColor: option.preview.line1 }} />
                        <View class="h-1 w-9 rounded-full" style={{ backgroundColor: option.preview.line2 }} />
                        <View class="h-1 w-10 rounded-full" style={{ backgroundColor: option.preview.line2 }} />
                      </View>
                      <View class="flex-row items-center justify-between">
                        <View class="h-1.5 w-8 rounded-sm" style={{ backgroundColor: option.preview.sidebar }} />
                        <View class="h-1.5 w-5 rounded-full" style={{ backgroundColor: option.preview.accent }} />
                      </View>
                    </View>
                  </View>
                )}
                <Text
                  class={`px-0.5 text-xs ${
                    isSelected() ? "font-semibold text-foreground" : "text-muted-foreground"
                  }`}
                >
                  {label}
                </Text>
              </View>
            </Button>
          );
        })}
      </View>
    </View>
  );

  const renderProjectsStep = (): JSX.Element => (
    <View testID={`${baseId()}-step-projects`} class="gap-3">
      <View class="gap-1">
        <Text role="header" class="text-xl font-medium text-foreground">{t("onboarding.setup.steps.projects.title")}</Text>
        <Text class="text-sm text-muted-foreground">{t("onboarding.setup.steps.projects.description")}</Text>
      </View>
      {props.onAddProject ? (
        <Button
          testID={`${baseId()}-projects-add-btn`}
          variant="outline"
          size="sm"
          class="self-start rounded-full"
          onPress={props.onAddProject}
        >
          <View class="flex-row items-center gap-1.5">
            <Icon name="plus" size="xs" tone="foreground" />
            <Text class="text-xs font-medium text-foreground">
              {t("onboarding.setup.steps.projects.addProject")}
            </Text>
          </View>
        </Button>
      ) : null}
      {projectsMirror().map((project) => (
        <View class="gap-0.5 border-b border-border py-2">
          <Text class="text-xs font-semibold text-foreground">{project.customName ?? project.displayName}</Text>
          <Text class="text-xs text-muted-foreground">{project.rootPath}</Text>
        </View>
      ))}
      <Surface testID={`${baseId()}-projects-history-slot`} variant="muted" class="gap-1 border border-border p-3">
        <Text class="text-xs font-semibold text-foreground">{t("onboarding.steps.projects.historyTitle")}</Text>
        <Text class="text-xs text-muted-foreground">{t("onboarding.steps.projects.historyEmpty")}</Text>
      </Surface>
    </View>
  );

  const renderProvidersStep = (): JSX.Element => (
    <View testID={`${baseId()}-step-providers`} class="gap-3">
      <View class="flex-row flex-wrap items-start justify-between gap-2">
        <View class="min-w-0 flex-1 gap-1">
          <Text role="header" class="text-xl font-medium text-foreground">
            {t("onboarding.setup.steps.providers.title")}
          </Text>
          <Text class="text-sm text-muted-foreground">
            {t("onboarding.setup.steps.providers.description")}
          </Text>
        </View>
        <Button
          testID={`${baseId()}-providers-refresh-btn`}
          variant="outline"
          size="sm"
          loading={providersLoading()}
          disabled={providersLoading()}
          onPress={() => void runProviderDetection()}
        >
          {t("onboarding.steps.providers.refreshAction")}
        </Button>
      </View>

      {() =>
        providersSource() === "offline-catalog" ? (
          <Surface
            testID={`${baseId()}-providers-offline-notice`}
            variant="muted"
            class="flex-row items-start gap-2 border border-border p-3"
          >
            <Icon name="info" size="sm" tone="info" />
            <Text class="min-w-0 flex-1 text-xs text-muted-foreground">
              {t("onboarding.steps.providers.offlineNotice")}
            </Text>
          </Surface>
        ) : null
      }

      {() => {
        const err = providersError();
        if (!err) return null;
        return (
          <Surface
            testID={`${baseId()}-providers-error`}
            variant="muted"
            class="flex-row items-start gap-2 border border-destructive p-3"
          >
            <Icon name="alert-circle" size="sm" tone="destructive" />
            <Text class="min-w-0 flex-1 text-xs text-destructive">
              {t("onboarding.steps.providers.errorPrefix", { message: err })}
            </Text>
          </Surface>
        );
      }}

      {() => {
        if (providersLoading() && providers().length === 0) {
          return (
            <View class="flex-row items-center gap-2 py-4">
              <Spinner size="sm" accessibilityLabel={t("onboarding.steps.providers.checking")} />
              <Text class="text-xs text-muted-foreground">
                {t("onboarding.steps.providers.checking")}
              </Text>
            </View>
          );
        }
        const list = providers();
        if (list.length === 0) {
          return (
            <Text class="text-xs text-muted-foreground">
              {t("onboarding.steps.providers.empty")}
            </Text>
          );
        }
        const ordered = [...list].sort((a, b) => {
          if (!providersSorted()) return 0;
          const availability = Number(b.state === "available") - Number(a.state === "available");
          return availability || a.displayName.localeCompare(b.displayName);
        });
        return (
          <View class="gap-2">
            <Button
              testID={`${baseId()}-providers-sort-btn`}
              variant="outline"
              size="sm"
              onPress={() => providersSorted.update((value) => !value)}
            >
              {t("onboarding.steps.providers.sortAction")}
            </Button>
            {ordered.map((item) => {
              const expanded = expandedProviderId() === item.id;
              return (
                <Surface
                  testID={`${baseId()}-provider-${item.id}`}
                  variant="muted"
                  class="gap-1.5 border border-border p-3"
                >
                  <View class="flex-row flex-wrap items-center justify-between gap-2">
                    <Button
                      testID={`${baseId()}-provider-details-${item.id}`}
                      variant="ghost"
                      size="sm"
                      onPress={() => expandedProviderId.set(expanded ? null : item.id)}
                    >
                      <View class="flex-row flex-wrap items-center gap-2">
                        <Text class="text-xs font-semibold text-foreground">{item.displayName}</Text>
                        <Text class="font-mono text-xs text-muted-foreground">{item.id}</Text>
                        {item.version ? <Badge variant="outline" size="sm">{item.version}</Badge> : null}
                        <Icon name={expanded ? "chevron-down" : "chevron-right"} size="sm" tone="muted-foreground" />
                      </View>
                    </Button>
                    <View class="flex-row flex-wrap items-center gap-2">
                      <StatusPill
                        testID={`${baseId()}-provider-status-${item.id}`}
                        size="sm"
                        dot
                        tone={providerTone(item)}
                      >
                        {providerBadgeLabel(item)}
                      </StatusPill>
                    </View>
                  </View>
                  {expanded && item.detail ? <Text class="text-xs text-muted-foreground">{item.detail}</Text> : null}
                  {item.state !== "available" ? (
                    <View class="flex-row flex-wrap items-center gap-1.5">
                      <Text class="text-xs text-muted-foreground">{t("onboarding.steps.providers.installHintLabel")}</Text>
                      <Text class="font-mono text-xs text-foreground">{item.installHint}</Text>
                    </View>
                  ) : null}
                </Surface>
              );
            })}
          </View>
        );
      }}
    </View>
  );

  const renderDaemonStep = (): JSX.Element => (
    <View testID={`${baseId()}-step-daemon`} class="gap-3">
      <View class="gap-0.5">
        <Text role="header" class="text-sm font-semibold text-foreground">
          {t("onboarding.steps.daemon.title")}
        </Text>
        <Text class="text-xs text-muted-foreground">
          {t("onboarding.steps.daemon.desc")}
        </Text>
      </View>

      {() => {
        if (!daemonSupported()) {
          return (
            <Surface
              testID={`${baseId()}-daemon-unavailable-notice`}
              variant="muted"
              class="gap-2 border border-border p-3"
            >
              <View class="flex-row items-center gap-2">
                <StatusPill size="sm" dot tone="muted">
                  {t("onboarding.steps.daemon.statusUnavailable")}
                </StatusPill>
              </View>
              <Text class="text-xs text-muted-foreground">
                {t("onboarding.steps.daemon.unavailableNotice")}
              </Text>
            </Surface>
          );
        }

        const probe = daemonProbe();
        const isRunning = Boolean(probe?.found);
        const isManaged = Boolean(probe?.found && probe.desktopManaged);
        const isExternal = Boolean(probe?.found && probe.attachOnly);

        const tone: StatusPillTone = isManaged
          ? "success"
          : isExternal
            ? "info"
            : "warning";
        const label = isManaged
          ? t("onboarding.steps.daemon.statusRunningManaged")
          : isExternal
            ? t("onboarding.steps.daemon.statusRunningExternal")
            : t("onboarding.steps.daemon.statusNotRunning");

        return (
          <View class="gap-3">
            <Surface
              testID={`${baseId()}-daemon-status-card`}
              variant="muted"
              class="gap-2 border border-border p-3"
            >
              <View class="flex-row flex-wrap items-center justify-between gap-2">
                <Text class="text-xs font-semibold text-foreground">
                  {t("onboarding.steps.daemon.statusHeading")}
                </Text>
                <StatusPill testID={`${baseId()}-daemon-status-pill`} size="sm" dot tone={tone}>
                  {label}
                </StatusPill>
              </View>

              <Text class="font-mono text-xs text-muted-foreground tabular-nums">
                {t("onboarding.steps.daemon.listenLabel", {
                  address: probe?.listen ?? daemonListen(),
                })}
              </Text>
              {probe?.pid ? (
                <Text class="font-mono text-xs text-muted-foreground tabular-nums">
                  {t("onboarding.steps.daemon.pidLabel", { pid: String(probe.pid) })}
                </Text>
              ) : null}
              {probe?.serverId ? (
                <Text class="font-mono text-xs text-muted-foreground">
                  {t("onboarding.steps.daemon.serverIdLabel", { serverId: probe.serverId })}
                </Text>
              ) : null}
              {probe?.version ? (
                <Text class="font-mono text-xs text-muted-foreground">
                  {t("onboarding.steps.daemon.versionLabel", { version: probe.version })}
                </Text>
              ) : null}

              {isExternal ? (
                <Text
                  testID={`${baseId()}-daemon-attach-only-notice`}
                  class="text-xs text-foreground"
                >
                  {t("onboarding.steps.daemon.attachOnlyNotice")}
                </Text>
              ) : null}
            </Surface>

            <View class="flex-row flex-wrap items-center gap-2">
              <Button
                testID={`${baseId()}-daemon-probe-btn`}
                variant="outline"
                size="sm"
                loading={daemonAction() === "probing"}
                disabled={daemonLoading()}
                onPress={() => void runDaemonProbe()}
              >
                {t("onboarding.steps.daemon.probeAction")}
              </Button>
              {!isRunning ? (
                <Button
                  testID={`${baseId()}-daemon-start-btn`}
                  variant="primary"
                  size="sm"
                  loading={daemonAction() === "starting"}
                  disabled={daemonLoading()}
                  onPress={() => void handleStartDaemon()}
                >
                  {daemonAction() === "starting"
                    ? t("onboarding.steps.daemon.starting")
                    : t("onboarding.steps.daemon.startAction")}
                </Button>
              ) : null}
              {isManaged ? (
                <Button
                  testID={`${baseId()}-daemon-stop-btn`}
                  variant="destructive"
                  size="sm"
                  loading={daemonAction() === "stopping"}
                  disabled={daemonLoading()}
                  onPress={() => void handleStopDaemon()}
                >
                  {daemonAction() === "stopping"
                    ? t("onboarding.steps.daemon.stopping")
                    : t("onboarding.steps.daemon.stopAction")}
                </Button>
              ) : null}
            </View>
          </View>
        );
      }}

      {() => {
        const msg = daemonNotice();
        if (!msg) return null;
        return (
          <Surface
            testID={`${baseId()}-daemon-notice`}
            variant="muted"
            class="flex-row items-center gap-2 border border-border p-2.5"
          >
            <Icon name="check-circle" size="sm" tone="success" />
            <Text class="min-w-0 flex-1 text-xs text-foreground">{msg}</Text>
          </Surface>
        );
      }}

      {() => {
        const err = daemonError();
        if (!err) return null;
        return (
          <Surface
            testID={`${baseId()}-daemon-error`}
            variant="muted"
            class="flex-row items-center gap-2 border border-destructive p-2.5"
          >
            <Icon name="alert-circle" size="sm" tone="destructive" />
            <Text class="min-w-0 flex-1 text-xs text-destructive">
              {t("onboarding.steps.daemon.errorPrefix", { message: err })}
            </Text>
          </Surface>
        );
      }}
    </View>
  );

  const renderRelayStep = (): JSX.Element => (
    <View testID={`${baseId()}-step-relay`} class="gap-3">
      <View class="gap-1">
        <View class="flex-row flex-wrap items-center gap-2">
          <Text role="header" class="text-sm font-semibold text-foreground">
            {t("onboarding.steps.relay.title")}
          </Text>
          <Badge variant="outline" size="sm">
            {t("onboarding.steps.relay.optionalBadge")}
          </Badge>
        </View>
        <Text class="text-xs text-muted-foreground">
          {t("onboarding.steps.relay.desc")}
        </Text>
      </View>

      <AddHostPairingPanel
        testID={`${baseId()}-pairing-panel`}
        client={props.pairingClient}
        onPaired={props.onPaired}
      />

      <Surface variant="muted" class="gap-1 border border-border p-3">
        <Text class="text-xs text-foreground">{t("onboarding.steps.relay.skipHint")}</Text>
        <Text class="text-xs text-muted-foreground">
          {t("onboarding.steps.relay.manageLaterHint")}
        </Text>
      </Surface>
    </View>
  );

  const renderStepContent = (): JSX.Element => {
    const cur = step();
    if (props.legacyThreeStep) {
      if (cur === 0) return renderProvidersStep();
      if (cur === 1) return renderDaemonStep();
      return renderRelayStep();
    }
    if (cur === 0) return renderAppearanceStep();
    if (cur === 1) return renderProvidersStep();
    if (cur === 2) return renderProjectsStep();
    if (cur === 3) {
      return (
        <View testID={`${baseId()}-step-orchestration`} class="gap-3">
          <Text role="header" class="text-sm font-semibold text-foreground">{t("onboarding.steps.orchestration.title")}</Text>
          <Text class="text-xs text-muted-foreground">{t("onboarding.steps.orchestration.desc")}</Text>
          <View class="gap-2">
            {(["tools", "skills", "cli"] as const).map((key) => (
              <View class="flex-row items-center justify-between gap-3 rounded-md border border-border p-2.5">
                <Text class="min-w-0 flex-1 text-xs text-foreground">
                  {key === "tools" ? t("onboarding.steps.orchestration.tools") : key === "skills" ? t("onboarding.steps.orchestration.skills") : t("onboarding.steps.orchestration.cli")}
                </Text>
                <Switch
                  testID={`${baseId()}-orchestration-${key}-switch`}
                  checked={orchestrationEnabled()[key]}
                  accessibilityLabel={
                    key === "tools"
                      ? t("onboarding.steps.orchestration.tools")
                      : key === "skills"
                        ? t("onboarding.steps.orchestration.skills")
                        : t("onboarding.steps.orchestration.cli")
                  }
                  onChange={({ checked }) => orchestrationEnabled.update((value) => ({ ...value, [key]: checked }))}
                />
              </View>
            ))}
          </View>
        </View>
      );
    }
    return (
      <View testID={`${baseId()}-step-mobile`} class="gap-3">
        <Text role="header" class="text-sm font-semibold text-foreground">{t("onboarding.steps.mobile.title")}</Text>
        <Text class="text-xs text-muted-foreground">{t("onboarding.steps.mobile.desc")}</Text>
        <Surface variant="muted" class="gap-2 border border-border p-3">
          <Text class="text-xs text-foreground">{t("onboarding.steps.mobile.download")}</Text>
          <Text class="text-xs text-muted-foreground">{t("onboarding.steps.mobile.pairingHint")}</Text>
        </Surface>
      </View>
    );
  };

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
              <View class="flex-row justify-end -mb-3">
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
