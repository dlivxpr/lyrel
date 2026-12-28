/**
 * Skippable 3-step first-launch Onboarding wizard:
 * 1. Detect installed **Provider** CLIs with install guidance.
 * 2. Probe / start / stop managed local **Daemon** (`127.0.0.1:6789`) with
 *    attach-only protection and honest Web/Mobile unavailability notice.
 * 3. Optional **Relay** pairing guide reusing `AddHostPairingPanel` from `src/devices/`.
 *
 * Strictly composes only `src/ui/` controls + layout primitives (`View`, `Text`, `Scroll`),
 * uses semantic tokens exclusively, never destructures props, and renders Lucide icons only.
 */
import { cleanup, effect, Scroll, signal, Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import type { LocalDaemonProbeDto } from "lyrel-native";
import { AddHostPairingPanel, type PairingClient } from "../devices";
import { parseClientError } from "../runtime/errors";
import {
  Badge,
  Button,
  currentDensity,
  Dialog,
  Icon,
  Separator,
  Sheet,
  Spinner,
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
import { completeOnboarding, skipOnboarding } from "./storage";

export interface OnboardingWizardProps {
  /** Controlled open state. */
  open: boolean;
  /** Optional initial step (`0` Providers, `1` Daemon, `2` Relay). */
  initialStep?: 0 | 1 | 2;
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
  /** Called after Step 3 finish completes and persists. */
  onCompleted?: () => void;
  /** Called after a successful Relay/Host pairing in Step 3. */
  onPaired?: (hostId: string, label: string) => void | Promise<void>;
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
  const step = signal<0 | 1 | 2>(props.initialStep ?? 0);

  // Step 1: Provider detection state.
  const providersLoading = signal(false);
  const providersSource = signal<"daemon" | "offline-catalog">("offline-catalog");
  const providers = signal<readonly DetectedProviderItem[]>([]);
  const providersError = signal<string | null>(null);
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
    if (!providersFetchedForOpen && current === 0) {
      providersFetchedForOpen = true;
      queueMicrotask(() => {
        if (!disposed && props.open) {
          void runProviderDetection();
        }
      });
    }
    if (!daemonProbedForOpen && current === 1) {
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
    void completeOnboarding().then(() => {
      props.onOpenChange?.(false);
      props.onCompleted?.();
    });
  };

  const goBack = () => {
    const cur = step();
    if (cur === 2) step.set(1);
    else if (cur === 1) step.set(0);
  };

  const goNext = () => {
    const cur = step();
    if (cur === 0) step.set(1);
    else if (cur === 1) step.set(2);
    else handleFinish();
  };

  const renderStepNav = (): JSX.Element => {
    const labels = [
      t("onboarding.steps.providers.navLabel"),
      t("onboarding.steps.daemon.navLabel"),
      t("onboarding.steps.relay.navLabel"),
    ] as const;

    return (
      <View class="flex-row flex-wrap items-center gap-1.5" role="tablist">
        {labels.map((label, idx) => {
          const targetStep = idx as 0 | 1 | 2;
          return (
            <Button
              testID={`${baseId()}-step-tab-${idx}`}
              role="tab"
              size="sm"
              variant={step() === targetStep ? "secondary" : "ghost"}
              selected={step() === targetStep}
              onPress={() => step.set(targetStep)}
            >
              {label}
            </Button>
          );
        })}
      </View>
    );
  };

  const renderProvidersStep = (): JSX.Element => (
    <View testID={`${baseId()}-step-providers`} class="gap-3">
      <View class="flex-row flex-wrap items-start justify-between gap-2">
        <View class="min-w-0 flex-1 gap-0.5">
          <Text role="header" class="text-sm font-semibold text-foreground">
            {t("onboarding.steps.providers.title")}
          </Text>
          <Text class="text-xs text-muted-foreground">
            {t("onboarding.steps.providers.desc")}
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
        return (
          <View class="gap-2">
            {list.map((item) => (
              <Surface
                testID={`${baseId()}-provider-${item.id}`}
                variant="muted"
                class="gap-1.5 border border-border p-3"
              >
                <View class="flex-row flex-wrap items-center justify-between gap-2">
                  <View class="flex-row flex-wrap items-center gap-2">
                    <Text class="text-xs font-semibold text-foreground">{item.displayName}</Text>
                    <Text class="font-mono text-xs text-muted-foreground">{item.id}</Text>
                    {item.version ? (
                      <Badge variant="outline" size="sm">
                        {item.version}
                      </Badge>
                    ) : null}
                  </View>
                  <StatusPill
                    testID={`${baseId()}-provider-status-${item.id}`}
                    size="sm"
                    dot
                    tone={providerTone(item)}
                  >
                    {providerBadgeLabel(item)}
                  </StatusPill>
                </View>
                {item.detail ? (
                  <Text class="text-xs text-muted-foreground">{item.detail}</Text>
                ) : null}
                {item.state !== "available" ? (
                  <View class="flex-row flex-wrap items-center gap-1.5">
                    <Text class="text-xs text-muted-foreground">
                      {t("onboarding.steps.providers.installHintLabel")}
                    </Text>
                    <Text class="font-mono text-xs text-foreground">{item.installHint}</Text>
                  </View>
                ) : null}
              </Surface>
            ))}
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

  const renderBody = (): JSX.Element => (
    <Scroll
      testID={`${baseId()}-body`}
      fadingEdgeLength={12}
      class="px-5 py-4"
      style={{ maxHeight: isMobile() ? 520 : 560 }}
    >
      <View class="gap-4">
        <View class="gap-1">
          <View class="flex-row flex-wrap items-center justify-between gap-2">
            <View class="flex-row items-center gap-2">
              <Icon name="sparkles" size="md" tone="primary" />
              <Text role="header" class="text-base font-semibold text-foreground">
                {t("onboarding.title")}
              </Text>
            </View>
            <Badge testID={`${baseId()}-step-badge`} variant="secondary" size="sm">
              {() =>
                t("onboarding.stepIndicator", {
                  current: String(step() + 1),
                  total: "3",
                })
              }
            </Badge>
          </View>
          <Text class="text-xs text-muted-foreground">{t("onboarding.subtitle")}</Text>
        </View>

        {renderStepNav()}

        <Separator />

        {() => {
          const cur = step();
          if (cur === 0) return renderProvidersStep();
          if (cur === 1) return renderDaemonStep();
          return renderRelayStep();
        }}
      </View>
    </Scroll>
  );

  const renderFooter = (): JSX.Element => (
    <View class="flex-row flex-wrap items-center justify-between gap-2">
      <Button
        testID={`${baseId()}-skip-btn`}
        variant="ghost"
        size="sm"
        onPress={handleSkip}
      >
        {props.reopened ? t("onboarding.closeAction") : t("onboarding.skipAction")}
      </Button>

      <View class="flex-row flex-wrap items-center gap-2">
        {() =>
          step() > 0 ? (
            <Button
              testID={`${baseId()}-back-btn`}
              variant="outline"
              size="sm"
              onPress={goBack}
            >
              {t("onboarding.backAction")}
            </Button>
          ) : null
        }
        {() =>
          step() < 2 ? (
            <Button
              testID={`${baseId()}-next-btn`}
              variant="primary"
              size="sm"
              onPress={goNext}
            >
              {t("onboarding.nextAction")}
            </Button>
          ) : (
            <Button
              testID={`${baseId()}-finish-btn`}
              variant="primary"
              size="sm"
              onPress={handleFinish}
            >
              {t("onboarding.finishAction")}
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
            reducedMotion={props.reducedMotion}
            closeOnEscape
            closeOnBackdropPress
            autoFocus
            accessibilityLabel={t("onboarding.title")}
            accessibilityDescription={t("onboarding.dismissHint")}
            style={{ maxWidth: 680 }}
            onOpenChange={({ open }) => {
              if (!open) {
                handleSkip();
              }
            }}
          >
            <View class="overflow-hidden">
              {renderBody()}
              <View class="border-t border-border bg-popover px-5 py-3">
                {renderFooter()}
              </View>
            </View>
          </Dialog>
        )
      }
    </>
  );
}
