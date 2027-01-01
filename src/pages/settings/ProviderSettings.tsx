import { cleanup, Clipboard, computed, effect, openUrl, signal, Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import {
  HostRuntime,
  type AvailableProviderDto,
  type HostApi,
  type ProviderInstallationInfoDto,
  type ProviderInstanceDto,
  type ProviderUpdateCheckResultDto,
  type ProviderUpdateOutcomeDto,
} from "lyrel-native";
import { parseProviderSnapshots, type ProviderCatalogSnapshot } from "../../composer/draft_options";
import { hostsMirror } from "../../components/directory_state";
import { ProviderAuthenticationSection } from "../../components/ProviderAuthenticationSection";
import {
  buildCustomAcpConfigJson,
  extractCustomModels,
  findProviderPreferenceOverride,
  formatCustomArgsText,
  formatCustomEnvText,
  moveProviderIdInOrder,
  parseCustomAcpConfigJson,
  parseCustomArgsText,
  parseCustomEnvText,
  parseProviderPreferencesDto,
  resolveProviderStatus,
  validateCustomAcpCommand,
  withCustomModelsInProviderOptions,
  type CustomCommandProblem,
  type CustomModelEntry,
  type ParsedProviderPreferences,
  type ProviderStatusProjection,
} from "../../components/provider_auth_projection";
import {
  AdaptiveModalSheet,
  Alert,
  AlertDialog,
  Badge,
  Button,
  Field,
  Icon,
  IconButton,
  Input,
  Menu,
  MenuItem,
  MenuSeparator,
  ProviderIcon,
  Select,
  SettingsAddRow,
  SettingsCard,
  SettingsDetailHeader,
  SettingsDetailRow,
  SettingsListAndItem,
  SettingsRow,
  SettingsSection,
  SettingsSplitContext,
  Spinner,
  StatusPill,
  Surface,
  Switch,
  Textarea,
} from "../../ui";

const PROVIDER_DISPLAY_NAMES: Record<string, string> = {
  claude: "Claude",
  codex: "Codex",
  copilot: "Copilot",
  opencode: "OpenCode",
  pi: "Pi",
  omp: "Oh My Pi",
  antigravity: "Antigravity",
  cursor: "Cursor",
  kimi: "Kimi",
  goose: "Goose",
  hermes: "Hermes",
  kiro: "Kiro",
  vibe: "Mistral Vibe",
  "mistral-vibe": "Mistral Vibe",
  muse: "Muse Code",
  "muse-code": "Muse Code",
  trae: "Trae",
  traecli: "Trae",
  fx: "fx",
  hoplite: "Hoplite",
};

const CANONICAL_PROVIDER_ORDER: readonly string[] = [
  "claude",
  "codex",
  "copilot",
  "opencode",
  "pi",
  "omp",
  "kimi",
  "cursor",
  "goose",
  "kiro",
  "antigravity",
  "vibe",
  "mistral-vibe",
  "muse",
  "muse-code",
  "trae",
  "fx",
  "hermes",
  "hoplite",
];

function canonicalRank(id: string): number {
  const lower = id.toLowerCase();
  if (lower === "mock" || lower === "mock-slow") return 10_000;
  const idx = CANONICAL_PROVIDER_ORDER.indexOf(lower);
  return idx >= 0 ? idx : 1_000;
}

/** Sorts providers into persisted preference order, falling back to Paseo canonical order with `mock` last. */
export function sortProvidersForDisplay(
  list: readonly AvailableProviderDto[],
  persistedOrder?: readonly string[] | null,
): AvailableProviderDto[] {
  const orderMap = new Map<string, number>();
  if (persistedOrder && persistedOrder.length > 0) {
    persistedOrder.forEach((id, idx) => {
      const key = id.trim().toLowerCase();
      if (key && !orderMap.has(key)) orderMap.set(key, idx);
    });
  }
  return list
    .filter((p): p is AvailableProviderDto => Boolean(p && typeof p.provider === "string"))
    .sort((a, b) => {
      const oa = orderMap.get(a.provider.toLowerCase());
      const ob = orderMap.get(b.provider.toLowerCase());
      if (oa !== undefined && ob !== undefined && oa !== ob) return oa - ob;
      if (oa !== undefined && ob === undefined) {
        const rb = canonicalRank(b.provider);
        return rb >= 10_000 ? -1 : -1;
      }
      if (ob !== undefined && oa === undefined) {
        const ra = canonicalRank(a.provider);
        return ra >= 10_000 ? 1 : 1;
      }
      const ra = canonicalRank(a.provider);
      const rb = canonicalRank(b.provider);
      if (ra !== rb) return ra - rb;
      return formatProviderName(a).localeCompare(formatProviderName(b));
    });
}

export function formatProviderName(p: AvailableProviderDto | null | undefined): string {
  if (!p || typeof p.provider !== "string" || !p.provider) return "";
  const mapped = PROVIDER_DISPLAY_NAMES[p.provider.toLowerCase()];
  if (mapped) return mapped;
  if (p.label && p.label !== p.provider) return p.label;
  if (p.displayName && p.displayName !== p.provider) return p.displayName;
  return p.provider.charAt(0).toUpperCase() + p.provider.slice(1);
}

function iconProviderFor(p: AvailableProviderDto | null | undefined): string {
  if (!p || typeof p.provider !== "string") return "";
  if (p.extends && p.extends !== "acp") return p.extends;
  return p.provider;
}

function formatRefreshPolicyLabel(policy: string): string {
  if (policy === "on_demand") return t("settings.providers.refreshPolicyOnDemand");
  if (policy === "background") return t("settings.providers.refreshPolicyBackground");
  return policy;
}

function statusPillLabel(status: ProviderStatusProjection): string {
  switch (status.kind) {
    case "checking":
      return t("settings.providers.installation.checking");
    case "updating":
      return status.latestVersion
        ? t("settings.providers.list.updatingTo", { version: status.latestVersion })
        : t("settings.providers.installation.updating");
    case "notInstalled":
      return t("settings.providers.statuses.notInstalled");
    case "disabled":
      return t("settings.providers.statuses.disabled");
    case "requiresSetup":
      return t("settings.providers.statuses.requiresSetup");
    case "error":
      return t("settings.providers.statuses.unavailable");
    case "updateAvailable":
      return t("settings.providers.installation.updateAvailable");
    case "available":
      return t("settings.providers.statuses.available");
  }
}

function rowHintFor(
  p: AvailableProviderDto,
  status: ProviderStatusProjection,
  snap: ProviderCatalogSnapshot | undefined,
): { text: string; tone: "muted" | "error" | "info" } {
  switch (status.kind) {
    case "checking":
      return { text: t("settings.providers.installation.checking"), tone: "muted" };
    case "updating":
      return {
        text: status.latestVersion
          ? t("settings.providers.list.updatingTo", { version: status.latestVersion })
          : t("settings.providers.installation.updating"),
        tone: "info",
      };
    case "notInstalled":
      return { text: t("settings.providers.statuses.notInstalled"), tone: "muted" };
    case "disabled":
      return { text: t("settings.providers.statuses.disabled"), tone: "muted" };
    case "requiresSetup":
      return { text: t("settings.providers.statuses.requiresSetup"), tone: "muted" };
    case "error":
      return {
        text:
          status.errorMessage ??
          t("settings.providers.diagnostic.unknownError"),
        tone: "error",
      };
    case "updateAvailable": {
      const parts = [
        t("settings.providers.installation.updateAvailable"),
        status.latestVersion ?? status.version,
      ].filter(Boolean);
      return { text: parts.join(" · "), tone: "info" };
    }
    case "available": {
      const modelLabel =
        status.modelCount === 1
          ? t("settings.providers.models.one")
          : status.modelCount > 1
            ? t("settings.providers.models.many", { count: status.modelCount })
            : null;
      if (!snap && p.catalogRefresh === "on_demand") {
        return {
          text: status.version
            ? `${status.version} · ${t("settingsProviders.catalogNotProbed")}`
            : t("settingsProviders.catalogNotProbed"),
          tone: "muted",
        };
      }
      const parts = [status.version, modelLabel].filter(Boolean);
      return {
        text: parts.length > 0 ? parts.join(" · ") : t("settings.providers.statuses.available"),
        tone: "muted",
      };
    }
  }
}

function customCommandProblemText(problem: CustomCommandProblem): string {
  switch (problem) {
    case "empty":
      return t("settings.providers.customCommand.invalidCommand");
    case "unclosedQuote":
      return t("settings.providers.customCommand.problems.unclosedQuote");
    case "emptyArgument":
      return t("settings.providers.customCommand.problems.emptyArgument");
    case "homePath":
      return t("settings.providers.customCommand.problems.homePath");
    case "assignment":
      return t("settings.providers.customCommand.problems.assignment");
  }
}

// ── Diagnostic Sheet ──────────────────────────────────────────────────────────

export interface DiagnosticSheetProps {
  readonly hostId: string;
  readonly provider: AvailableProviderDto | null;
  readonly open: boolean;
  readonly onClose: () => void;
}

/**
 * Provider troubleshooting diagnostic modal (`AdaptiveModalSheet`) matching Paseo
 * `paseo/packages/app/src/provider-settings/internal/diagnostic-sheet.tsx`.
 */
export function DiagnosticSheet(props: DiagnosticSheetProps): JSX.Element {
  const diagnostic = signal<string | null>(null);
  const loading = signal(false);
  const copyFeedback = signal<string | null>(null);
  let fetchSeq = 0;
  let disposed = false;

  const fetchDiagnostic = async (providerId: string) => {
    const seq = ++fetchSeq;
    loading.set(true);
    copyFeedback.set(null);
    let api: HostApi | null = null;
    try {
      api = HostRuntime.getApi(props.hostId);
      const res = await api.getProviderDiagnostic(providerId);
      if (!disposed && seq === fetchSeq) {
        diagnostic.set(res.diagnostic || null);
      }
    } catch (err) {
      if (!disposed && seq === fetchSeq) {
        diagnostic.set(
          err instanceof Error ? err.message : t("settings.providers.diagnostic.failedToFetch"),
        );
      }
    } finally {
      api?.dispose();
      if (!disposed && seq === fetchSeq) loading.set(false);
    }
  };

  effect(() => {
    const isOpen = props.open;
    const providerId = props.provider?.provider ?? null;
    if (isOpen && providerId) {
      queueMicrotask(() => {
        if (!disposed) void fetchDiagnostic(providerId);
      });
    } else {
      fetchSeq += 1;
      queueMicrotask(() => {
        if (!disposed) {
          diagnostic.set(null);
          copyFeedback.set(null);
          loading.set(false);
        }
      });
    }
  });

  cleanup(() => {
    disposed = true;
    fetchSeq += 1;
  });

  const handleCopy = async () => {
    const text = diagnostic();
    if (!text) return;
    try {
      await Clipboard.writeText(text);
      copyFeedback.set(t("common.states.copiedLabel", { label: t("settings.providers.diagnostic.copyLabel") }));
    } catch {
      copyFeedback.set(t("settings.providers.diagnostic.copyFailed"));
    }
  };

  return (
    <AdaptiveModalSheet
      testID="provider-diagnostic-sheet"
      open={props.open}
      title={t("settings.providers.diagnostic.title")}
      subtitle={props.provider ? formatProviderName(props.provider) : undefined}
      maxWidth={540}
      height={420}
      headerActions={
        <View class="flex-row items-center gap-1">
          <IconButton
            testID="provider-diagnostic-copy-btn"
            icon="copy"
            size="sm"
            variant="ghost"
            disabled={!diagnostic()}
            accessibilityLabel={t("settings.providers.diagnostic.copyAccessibility")}
            onPress={() => void handleCopy()}
          />
          <IconButton
            testID="provider-diagnostic-refresh-btn"
            icon="rotate-cw"
            size="sm"
            variant="ghost"
            disabled={loading() || !props.provider}
            accessibilityLabel={
              loading()
                ? t("settings.providers.diagnostic.refreshingAccessibility")
                : t("settings.providers.diagnostic.refreshAccessibility")
            }
            onPress={() => {
              if (props.provider && !loading()) void fetchDiagnostic(props.provider.provider);
            }}
          />
        </View>
      }
      footer={
        <View class="flex-row items-center justify-between gap-2">
          <View class="min-w-0 flex-1">
            {() =>
              copyFeedback() ? (
                <Text testID="provider-diagnostic-copy-feedback" class="text-xs text-muted-foreground">
                  {copyFeedback()}
                </Text>
              ) : null
            }
          </View>
          <View class="flex-row items-center gap-2">
            {() =>
              props.provider?.docsUrl ? (
                <Button
                  testID="provider-diagnostic-docs-btn"
                  variant="outline"
                  size="sm"
                  onPress={() => {
                    if (props.provider?.docsUrl) {
                      void openUrl(props.provider.docsUrl).catch(() => {});
                    }
                  }}
                >
                  <View class="flex-row items-center gap-1">
                    <Text class="text-xs text-foreground">{t("settings.providers.detail.docs")}</Text>
                    <Icon name="external-link" size="xs" tone="muted-foreground" />
                  </View>
                </Button>
              ) : null
            }
            <Button
              testID="provider-diagnostic-done-btn"
              variant="secondary"
              size="sm"
              onPress={props.onClose}
            >
              {t("common.actions.close")}
            </Button>
          </View>
        </View>
      }
      onOpenChange={({ open }) => {
        if (!open) props.onClose();
      }}
    >
      {() => {
        if (loading() && !diagnostic()) {
          return (
            <Surface variant="card" class="flex-row items-center gap-2 border border-border p-4">
              <Spinner accessibilityLabel={t("settings.providers.diagnostic.running")} />
              <Text class="text-xs text-muted-foreground">
                {t("settings.providers.diagnostic.running")}
              </Text>
            </Surface>
          );
        }
        const text = diagnostic();
        if (!text) {
          return (
            <Surface variant="card" class="border border-border p-4">
              <Text class="text-xs text-muted-foreground">
                {t("settings.providers.diagnostic.none")}
              </Text>
            </Surface>
          );
        }
        return (
          <Surface
            testID="provider-diagnostic-content"
            variant="muted"
            class="border border-border p-3"
          >
            <Text class="font-mono text-xs text-foreground">
              {text}
            </Text>
          </Surface>
        );
      }}
    </AdaptiveModalSheet>
  );
}

// ── Add Provider Sheet ────────────────────────────────────────────────────────

export interface AddProviderSheetProps {
  readonly hostId: string;
  readonly open: boolean;
  readonly initialStep?: "choose" | "duplicate" | "custom";
  readonly initialBaseId?: string | null;
  readonly providers: readonly AvailableProviderDto[];
  readonly onClose: () => void;
  readonly onAdded: (providerId: string) => void;
}

/**
 * Add Provider modal (`AdaptiveModalSheet`) matching Paseo
 * `add-provider-sheet.tsx` + `duplicate-form.tsx` + `custom-command-form.tsx`.
 */
export function AddProviderSheet(props: AddProviderSheetProps): JSX.Element {
  const step = signal<"choose" | "duplicate" | "custom">("choose");
  const instId = signal("");
  const extendsId = signal("");
  const displayName = signal("");
  const configJson = signal("{}");
  const credsDir = signal("");
  const isolateCreds = signal(false);

  // Friendly Custom ACP (`extends: "acp"`) draft signals
  const acpCommand = signal("");
  const acpArgs = signal("");
  const acpEnv = signal("");
  const acpCredsEnv = signal("");
  const acpWorkspaceOnly = signal(false);
  const acpCommandError = signal<string | null>(null);

  const formError = signal<string | null>(null);
  const saving = signal(false);

  const resetForm = (kind: "choose" | "duplicate" | "custom", baseOverride?: string | null) => {
    step.set(kind);
    instId.set("");
    const firstBase =
      props.providers.find((p) => Boolean(p && p.provider && !p.extends)) ??
      props.providers.find((p) => Boolean(p && p.provider));
    extendsId.set(
      kind === "custom"
        ? "acp"
        : (baseOverride && baseOverride.trim()) || firstBase?.provider || "claude",
    );
    displayName.set("");
    configJson.set("{}");
    credsDir.set("");
    isolateCreds.set(false);
    acpCommand.set("");
    acpArgs.set("");
    acpEnv.set("");
    acpCredsEnv.set("");
    acpWorkspaceOnly.set(false);
    acpCommandError.set(null);
    formError.set(null);
  };

  effect(() => {
    const isOpen = props.open;
    const initStep = props.initialStep ?? "choose";
    const initBase = props.initialBaseId ?? null;
    if (isOpen) {
      queueMicrotask(() => resetForm(initStep, initBase));
    }
  });

  const handleSave = async () => {
    if (saving()) return;
    const id = instId().trim();
    const base = step() === "custom" ? "acp" : extendsId().trim();
    if (!id || !base) {
      formError.set(t("shell.providers.instanceRequiredError"));
      return;
    }

    let finalConfigJson = "{}";
    if (step() === "custom") {
      const built = buildCustomAcpConfigJson({
        command: acpCommand(),
        argsText: acpArgs(),
        envText: acpEnv(),
        credentialsDirEnv: acpCredsEnv(),
        workspaceOnlyCatalog: acpWorkspaceOnly(),
      });
      if (!built.ok) {
        if (built.problem) {
          acpCommandError.set(customCommandProblemText(built.problem));
        } else {
          formError.set(built.error);
        }
        return;
      }
      finalConfigJson = built.configJson;
    } else {
      const rawConfig = configJson().trim() || "{}";
      try {
        const parsed = JSON.parse(rawConfig);
        if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) {
          formError.set(t("shell.providers.instanceInvalidJson"));
          return;
        }
      } catch {
        formError.set(t("shell.providers.instanceInvalidJson"));
        return;
      }
      finalConfigJson = rawConfig;
    }

    saving.set(true);
    formError.set(null);
    acpCommandError.set(null);
    let api: HostApi | null = null;
    try {
      api = HostRuntime.getApi(props.hostId);
      await api.createProviderInstance({
        instanceId: id,
        extends: base,
        displayName: displayName().trim() || id,
        configJson: finalConfigJson,
        credentialsDir: credsDir().trim() || undefined,
        isolateCredentials: isolateCreds(),
      });
      props.onClose();
      props.onAdded(id);
    } catch (err) {
      formError.set(err instanceof Error ? err.message : String(err));
    } finally {
      api?.dispose();
      saving.set(false);
    }
  };

  const baseOptions = () =>
    props.providers
      .filter((p): p is AvailableProviderDto => Boolean(p && p.provider && !p.extends))
      .map((p) => ({
        value: p.provider,
        title: formatProviderName(p),
      }));

  return (
    <AdaptiveModalSheet
      testID="add-provider-sheet"
      open={props.open}
      title={
        step() === "duplicate"
          ? t("settings.providers.instance.duplicateProvider")
          : step() === "custom"
            ? t("settings.providers.addKind.customCommand")
            : t("settings.providers.addProvider")
      }
      back={
        <View>
          {() =>
            step() !== "choose" ? (
              <IconButton
                icon="arrow-left"
                size="sm"
                variant="ghost"
                accessibilityLabel={t("common.actions.back")}
                onPress={() => resetForm("choose")}
              />
            ) : null
          }
        </View>
      }
      maxWidth={520}
      height={step() === "choose" ? 280 : 540}
      onOpenChange={({ open }) => {
        if (!open && !saving()) {
          resetForm("choose");
          props.onClose();
        }
      }}
      footer={
        <View>
          {() =>
            step() !== "choose" ? (
              <View class="flex-row justify-end gap-2">
                <Button
                  testID="provider-instance-cancel-btn"
                  variant="ghost"
                  size="sm"
                  disabled={saving()}
                  onPress={() => {
                    resetForm("choose");
                    props.onClose();
                  }}
                >
                  {t("shell.providers.instanceCancel")}
                </Button>
                <Button
                  testID="provider-instance-save-btn"
                  variant="primary"
                  size="sm"
                  loading={saving()}
                  onPress={() => void handleSave()}
                >
                  {t("settings.providers.instance.create")}
                </Button>
              </View>
            ) : null
          }
        </View>
      }
    >
      {() => {
        if (step() === "choose") {
          return (
            <SettingsCard testID="add-provider-kinds">
              <SettingsDetailRow
                testID="add-provider-kind-duplicate"
                label={t("settings.providers.addKind.duplicate")}
                hint={t("settings.providers.addKind.duplicateHint")}
                leading={<Icon name="copy-plus" size="sm" tone="muted-foreground" />}
                onPress={() => resetForm("duplicate")}
              />
              <SettingsDetailRow
                testID="add-provider-kind-custom"
                label={t("settings.providers.addKind.customCommand")}
                hint={t("settings.providers.addKind.customCommandHint")}
                leading={<Icon name="terminal" size="sm" tone="muted-foreground" />}
                onPress={() => resetForm("custom")}
              />
            </SettingsCard>
          );
        }

        if (step() === "custom") {
          return (
            <View testID="provider-instance-form" class="gap-3">
              <Field
                label={t("shell.providers.instanceIdLabel")}
                required
                error={formError() ?? undefined}
              >
                <Input
                  testID="provider-instance-id-input"
                  autoFocus
                  size="sm"
                  value={instId()}
                  placeholder="my-acp-agent"
                  onChange={({ value }) => {
                    instId.set(value);
                    if (formError()) formError.set(null);
                  }}
                />
              </Field>

              <Field label={t("shell.providers.instanceDisplayNameLabel")}>
                <Input
                  testID="provider-instance-name-input"
                  size="sm"
                  value={displayName()}
                  placeholder={t("settings.providers.customCommand.namePlaceholder")}
                  onChange={({ value }) => displayName.set(value)}
                />
              </Field>

              <Field
                label={t("settings.providers.customCommand.commandLabel")}
                description={t("settings.providers.customCommand.commandHint")}
                required
                error={acpCommandError() ?? undefined}
              >
                <Input
                  testID="provider-acp-command-input"
                  size="sm"
                  value={acpCommand()}
                  placeholder="my-agent --acp"
                  onChange={({ value }) => {
                    acpCommand.set(value);
                    if (acpCommandError()) acpCommandError.set(null);
                  }}
                />
              </Field>

              <Field
                label={t("settings.providers.customCommand.argsLabel")}
                description={t("settings.providers.customCommand.argsHint")}
              >
                <Input
                  testID="provider-acp-args-input"
                  size="sm"
                  value={acpArgs()}
                  placeholder="--stdio"
                  onChange={({ value }) => acpArgs.set(value)}
                />
              </Field>

              <Field
                label={t("settings.providers.customCommand.envLabel")}
                description={t("settings.providers.customCommand.envHint")}
              >
                <Textarea
                  testID="provider-acp-env-input"
                  value={acpEnv()}
                  placeholder={"API_KEY=...\nLOG_LEVEL=info"}
                  onChange={({ value }) => {
                    acpEnv.set(value);
                    if (formError()) formError.set(null);
                  }}
                />
              </Field>

              <Field label={t("settings.providers.customCommand.credentialsDirEnvLabel")}>
                <Input
                  testID="provider-acp-creds-env-input"
                  size="sm"
                  value={acpCredsEnv()}
                  placeholder="MY_AGENT_HOME"
                  onChange={({ value }) => acpCredsEnv.set(value)}
                />
              </Field>

              <Switch
                testID="provider-acp-ws-only-switch"
                size="sm"
                checked={acpWorkspaceOnly()}
                onChange={({ checked }) => acpWorkspaceOnly.set(checked)}
              >
                {t("settings.providers.customCommand.workspaceOnlyCatalogLabel")}
              </Switch>
            </View>
          );
        }

        return (
          <View testID="provider-instance-form" class="gap-3">
            <Field
              label={t("shell.providers.instanceIdLabel")}
              required
              error={formError() ?? undefined}
            >
              <Input
                testID="provider-instance-id-input"
                autoFocus
                size="sm"
                value={instId()}
                placeholder={t("shell.providers.instanceIdPlaceholder")}
                onChange={({ value }) => {
                  instId.set(value);
                  if (formError()) formError.set(null);
                }}
              />
            </Field>

            <Field label={t("settings.providers.instance.base")} required>
              <Select
                testID="provider-instance-extends-select"
                size="sm"
                presentation="auto"
                value={extendsId() || null}
                items={baseOptions()}
                onChange={({ value }) => {
                  if (value) extendsId.set(value);
                }}
              />
            </Field>

            <Field label={t("shell.providers.instanceDisplayNameLabel")}>
              <Input
                testID="provider-instance-name-input"
                size="sm"
                value={displayName()}
                placeholder={t("shell.providers.instanceDisplayNamePlaceholder")}
                onChange={({ value }) => displayName.set(value)}
              />
            </Field>

            <Field label={t("shell.providers.instanceConfigLabel")}>
              <Textarea
                testID="provider-instance-config-input"
                value={configJson()}
                placeholder={t("shell.providers.instanceConfigPlaceholder")}
                onChange={({ value }) => {
                  configJson.set(value);
                  if (formError()) formError.set(null);
                }}
              />
            </Field>

            <Field label={t("shell.providers.instanceCredsDirLabel")}>
              <Input
                testID="provider-instance-creds-input"
                size="sm"
                value={credsDir()}
                placeholder={t("shell.providers.instanceCredsDirPlaceholder")}
                onChange={({ value }) => credsDir.set(value)}
              />
            </Field>

            <Switch
              testID="provider-instance-isolate-switch"
              size="sm"
              checked={isolateCreds()}
              onChange={({ checked }) => isolateCreds.set(checked)}
            >
              {t("shell.providers.instanceIsolateCreds")}
            </Switch>
          </View>
        );
      }}
    </AdaptiveModalSheet>
  );
}

// ── Provider Preferences Section ──────────────────────────────────────────────

interface ProviderPreferencesSectionProps {
  readonly hostId: string;
  readonly providerId: string;
  readonly provider: MaybeAccessor<AvailableProviderDto | null>;
  readonly snapshot: MaybeAccessor<ProviderCatalogSnapshot | undefined>;
  readonly preferences: MaybeAccessor<ParsedProviderPreferences>;
  readonly onSaved: (nextPrefs: ParsedProviderPreferences) => Promise<void> | void;
}

function ProviderPreferencesSection(props: ProviderPreferencesSectionProps): JSX.Element {
  const curProvider = () => resolveProp(props.provider);
  const curSnapshot = () => resolveProp(props.snapshot);
  const curPreferences = () => resolveProp(props.preferences);
  const pid = () => props.providerId || curProvider()?.provider || "";
  let disposed = false;
  cleanup(() => {
    disposed = true;
  });

  const savedOverride = () => {
    const id = pid();
    return id ? findProviderPreferenceOverride(curPreferences(), id) : undefined;
  };

  const initOv = savedOverride();
  const defaultModelDraft = signal<string | null>(initOv?.defaultModel ?? null);
  const defaultModeDraft = signal<string | null>(initOv?.defaultMode ?? null);
  const defaultThinkingDraft = signal<string | null>(initOv?.defaultThinking ?? null);
  const customArgsDraft = signal(formatCustomArgsText(initOv?.customArgs));
  const customEnvDraft = signal(formatCustomEnvText(initOv?.customEnv));
  const saving = signal(false);
  const errorMsg = signal<string | null>(null);
  const savedNotice = signal(false);

  let lastSyncedSignature = `${pid()}:${JSON.stringify(initOv ?? null)}`;

  const hydrateFromProps = () => {
    const ov = savedOverride();
    defaultModelDraft.set(ov?.defaultModel ?? null);
    defaultModeDraft.set(ov?.defaultMode ?? null);
    defaultThinkingDraft.set(ov?.defaultThinking ?? null);
    customArgsDraft.set(formatCustomArgsText(ov?.customArgs));
    customEnvDraft.set(formatCustomEnvText(ov?.customEnv));
    errorMsg.set(null);
  };

  const isDirty = (): boolean => {
    const ov = savedOverride();
    const curModel = defaultModelDraft() ?? "";
    const ovModel = ov?.defaultModel ?? "";
    if (curModel !== ovModel) return true;
    const curMode = defaultModeDraft() ?? "";
    const ovMode = ov?.defaultMode ?? "";
    if (curMode !== ovMode) return true;
    const curThinking = defaultThinkingDraft() ?? "";
    const ovThinking = ov?.defaultThinking ?? "";
    if (curThinking !== ovThinking) return true;
    if (customArgsDraft().trim() !== formatCustomArgsText(ov?.customArgs).trim()) return true;
    if (customEnvDraft().trim() !== formatCustomEnvText(ov?.customEnv).trim()) return true;
    return false;
  };

  effect(() => {
    const id = pid();
    if (!id) return;
    const ov = findProviderPreferenceOverride(curPreferences(), id);
    const sig = `${id}:${JSON.stringify(ov ?? null)}`;
    if (lastSyncedSignature !== sig) {
      lastSyncedSignature = sig;
      queueMicrotask(() => {
        hydrateFromProps();
        savedNotice.set(false);
      });
    }
  });

  const modelItems = () => {
    const models = curSnapshot()?.models ?? [];
    const items = models.map((m) => ({
      value: m.id,
      title: m.label && m.label !== m.id ? `${m.label} (${m.id})` : m.id,
    }));
    const customModels = extractCustomModels(savedOverride());
    for (const cm of customModels) {
      if (!items.some((i) => i.value === cm.id)) {
        items.push({
          value: cm.id,
          title: cm.label && cm.label !== cm.id ? `${cm.label} (${cm.id})` : cm.id,
        });
      }
    }
    const current = defaultModelDraft();
    if (current && !items.some((i) => i.value === current)) {
      items.unshift({ value: current, title: current });
    }
    return items;
  };

  const modeItems = () => {
    const modes = curSnapshot()?.modes ?? [];
    const items = modes.map((m) => ({
      value: m.id,
      title: m.label || m.id,
    }));
    const current = defaultModeDraft();
    if (current && !items.some((i) => i.value === current)) {
      items.unshift({ value: current, title: current });
    }
    return items;
  };

  const thinkingItems = () => {
    const models = curSnapshot()?.models ?? [];
    const chosenId = defaultModelDraft();
    const targetModel =
      (chosenId ? models.find((m) => m.id === chosenId) : null) ??
      models.find((m) => m.isDefault) ??
      models[0] ??
      null;
    const opts = targetModel?.thinkingOptions ?? [];
    const items = opts.map((opt) => ({
      value: opt.id,
      title: opt.label || opt.id,
    }));
    const current = defaultThinkingDraft();
    if (current && !items.some((i) => i.value === current)) {
      items.push({ value: current, title: current });
    }
    return items;
  };

  const handleSave = async () => {
    if (saving()) return;
    const envParsed = parseCustomEnvText(customEnvDraft());
    if (!envParsed.ok) {
      errorMsg.set(envParsed.error);
      return;
    }
    const argsArr = parseCustomArgsText(customArgsDraft());
    const ov = savedOverride();
    const targetId = pid();
    if (!targetId) return;

    saving.set(true);
    errorMsg.set(null);
    savedNotice.set(false);
    let api: HostApi | null = null;
    try {
      api = HostRuntime.getApi(props.hostId);
      const updatedDto = await api.setProviderPreferences({
        provider: targetId,
        enabled: ov?.enabled !== undefined ? ov.enabled : undefined,
        defaultModel: defaultModelDraft() || undefined,
        defaultMode: defaultModeDraft() || undefined,
        defaultThinking: defaultThinkingDraft() || undefined,
        customArgs: argsArr.length > 0 ? argsArr : undefined,
        customEnvJson:
          Object.keys(envParsed.env).length > 0 ? JSON.stringify(envParsed.env) : undefined,
        providerOptionsJson: ov?.providerOptions
          ? JSON.stringify(ov.providerOptions)
          : undefined,
      });
      const parsedNext = parseProviderPreferencesDto(updatedDto);
      const nextOv = findProviderPreferenceOverride(parsedNext, targetId);
      lastSyncedSignature = `${targetId}:${JSON.stringify(nextOv ?? null)}`;
      await props.onSaved(parsedNext);
      if (!disposed) {
        savedNotice.set(true);
      }
    } catch (err) {
      if (!disposed) errorMsg.set(err instanceof Error ? err.message : String(err));
    } finally {
      api?.dispose();
      if (!disposed) saving.set(false);
    }
  };

  return (
    <SettingsSection
      title={t("settings.providers.instance.settings")}
      testID="provider-preferences-section"
    >
      <SettingsCard>
        <View class="gap-3 p-4">
          {() =>
            errorMsg() ? (
              <Alert
                testID={`provider-pref-error-${pid()}`}
                variant="error"
                density="xs"
                title={errorMsg()!}
              />
            ) : null
          }

          <Field label={t("settings.providers.diagnostic.defaultModelLabel")}>
            {() => (
              <Select
                testID={`provider-pref-model-${pid()}`}
                size="sm"
                presentation="auto"
                cleanable
                searchable={modelItems().length > 6}
                placeholder={t("settings.providers.instance.notSet")}
                value={defaultModelDraft()}
                items={modelItems()}
                onChange={({ value }) => {
                  defaultModelDraft.set(value);
                  savedNotice.set(false);
                  if (value) {
                    const model = curSnapshot()?.models.find((m) => m.id === value);
                    const curThink = defaultThinkingDraft();
                    if (
                      curThink &&
                      model &&
                      !model.thinkingOptions.some((opt) => opt.id === curThink)
                    ) {
                      defaultThinkingDraft.set(null);
                    }
                  }
                }}
              />
            )}
          </Field>

          <Field label={t("settings.providers.diagnostic.defaultModeLabel")}>
            {() => (
              <Select
                testID={`provider-pref-mode-${pid()}`}
                size="sm"
                presentation="auto"
                cleanable
                placeholder={
                  curProvider()?.defaultModeId ?? t("settings.providers.instance.notSet")
                }
                value={defaultModeDraft()}
                items={modeItems()}
                onChange={({ value }) => {
                  defaultModeDraft.set(value);
                  savedNotice.set(false);
                }}
              />
            )}
          </Field>

          {() => {
            const items = thinkingItems();
            if (items.length === 0) return null;
            return (
              <Field label={t("settings.providers.diagnostic.defaultThinkingLabel")}>
                <Select
                  testID={`provider-pref-thinking-${pid()}`}
                  size="sm"
                  presentation="auto"
                  cleanable
                  placeholder={t("settings.providers.instance.notSet")}
                  value={defaultThinkingDraft()}
                  items={items}
                  onChange={({ value }) => {
                    defaultThinkingDraft.set(value);
                    savedNotice.set(false);
                  }}
                />
              </Field>
            );
          }}

          <Field label={t("settings.providers.customArgsLabel")}>
            <Input
              testID={`provider-pref-args-${pid()}`}
              size="sm"
              value={customArgsDraft()}
              placeholder={t("settings.providers.customArgsPlaceholder")}
              onChange={({ value }) => {
                customArgsDraft.set(value);
                savedNotice.set(false);
                if (errorMsg()) errorMsg.set(null);
              }}
            />
          </Field>

          <Field
            label={t("settings.providers.diagnostic.customEnvLabel")}
            description={
              curProvider()?.extends === "acp"
                ? t("settings.providers.customCommand.envHint")
                : t("settings.providers.customEnvGenericHint")
            }
          >
            <Textarea
              testID={`provider-pref-env-${pid()}`}
              value={customEnvDraft()}
              placeholder={"KEY=VALUE"}
              onChange={({ value }) => {
                customEnvDraft.set(value);
                savedNotice.set(false);
                if (errorMsg()) errorMsg.set(null);
              }}
            />
          </Field>

          <View class="flex-row items-center justify-between gap-2 pt-1">
            <View class="min-w-0 flex-1">
              {() =>
                savedNotice() ? (
                  <Text
                    testID={`provider-pref-saved-${pid()}`}
                    class="text-xs text-success"
                  >
                    {t("settings.providers.diagnostic.preferencesSaved")}
                  </Text>
                ) : null
              }
            </View>
            <View class="flex-row items-center gap-2">
              <Button
                testID={`provider-pref-reset-${pid()}`}
                variant="ghost"
                size="sm"
                disabled={!isDirty() || saving()}
                onPress={() => {
                  hydrateFromProps();
                  savedNotice.set(false);
                }}
              >
                {t("settings.providers.models.resetShown")}
              </Button>
              <Button
                testID={`provider-pref-save-${pid()}`}
                variant="primary"
                size="sm"
                disabled={!isDirty() || saving()}
                loading={saving()}
                onPress={() => void handleSave()}
              >
                {() =>
                  saving()
                    ? t("settings.providers.actions.savingPreferences")
                    : t("settings.providers.actions.savePreferences")
                }
              </Button>
            </View>
          </View>
        </View>
      </SettingsCard>
    </SettingsSection>
  );
}

// ── Discovered Models Section ─────────────────────────────────────────────────

interface ProviderModelsSectionProps {
  readonly providerId: string;
  readonly provider: MaybeAccessor<AvailableProviderDto | null>;
  readonly snapshot: MaybeAccessor<ProviderCatalogSnapshot | undefined>;
  readonly defaultModelId: MaybeAccessor<string | null>;
  readonly refreshing: MaybeAccessor<boolean>;
  readonly anyBusy: MaybeAccessor<boolean>;
  readonly onRefreshCatalog: () => void;
}

function ProviderModelsSection(props: ProviderModelsSectionProps): JSX.Element {
  const modelSearch = signal("");
  const curProvider = () => resolveProp(props.provider);
  const curSnapshot = () => resolveProp(props.snapshot);
  const pid = () => props.providerId || curProvider()?.provider || "";

  return (
    <SettingsSection
      testID="provider-models-section"
      title={t("settings.providers.models.title")}
      trailing={
        <View class="flex-row items-center gap-2">
          {() => {
            const count = curSnapshot()?.models.length ?? 0;
            return count > 0 ? (
              <Text class="text-xs text-muted-foreground tabular-nums">{count}</Text>
            ) : null;
          }}
          {() => {
            const cp = curProvider();
            return cp && cp.enabled && cp.available ? (
              <Button
                testID={`provider-refresh-catalog-${pid()}`}
                variant="outline"
                size="sm"
                disabled={resolveProp(props.anyBusy)}
                loading={resolveProp(props.refreshing)}
                onPress={props.onRefreshCatalog}
              >
                {t("settingsProviders.refreshCatalog")}
              </Button>
            ) : null;
          }}
        </View>
      }
    >
      <SettingsCard>
        {() => {
          const models = curSnapshot()?.models ?? [];
          if (models.length <= 4) return null;
          return (
            <View class="border-b border-border p-3">
              <Input
                testID={`provider-models-search-${pid()}`}
                size="sm"
                value={modelSearch()}
                placeholder={t("settings.providers.models.searchPlaceholder")}
                onChange={({ value }) => modelSearch.set(value)}
              />
            </View>
          );
        }}
        {() => {
          const snap = curSnapshot();
          const models = snap?.models ?? [];
          const q = modelSearch().trim().toLowerCase();
          const filtered = q
            ? models.filter(
                (m) =>
                  m.id.toLowerCase().includes(q) ||
                  (m.label ?? "").toLowerCase().includes(q),
              )
            : models;

          if (filtered.length === 0) {
            return (
              <View class="px-4 py-3.5">
                <Text class="text-xs text-muted-foreground">
                  {q
                    ? t("settings.providers.models.noSearchMatches")
                    : snap?.status === "loading"
                      ? t("settings.providers.models.loading")
                      : t("settings.providers.models.noneDetected")}
                </Text>
              </View>
            );
          }

          const defModelId = resolveProp(props.defaultModelId);
          return filtered.slice(0, 32).map((m) => {
            const isDefault = defModelId ? m.id === defModelId : Boolean(m.isDefault);
            return (
              <SettingsRow
                label={m.label || m.id}
                hint={m.label && m.label !== m.id ? m.id : m.description ?? undefined}
                labelAccessory={
                  isDefault || m.thinkingOptions.length > 0 ? (
                    <View class="flex-row items-center gap-1">
                      {isDefault ? (
                        <Badge variant="secondary" size="sm">
                          {t("settings.providers.instance.defaultMode")}
                        </Badge>
                      ) : null}
                      {m.thinkingOptions.length > 0 ? (
                        <Badge variant="outline" size="sm">
                          {t("settings.providers.thinkingLevelCount", {
                            count: m.thinkingOptions.length,
                          })}
                        </Badge>
                      ) : null}
                    </View>
                  ) : undefined
                }
              />
            );
          });
        }}
      </SettingsCard>
    </SettingsSection>
  );
}

// ── Custom Models Section ─────────────────────────────────────────────────────

interface ProviderCustomModelsSectionProps {
  readonly hostId: string;
  readonly providerId: string;
  readonly provider: MaybeAccessor<AvailableProviderDto | null>;
  readonly preferences: MaybeAccessor<ParsedProviderPreferences>;
  readonly onSaved: (nextPrefs: ParsedProviderPreferences) => Promise<void> | void;
}

function ProviderCustomModelsSection(props: ProviderCustomModelsSectionProps): JSX.Element {
  const addOpen = signal(false);
  const inputModelId = signal("");
  const saving = signal(false);
  const deletingId = signal<string | null>(null);
  const modalError = signal<string | null>(null);
  const inlineError = signal<string | null>(null);

  const curProvider = () => resolveProp(props.provider);
  const curPreferences = () => resolveProp(props.preferences);
  const pid = () => props.providerId || curProvider()?.provider || "";
  const savedOverride = () => {
    const id = pid();
    return id ? findProviderPreferenceOverride(curPreferences(), id) : undefined;
  };
  const customModels = () => extractCustomModels(savedOverride());

  const persistCustomModels = async (nextModels: readonly CustomModelEntry[]) => {
    const ov = savedOverride();
    const targetId = pid();
    if (!targetId) return;
    const nextProviderOptions = withCustomModelsInProviderOptions(ov?.providerOptions, nextModels);
    let api: HostApi | null = null;
    try {
      api = HostRuntime.getApi(props.hostId);
      const updatedDto = await api.setProviderPreferences({
        provider: targetId,
        enabled: ov?.enabled !== undefined ? ov.enabled : undefined,
        defaultModel: ov?.defaultModel || undefined,
        defaultMode: ov?.defaultMode || undefined,
        defaultThinking: ov?.defaultThinking || undefined,
        customArgs: ov?.customArgs && ov.customArgs.length > 0 ? [...ov.customArgs] : undefined,
        customEnvJson:
          ov?.customEnv && Object.keys(ov.customEnv).length > 0
            ? JSON.stringify(ov.customEnv)
            : undefined,
        providerOptionsJson: nextProviderOptions
          ? JSON.stringify(nextProviderOptions)
          : undefined,
      });
      await props.onSaved(parseProviderPreferencesDto(updatedDto));
    } finally {
      api?.dispose();
    }
  };

  const handleAdd = async () => {
    const trimmed = inputModelId().trim();
    if (!trimmed || saving()) return;
    if (customModels().some((m) => m.id === trimmed)) {
      modalError.set(t("settings.providers.models.failedToSave"));
      return;
    }
    saving.set(true);
    modalError.set(null);
    inlineError.set(null);
    try {
      await persistCustomModels([...customModels(), { id: trimmed, label: trimmed }]);
      inputModelId.set("");
      addOpen.set(false);
    } catch (err) {
      modalError.set(
        err instanceof Error ? err.message : t("settings.providers.models.failedToSave"),
      );
    } finally {
      saving.set(false);
    }
  };

  const handleRemove = async (modelId: string) => {
    if (deletingId() || saving()) return;
    deletingId.set(modelId);
    inlineError.set(null);
    try {
      await persistCustomModels(customModels().filter((m) => m.id !== modelId));
    } catch (err) {
      inlineError.set(
        err instanceof Error ? err.message : t("settings.providers.models.failedToSave"),
      );
    } finally {
      deletingId.set(null);
    }
  };

  return (
    <>
      <SettingsSection
        testID={`provider-custom-models-section-${pid()}`}
        title={t("settings.providers.customModelsTitle")}
        trailing={
          <View class="flex-row items-center gap-1.5">
            {() => {
              const count = customModels().length;
              return count > 0 ? (
                <Text class="text-xs text-muted-foreground tabular-nums">{count}</Text>
              ) : null;
            }}
            <IconButton
              testID={`provider-custom-model-add-btn-${pid()}`}
              icon="plus"
              size="sm"
              variant="ghost"
              accessibilityLabel={t("settings.providers.customModelsAdd")}
              onPress={() => {
                inputModelId.set("");
                modalError.set(null);
                addOpen.set(true);
              }}
            />
          </View>
        }
      >
        {() =>
          inlineError() ? (
            <Alert variant="error" density="xs" title={inlineError()!} />
          ) : null
        }
        <SettingsCard>
          {() => {
            const list = customModels();
            if (list.length === 0) {
              return (
                <View class="px-4 py-3.5">
                  <Text class="text-xs text-muted-foreground">
                    {t("settings.providers.models.noCustom")}
                  </Text>
                </View>
              );
            }
            return list.map((m) => (
              <SettingsRow
                testID={`provider-custom-model-row-${pid()}-${m.id}`}
                label={m.label || m.id}
                hint={m.label && m.label !== m.id ? m.id : undefined}
                control={
                  <IconButton
                    testID={`provider-custom-model-remove-${pid()}-${m.id}`}
                    icon="trash"
                    size="sm"
                    variant="ghost"
                    disabled={deletingId() === m.id}
                    accessibilityLabel={t("settings.providers.models.removeModel", { id: m.id })}
                    onPress={() => void handleRemove(m.id)}
                  />
                }
              />
            ));
          }}
        </SettingsCard>
      </SettingsSection>

      <AdaptiveModalSheet
        testID="add-custom-model-sheet"
        open={addOpen()}
        title={t("settings.providers.models.addCustomTitle")}
        maxWidth={420}
        height={240}
        onOpenChange={({ open }) => {
          if (!open && !saving()) {
            addOpen.set(false);
            modalError.set(null);
          }
        }}
        footer={
          <View class="flex-row justify-end gap-2">
            <Button
              testID="add-custom-model-cancel"
              variant="ghost"
              size="sm"
              disabled={saving()}
              onPress={() => {
                addOpen.set(false);
                modalError.set(null);
              }}
            >
              {t("common.actions.cancel")}
            </Button>
            <Button
              testID="add-custom-model-save"
              variant="primary"
              size="sm"
              disabled={!inputModelId().trim() || saving()}
              loading={saving()}
              onPress={() => void handleAdd()}
            >
              {() =>
                saving()
                  ? t("settings.providers.models.adding")
                  : t("settings.providers.models.add")
              }
            </Button>
          </View>
        }
      >
        <Field label={t("settings.providers.models.modelId")} error={modalError() ?? undefined}>
          <Input
            testID="add-custom-model-input"
            autoFocus
            size="sm"
            value={inputModelId()}
            placeholder={t("settings.providers.customModelsPlaceholder")}
            onChange={({ value }) => {
              inputModelId.set(value);
              if (modalError()) modalError.set(null);
            }}
            onSubmit={() => void handleAdd()}
          />
        </Field>
      </AdaptiveModalSheet>
    </>
  );
}

// ── Instance Settings Section ─────────────────────────────────────────────────

interface ProviderInstanceSectionProps {
  readonly hostId: string;
  readonly instance: ProviderInstanceDto;
  readonly onUpdated: () => Promise<void>;
  readonly onRemoved: () => void;
}

function ProviderInstanceSection(props: ProviderInstanceSectionProps): JSX.Element {
  const inst = props.instance;
  const initAcp = inst.extends === "acp" ? parseCustomAcpConfigJson(inst.configJson || "{}") : null;
  const instSaving = signal(false);
  const instError = signal<string | null>(null);
  const instNameDraft = signal(inst.displayName);
  const instConfigDraft = signal(inst.configJson || "{}");
  const instCredsDraft = signal(inst.credentialsDir ?? "");
  const instIsolateDraft = signal(inst.ownsDirectory);

  // Custom ACP (`extends === "acp"`) friendly fields
  const acpCommandDraft = signal(initAcp?.command ?? "");
  const acpArgsDraft = signal(initAcp?.argsText ?? "");
  const acpEnvDraft = signal(initAcp?.envText ?? "");
  const acpCredsEnvDraft = signal(initAcp?.credentialsDirEnv ?? "");
  const acpWorkspaceOnlyDraft = signal(initAcp?.workspaceOnlyCatalog ?? false);

  const syncedKey = signal(`${inst.instanceId}:${inst.updatedAt}:${inst.configJson}`);

  effect(() => {
    const inst = props.instance;
    const key = `${inst.instanceId}:${inst.updatedAt}:${inst.configJson}`;
    if (syncedKey() !== key) {
      queueMicrotask(() => {
        syncedKey.set(key);
        instNameDraft.set(inst.displayName);
        instConfigDraft.set(inst.configJson || "{}");
        instCredsDraft.set(inst.credentialsDir ?? "");
        instIsolateDraft.set(inst.ownsDirectory);
        if (inst.extends === "acp") {
          const parsed = parseCustomAcpConfigJson(inst.configJson || "{}");
          acpCommandDraft.set(parsed.command);
          acpArgsDraft.set(parsed.argsText);
          acpEnvDraft.set(parsed.envText);
          acpCredsEnvDraft.set(parsed.credentialsDirEnv);
          acpWorkspaceOnlyDraft.set(parsed.workspaceOnlyCatalog);
        }
        instError.set(null);
      });
    }
  });

  const handleSaveInstance = async () => {
    const inst = props.instance;
    if (instSaving()) return;

    let finalConfigJson = instConfigDraft().trim() || "{}";
    if (inst.extends === "acp") {
      const built = buildCustomAcpConfigJson({
        command: acpCommandDraft(),
        argsText: acpArgsDraft(),
        envText: acpEnvDraft(),
        credentialsDirEnv: acpCredsEnvDraft(),
        workspaceOnlyCatalog: acpWorkspaceOnlyDraft(),
      });
      if (!built.ok) {
        instError.set(built.problem ? customCommandProblemText(built.problem) : built.error);
        return;
      }
      finalConfigJson = built.configJson;
    } else {
      try {
        const parsed = JSON.parse(finalConfigJson);
        if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) {
          instError.set(t("shell.providers.instanceInvalidJson"));
          return;
        }
      } catch {
        instError.set(t("shell.providers.instanceInvalidJson"));
        return;
      }
    }

    instSaving.set(true);
    instError.set(null);
    let api: HostApi | null = null;
    try {
      api = HostRuntime.getApi(props.hostId);
      await api.updateProviderInstance(inst.instanceId, {
        displayName: instNameDraft().trim() || inst.instanceId,
        configJson: finalConfigJson,
        credentialsDir: instCredsDraft().trim() || undefined,
        clearCredentialsDir: !instCredsDraft().trim() && !instIsolateDraft(),
        isolateCredentials: instIsolateDraft(),
      });
      await props.onUpdated();
    } catch (err) {
      instError.set(err instanceof Error ? err.message : String(err));
    } finally {
      api?.dispose();
      instSaving.set(false);
    }
  };

  const handleDeleteInstance = async () => {
    const inst = props.instance;
    if (instSaving()) return;
    const confirm = await AlertDialog.show({
      title: t("shell.providers.deleteConfirmTitle"),
      description: t("shell.providers.deleteConfirmBody", {
        name: inst.displayName,
        id: inst.instanceId,
      }),
      actions: [
        { id: "cancel", label: t("common.actions.cancel"), role: "cancel" },
        { id: "delete", label: t("shell.providers.deleteConfirmAction"), role: "destructive" },
      ],
    });
    if (confirm.action !== "delete") return;
    instSaving.set(true);
    let api: HostApi | null = null;
    try {
      api = HostRuntime.getApi(props.hostId);
      await api.deleteProviderInstance(inst.instanceId);
      await props.onUpdated();
      props.onRemoved();
    } catch (err) {
      instError.set(err instanceof Error ? err.message : String(err));
    } finally {
      api?.dispose();
      instSaving.set(false);
    }
  };

  const isCustomAcp = () => props.instance.extends === "acp";

  return (
    <SettingsSection
      title={t("settings.providers.instance.advanced")}
      testID={`provider-instance-section-${props.instance.instanceId}`}
    >
      <SettingsCard>
        <View class="gap-3 p-4">
          <Field
            label={t("shell.providers.instanceDisplayNameLabel")}
            error={instError() ?? undefined}
          >
            <Input
              testID={`provider-inst-name-${props.instance.instanceId}`}
              size="sm"
              value={instNameDraft()}
              onChange={({ value }) => {
                instNameDraft.set(value);
                if (instError()) instError.set(null);
              }}
            />
          </Field>

          {() =>
            isCustomAcp() ? (
              <>
                <Field label={t("settings.providers.customCommand.commandLabel")} required>
                  <Input
                    testID={`provider-acp-edit-command-${props.instance.instanceId}`}
                    size="sm"
                    value={acpCommandDraft()}
                    onChange={({ value }) => {
                      acpCommandDraft.set(value);
                      if (instError()) instError.set(null);
                    }}
                  />
                </Field>
                <Field label={t("settings.providers.customCommand.argsLabel")}>
                  <Input
                    testID={`provider-acp-edit-args-${props.instance.instanceId}`}
                    size="sm"
                    value={acpArgsDraft()}
                    onChange={({ value }) => acpArgsDraft.set(value)}
                  />
                </Field>
                <Field label={t("settings.providers.customCommand.envLabel")}>
                  <Textarea
                    testID={`provider-acp-edit-env-${props.instance.instanceId}`}
                    value={acpEnvDraft()}
                    onChange={({ value }) => acpEnvDraft.set(value)}
                  />
                </Field>
                <Field label={t("settings.providers.customCommand.credentialsDirEnvLabel")}>
                  <Input
                    testID={`provider-acp-edit-creds-env-${props.instance.instanceId}`}
                    size="sm"
                    value={acpCredsEnvDraft()}
                    onChange={({ value }) => acpCredsEnvDraft.set(value)}
                  />
                </Field>
                <Switch
                  testID={`provider-acp-edit-ws-only-${props.instance.instanceId}`}
                  size="sm"
                  checked={acpWorkspaceOnlyDraft()}
                  onChange={({ checked }) => acpWorkspaceOnlyDraft.set(checked)}
                >
                  {t("settings.providers.customCommand.workspaceOnlyCatalogLabel")}
                </Switch>
              </>
            ) : (
              <Field label={t("shell.providers.instanceConfigLabel")}>
                <Textarea
                  testID={`provider-inst-config-${props.instance.instanceId}`}
                  value={instConfigDraft()}
                  onChange={({ value }) => {
                    instConfigDraft.set(value);
                    if (instError()) instError.set(null);
                  }}
                />
              </Field>
            )
          }

          <Field label={t("shell.providers.instanceCredsDirLabel")}>
            <Input
              testID={`provider-inst-creds-${props.instance.instanceId}`}
              size="sm"
              value={instCredsDraft()}
              onChange={({ value }) => instCredsDraft.set(value)}
            />
          </Field>

          <Switch
            testID={`provider-inst-isolate-${props.instance.instanceId}`}
            size="sm"
            checked={instIsolateDraft()}
            onChange={({ checked }) => instIsolateDraft.set(checked)}
          >
            {t("shell.providers.instanceIsolateCreds")}
          </Switch>

          <View class="flex-row items-center justify-between pt-2">
            <Button
              testID={`provider-instance-delete-${props.instance.instanceId}`}
              variant="outline"
              size="sm"
              disabled={instSaving()}
              onPress={() => void handleDeleteInstance()}
            >
              <View class="flex-row items-center gap-1.5">
                <Icon name="trash" size="sm" tone="destructive" />
                <Text class="text-xs font-medium text-destructive">
                  {t("shell.providers.deleteInstance")}
                </Text>
              </View>
            </Button>
            <Button
              testID={`provider-instance-save-${props.instance.instanceId}`}
              variant="primary"
              size="sm"
              loading={instSaving()}
              disabled={instSaving()}
              onPress={() => void handleSaveInstance()}
            >
              {t("shell.providers.instanceSave")}
            </Button>
          </View>
        </View>
      </SettingsCard>
    </SettingsSection>
  );
}

// ── Provider Detail Page ──────────────────────────────────────────────────────

type MaybeAccessor<T> = T | (() => T);

function resolveProp<T>(val: MaybeAccessor<T>): T {
  return typeof val === "function" ? (val as () => T)() : val;
}

export interface ProviderDetailPageProps {
  readonly hostId: string;
  readonly providerId: string;
  readonly providers: MaybeAccessor<readonly AvailableProviderDto[]>;
  readonly instances: MaybeAccessor<readonly ProviderInstanceDto[]>;
  readonly snapshotsById: MaybeAccessor<Readonly<Record<string, ProviderCatalogSnapshot>>>;
  readonly installById: MaybeAccessor<Readonly<Record<string, ProviderInstallationInfoDto>>>;
  readonly updateCheckById: MaybeAccessor<Readonly<Record<string, ProviderUpdateCheckResultDto>>>;
  readonly updateOutcomeById: MaybeAccessor<Readonly<Record<string, ProviderUpdateOutcomeDto>>>;
  readonly preferences: MaybeAccessor<ParsedProviderPreferences>;
  readonly busyKey: MaybeAccessor<string | null>;
  readonly onBack: () => void;
  readonly onToggleEnabled: (providerId: string, next: boolean) => Promise<void>;
  readonly onRefreshCatalog: (providerId: string) => Promise<void>;
  readonly onInspectCli: (providerId: string) => Promise<void>;
  readonly onCheckUpdates: (providerId: string) => Promise<void>;
  readonly onUpdateCli: (providerId: string) => Promise<void>;
  readonly onOpenDiagnostic: (providerId: string) => void;
  readonly onPreferencesSaved: (next: ParsedProviderPreferences) => Promise<void>;
  readonly onUpdated: () => Promise<void>;
  readonly onRemoved: () => void;
}

/**
 * Provider detail view (`paseo/packages/app/src/provider-settings/internal/provider-detail-page.tsx`).
 */
export function ProviderDetailPage(props: ProviderDetailPageProps): JSX.Element {
  const split = SettingsSplitContext();

  const providerEntry = () =>
    resolveProp(props.providers).find(
      (p): p is AvailableProviderDto => Boolean(p && p.provider === props.providerId),
    ) ?? null;
  const instanceEntry = () =>
    resolveProp(props.instances).find(
      (i): i is ProviderInstanceDto => Boolean(i && i.instanceId === props.providerId),
    ) ?? null;
  const hasProvider = computed(() =>
    resolveProp(props.providers).some(
      (p) => Boolean(p && p.provider === props.providerId),
    ),
  );
  const snap = () => resolveProp(props.snapshotsById)[props.providerId];
  const info = () => resolveProp(props.installById)[props.providerId];
  const chk = () => resolveProp(props.updateCheckById)[props.providerId];
  const out = () => resolveProp(props.updateOutcomeById)[props.providerId];
  const prefs = () => resolveProp(props.preferences);
  const activeBusyKey = () => resolveProp(props.busyKey);
  const isBusy = (act: string) => activeBusyKey() === `${act}:${props.providerId}`;

  return (
    <View testID="provider-detail-page" class="gap-6">
      {() => {
        if (!hasProvider()) {
          return (
            <>
              <SettingsDetailHeader
                backLabel={t("settings.hostSections.providers")}
                onBack={props.onBack}
              />
              <SettingsCard>
                <View class="p-4">
                  <Text class="text-sm text-muted-foreground">
                    {t("settings.providers.detail.notOnHost")}
                  </Text>
                </View>
              </SettingsCard>
            </>
          );
        }

        const p = () => providerEntry();
        const status = () => {
          const cur = p();
          if (!cur) return null;
          return resolveProviderStatus({
            entry: cur,
            snapshot: snap(),
            installInfo: info(),
            updateCheck: chk(),
            updateOutcome: out(),
            checking: isBusy("refresh") || isBusy("inspect"),
            updating: isBusy("update"),
          });
        };
        const prefOverride = () => findProviderPreferenceOverride(prefs(), props.providerId);
        const errorDetail = () => {
          const cur = p();
          if (!cur) return null;
          const s = snap();
          return (s && !s.available && s.error) || (!cur.available && cur.diagnostic) || null;
        };

        return (
          <>
            {() => {
              const cur = p();
              const curStatus = status();
              if (!cur || !curStatus) return null;
              return (
                <SettingsDetailHeader
                  testID="provider-detail-header"
                  backLabel={split?.isSplit() ? undefined : t("settings.hostSections.providers")}
                  onBack={props.onBack}
                  icon={<ProviderIcon provider={iconProviderFor(cur)} size="lg" />}
                  title={formatProviderName(cur)}
                  description={cur.description ?? undefined}
                  status={
                    <View class="flex-row flex-wrap items-center gap-2 pt-1">
                      <StatusPill
                        testID={`provider-detail-status-${props.providerId}`}
                        size="sm"
                        dot
                        tone={curStatus.tone}
                      >
                        {statusPillLabel(curStatus)}
                      </StatusPill>
                      {cur.extends ? (
                        <Badge variant="outline" size="sm">
                          {cur.extends === "acp"
                            ? t("shell.providers.customAcpBadge")
                            : t("shell.providers.instanceBadge", { parent: cur.extends })}
                        </Badge>
                      ) : null}
                      {cur.catalogRefresh ? (
                        <Badge variant="outline" size="sm">
                          {t("shell.providers.refreshPolicyBadge", {
                            policy: formatRefreshPolicyLabel(cur.catalogRefresh),
                          })}
                        </Badge>
                      ) : null}
                      <Button
                        testID={`provider-diagnostic-open-${props.providerId}`}
                        variant="ghost"
                        size="sm"
                        onPress={() => props.onOpenDiagnostic(props.providerId)}
                      >
                        <View class="flex-row items-center gap-1">
                          <Icon name="stethoscope" size="xs" tone="muted-foreground" />
                          <Text class="text-xs text-muted-foreground">
                            {t("settings.providers.diagnostic.button")}
                          </Text>
                        </View>
                      </Button>
                      {cur.docsUrl ? (
                        <Button
                          testID={`provider-docs-open-${props.providerId}`}
                          variant="ghost"
                          size="sm"
                          onPress={() => {
                            if (cur.docsUrl) void openUrl(cur.docsUrl).catch(() => {});
                          }}
                        >
                          <View class="flex-row items-center gap-1">
                            <Text class="text-xs text-primary">
                              {t("settings.providers.detail.docs")}
                            </Text>
                            <Icon name="external-link" size="xs" tone="primary" />
                          </View>
                        </Button>
                      ) : null}
                    </View>
                  }
                  actions={
                    <View class="flex-row items-center gap-1.5">
                      <IconButton
                        testID={`provider-detail-check-btn-${props.providerId}`}
                        icon="rotate-cw"
                        size="sm"
                        variant="ghost"
                        disabled={Boolean(activeBusyKey())}
                        accessibilityLabel={t("settings.providers.actions.checkAgain")}
                        onPress={() => void props.onRefreshCatalog(props.providerId)}
                      />
                      {curStatus.canToggleEnabled ? (
                        <Switch
                          testID={`provider-detail-enable-switch-${props.providerId}`}
                          checked={cur.enabled}
                          disabled={Boolean(activeBusyKey())}
                          accessibilityLabel={t("settings.providers.enableProvider", {
                            name: formatProviderName(cur),
                          })}
                          onChange={({ checked }) =>
                            void props.onToggleEnabled(props.providerId, checked)
                          }
                        />
                      ) : null}
                      {split?.isSplit() ? (
                        <IconButton
                          testID="provider-detail-close-btn"
                          icon="x"
                          size="sm"
                          variant="ghost"
                          accessibilityLabel={t("common.actions.close")}
                          onPress={props.onBack}
                        />
                      ) : null}
                    </View>
                  }
                />
              );
            }}

            {() => {
              const cur = p();
              const curStatus = status();
              const errText = errorDetail();
              if (!cur || !curStatus || !errText) return null;
              return (
                <Alert
                  testID={`provider-error-${props.providerId}`}
                  variant={curStatus.kind === "requiresSetup" ? "warning" : "error"}
                  title={t("settings.providers.detail.unavailableTitle", {
                    name: formatProviderName(cur),
                  })}
                  description={errText}
                  actions={
                    <Button
                      testID={`provider-alert-diagnostic-${props.providerId}`}
                      variant="outline"
                      size="sm"
                      onPress={() => props.onOpenDiagnostic(props.providerId)}
                    >
                      {t("settings.providers.detail.diagnosticReport")}
                    </Button>
                  }
                />
              );
            }}

            {/* Provider Preferences (defaultModel, defaultMode, defaultThinking, customArgs, customEnv) */}
            <ProviderPreferencesSection
              hostId={props.hostId}
              providerId={props.providerId}
              provider={p}
              snapshot={snap}
              preferences={prefs}
              onSaved={props.onPreferencesSaved}
            />

            {/* Authentication */}
            <ProviderAuthenticationSection hostId={props.hostId} providerId={props.providerId} />

            {/* Installation */}
            {() => {
              const cur = p();
              return cur && cur.hasInstallationHooks ? (
                <SettingsSection title={t("settings.providers.installation.title")}>
                  <SettingsCard>
                    <SettingsRow
                      label={t("settings.providers.installation.version")}
                      hint={
                        info()
                          ? info()!.installed
                            ? t("shell.providers.cliInstalled", {
                                version: info()!.version ?? "unknown",
                              })
                            : t("shell.providers.cliNotInstalled")
                          : t("settings.providers.installation.checking")
                      }
                      control={
                        <View class="flex-row flex-wrap items-center gap-1.5">
                          <Button
                            testID={`provider-inspect-${props.providerId}`}
                            variant="outline"
                            size="sm"
                            disabled={Boolean(activeBusyKey())}
                            loading={isBusy("inspect")}
                            onPress={() => void props.onInspectCli(props.providerId)}
                          >
                            {t("shell.providers.inspectCli")}
                          </Button>
                          <Button
                            testID={`provider-check-updates-${props.providerId}`}
                            variant="outline"
                            size="sm"
                            disabled={Boolean(activeBusyKey())}
                            loading={isBusy("check")}
                            onPress={() => void props.onCheckUpdates(props.providerId)}
                          >
                            {t("shell.providers.checkUpdates")}
                          </Button>
                          <Button
                            testID={`provider-update-${props.providerId}`}
                            variant="secondary"
                            size="sm"
                            disabled={Boolean(activeBusyKey())}
                            loading={isBusy("update")}
                            onPress={() => void props.onUpdateCli(props.providerId)}
                          >
                            {t("shell.providers.updateCli")}
                          </Button>
                        </View>
                      }
                    />
                    {() =>
                      chk() ? (
                        <SettingsRow
                          label={t("settings.providers.installation.updates")}
                          hint={
                            chk()!.updateAvailable
                              ? t("shell.providers.cliUpdateAvailable", {
                                  latest: chk()!.latestVersion ?? "unknown",
                                })
                              : t("shell.providers.cliUpToDate", {
                                  version: chk()!.currentVersion ?? "—",
                                })
                          }
                        />
                      ) : null
                    }
                    {() =>
                      out()?.output ? (
                        <View class="border-t border-border bg-surface-0 px-4 py-3">
                          <Text
                            testID={`provider-update-output-${props.providerId}`}
                            class="font-mono text-xs text-muted-foreground"
                          >
                            {out()!.output}
                          </Text>
                          {out()!.truncated ? (
                            <Text class="mt-1 text-xs text-warning">
                              {t("settings.providers.installation.outputTruncated")}
                            </Text>
                          ) : null}
                        </View>
                      ) : null
                    }
                  </SettingsCard>
                </SettingsSection>
              ) : null;
            }}

            {/* Custom Models */}
            <ProviderCustomModelsSection
              hostId={props.hostId}
              providerId={props.providerId}
              provider={p}
              preferences={prefs}
              onSaved={props.onPreferencesSaved}
            />

            {/* Models */}
            <ProviderModelsSection
              providerId={props.providerId}
              provider={p}
              snapshot={snap}
              defaultModelId={() => prefOverride()?.defaultModel ?? null}
              refreshing={() => isBusy("refresh")}
              anyBusy={() => Boolean(activeBusyKey())}
              onRefreshCatalog={() => void props.onRefreshCatalog(props.providerId)}
            />

            {/* Instance Settings (when this provider is a created instance or custom ACP) */}
            {() => {
              const inst = instanceEntry();
              return inst ? (
                <ProviderInstanceSection
                  hostId={props.hostId}
                  instance={inst}
                  onUpdated={props.onUpdated}
                  onRemoved={props.onRemoved}
                />
              ) : null;
            }}
          </>
        );
      }}
    </View>
  );
}

// ── Providers List & Item ─────────────────────────────────────────────────────

export interface ProvidersListAndItemProps {
  readonly hostId: string | null;
  readonly selectedProviderId: string | null;
  readonly onOpenProvider: (providerId: string) => void;
  readonly onBack: () => void;
}

/**
 * 3-column-ready Providers list & detail (`SettingsListAndItem`) matching Paseo
 * `paseo/packages/app/src/provider-settings/internal/provider-list.tsx` + `provider-detail-page.tsx`.
 */
export function ProvidersListAndItem(props: ProvidersListAndItemProps): JSX.Element {
  const providers = signal<AvailableProviderDto[]>([]);
  const instances = signal<ProviderInstanceDto[]>([]);
  const preferences = signal<ParsedProviderPreferences>({ order: [], overrides: {} });
  const snapshotsById = signal<Record<string, ProviderCatalogSnapshot>>({});
  const installById = signal<Record<string, ProviderInstallationInfoDto>>({});
  const updateCheckById = signal<Record<string, ProviderUpdateCheckResultDto>>({});
  const updateOutcomeById = signal<Record<string, ProviderUpdateOutcomeDto>>({});
  const busyProviderKey = signal<string | null>(null);
  const loading = signal(false);
  const refreshingSnapshot = signal(false);
  const errorMsg = signal<string | null>(null);

  const addSheetOpen = signal(false);
  const addSheetStep = signal<"choose" | "duplicate" | "custom">("choose");
  const addSheetBaseId = signal<string | null>(null);
  const diagnosticProviderId = signal<string | null>(null);

  let loadSeq = 0;
  let disposed = false;
  cleanup(() => {
    disposed = true;
    loadSeq += 1;
  });

  const isHostConnected = () =>
    Boolean(
      props.hostId &&
        hostsMirror().some((h) => h.hostId === props.hostId && h.state === "connected"),
    );

  const sortedList = computed(() => {
    const rawList = providers().filter(
      (p): p is AvailableProviderDto => Boolean(p && typeof p.provider === "string"),
    );
    const hasReal = rawList.some(
      (p) => p.provider !== "mock" && p.provider !== "mock-slow",
    );
    const visibleList = hasReal
      ? rawList.filter((p) => p.provider !== "mock" && p.provider !== "mock-slow")
      : rawList;
    return sortProvidersForDisplay(visibleList, preferences().order);
  });

  const showProviderList = computed(
    () => isHostConnected() && !(loading() && providers().length === 0),
  );
  const showEmptyProviders = computed(() => sortedList().length === 0);

  const loadAll = async (hostId: string) => {
    const seq = ++loadSeq;
    loading.set(true);
    errorMsg.set(null);
    let api: HostApi | null = null;
    let loadedProviders: AvailableProviderDto[] = [];
    try {
      api = HostRuntime.getApi(hostId);
      const [avail, instList, prefsDto] = await Promise.all([
        api.listAvailableProviders(),
        api.listProviderInstances().catch(() => [] as ProviderInstanceDto[]),
        typeof api.getProviderPreferences === "function"
          ? api.getProviderPreferences().catch(() => null)
          : Promise.resolve(null),
      ]);
      if (disposed || seq !== loadSeq) return;
      const cleanAvail = avail.filter(
        (p): p is AvailableProviderDto => Boolean(p && typeof p.provider === "string"),
      );
      loadedProviders = cleanAvail;
      providers.set(cleanAvail);
      instances.set(instList);
      if (prefsDto) {
        preferences.set(parseProviderPreferencesDto(prefsDto));
      }
    } catch (err) {
      if (!disposed && seq === loadSeq) errorMsg.set(String(err));
    } finally {
      api?.dispose();
      if (!disposed && seq === loadSeq) loading.set(false);
    }

    if (disposed || seq !== loadSeq) return;
    // Run catalog snapshot fetch and opportunistic CLI version inspection concurrently
    // so row subtitles display versions promptly without waiting for cold snapshots.
    const snapshotTask = (async () => {
      let snapApi: HostApi | null = null;
      try {
        snapApi = HostRuntime.getApi(hostId);
        const snapRaw = await snapApi.getProvidersSnapshot(null, null, null).catch(() => null);
        if (disposed || seq !== loadSeq) return;
        if (snapRaw) {
          const parsed = parseProviderSnapshots(snapRaw);
          const map: Record<string, ProviderCatalogSnapshot> = {};
          for (const entry of parsed) {
            if (entry && entry.provider) map[entry.provider] = entry;
          }
          snapshotsById.set(map);
        }
      } finally {
        snapApi?.dispose();
      }
    })();

    const inspectTask = (async () => {
      const inspectTargets = sortProvidersForDisplay(
        loadedProviders,
        preferences().order,
      ).filter(
        (p) =>
          p.provider !== "mock" &&
          p.provider !== "mock-slow" &&
          (p.installed || p.available) &&
          p.hasInstallationHooks &&
          !installById()[p.provider],
      );
      if (inspectTargets.length === 0) return;
      let inspectApi: HostApi | null = null;
      try {
        inspectApi = HostRuntime.getApi(hostId);
        for (let i = 0; i < inspectTargets.length; i += 4) {
          if (disposed || seq !== loadSeq) return;
          const batch = inspectTargets.slice(i, i + 4);
          const results = await Promise.all(
            batch.map((p) =>
              inspectApi!
                .inspectProviderInstallation(p.provider, false)
                .then((info) => ({ id: p.provider, info }))
                .catch(() => null),
            ),
          );
          if (disposed || seq !== loadSeq) return;
          const updates: Record<string, ProviderInstallationInfoDto> = {};
          for (const item of results) {
            if (item) updates[item.id] = item.info;
          }
          if (Object.keys(updates).length > 0) {
            installById.update((prev) => ({ ...prev, ...updates }));
          }
        }
      } finally {
        inspectApi?.dispose();
      }
    })();

    await Promise.all([snapshotTask, inspectTask]);
  };

  effect(() => {
    const hid = isHostConnected() ? props.hostId : null;
    if (hid) {
      queueMicrotask(() => {
        if (!disposed) void loadAll(hid);
      });
    } else {
      loadSeq += 1;
      queueMicrotask(() => {
        if (disposed) return;
        providers.set([]);
        instances.set([]);
        preferences.set({ order: [], overrides: {} });
        snapshotsById.set({});
        installById.set({});
        updateCheckById.set({});
        updateOutcomeById.set({});
        loading.set(false);
      });
    }
  });

  const handleToggleEnabled = async (providerId: string, nextEnabled: boolean) => {
    if (!props.hostId || busyProviderKey()) return;
    busyProviderKey.set(`toggle:${providerId}`);
    let api: HostApi | null = null;
    try {
      api = HostRuntime.getApi(props.hostId);
      await api.setProviderEnabled(providerId, nextEnabled);
      const [avail, prefsDto] = await Promise.all([
        api.listAvailableProviders(),
        typeof api.getProviderPreferences === "function"
          ? api.getProviderPreferences().catch(() => null)
          : Promise.resolve(null),
      ]);
      if (disposed) return;
      providers.set(
        avail.filter((p): p is AvailableProviderDto => Boolean(p && typeof p.provider === "string")),
      );
      if (prefsDto) {
        preferences.set(parseProviderPreferencesDto(prefsDto));
      }
      if (nextEnabled && props.hostId) {
        const targetHostId = props.hostId;
        void (async () => {
          let snapApi: HostApi | null = null;
          try {
            snapApi = HostRuntime.getApi(targetHostId);
            const snapRaw = await snapApi.refreshProvidersSnapshot(null, [providerId]);
            if (disposed) return;
            const parsed = parseProviderSnapshots(snapRaw);
            snapshotsById.update((prev) => {
              const next = { ...prev };
              for (const entry of parsed) next[entry.provider] = entry;
              return next;
            });
          } catch {
            // Background snapshot refresh after toggle is best-effort.
          } finally {
            snapApi?.dispose();
          }
        })();
      }
    } catch (err) {
      if (!disposed) errorMsg.set(String(err));
    } finally {
      api?.dispose();
      if (!disposed) busyProviderKey.set(null);
    }
  };

  const handleRefreshCatalog = async (providerId: string) => {
    if (!props.hostId || busyProviderKey()) return;
    busyProviderKey.set(`refresh:${providerId}`);
    let api: HostApi | null = null;
    try {
      api = HostRuntime.getApi(props.hostId);
      const snapRaw = await api.refreshProvidersSnapshot(null, [providerId]);
      const parsed = parseProviderSnapshots(snapRaw);
      snapshotsById.update((prev) => {
        const next = { ...prev };
        for (const entry of parsed) next[entry.provider] = entry;
        return next;
      });
      const avail = await api.listAvailableProviders();
      if (!disposed) {
        providers.set(
          avail.filter(
            (p): p is AvailableProviderDto => Boolean(p && typeof p.provider === "string"),
          ),
        );
      }
    } catch (err) {
      if (!disposed) errorMsg.set(String(err));
    } finally {
      api?.dispose();
      if (!disposed) busyProviderKey.set(null);
    }
  };

  const handleInspectCli = async (providerId: string) => {
    if (!props.hostId || busyProviderKey()) return;
    busyProviderKey.set(`inspect:${providerId}`);
    let api: HostApi | null = null;
    try {
      api = HostRuntime.getApi(props.hostId);
      const info = await api.inspectProviderInstallation(providerId, true);
      if (!disposed) installById.update((prev) => ({ ...prev, [providerId]: info }));
    } catch (err) {
      if (!disposed) errorMsg.set(String(err));
    } finally {
      api?.dispose();
      if (!disposed) busyProviderKey.set(null);
    }
  };

  const handleCheckUpdates = async (providerId: string) => {
    if (!props.hostId || busyProviderKey()) return;
    busyProviderKey.set(`check:${providerId}`);
    let api: HostApi | null = null;
    try {
      api = HostRuntime.getApi(props.hostId);
      const res = await api.checkProviderUpdates(providerId, true);
      if (!disposed) updateCheckById.update((prev) => ({ ...prev, [providerId]: res }));
    } catch (err) {
      if (!disposed) errorMsg.set(String(err));
    } finally {
      api?.dispose();
      if (!disposed) busyProviderKey.set(null);
    }
  };

  const handleUpdateCli = async (providerId: string) => {
    if (!props.hostId || busyProviderKey()) return;
    busyProviderKey.set(`update:${providerId}`);
    let api: HostApi | null = null;
    try {
      api = HostRuntime.getApi(props.hostId);
      const res = await api.updateProviderInstallation(providerId);
      if (!disposed) {
        updateOutcomeById.update((prev) => ({ ...prev, [providerId]: res }));
        if (res.success) {
          const info = await api.inspectProviderInstallation(providerId, true).catch(() => null);
          if (info && !disposed) {
            installById.update((prev) => ({ ...prev, [providerId]: info }));
          }
        }
      }
    } catch (err) {
      if (!disposed) errorMsg.set(String(err));
    } finally {
      api?.dispose();
      if (!disposed) busyProviderKey.set(null);
    }
  };

  const handleMoveProvider = async (
    sortedList: readonly AvailableProviderDto[],
    providerId: string,
    direction: "up" | "down",
  ) => {
    if (!props.hostId || busyProviderKey()) return;
    const ids = sortedList.map((p) => p.provider);
    const nextOrder = moveProviderIdInOrder(ids, providerId, direction);
    if (nextOrder.every((id, idx) => id === ids[idx])) return;

    busyProviderKey.set(`reorder:${providerId}`);
    let api: HostApi | null = null;
    try {
      api = HostRuntime.getApi(props.hostId);
      const updatedDto = await api.setProviderOrder(nextOrder);
      if (!disposed) {
        preferences.set(parseProviderPreferencesDto(updatedDto));
      }
    } catch (err) {
      if (!disposed) errorMsg.set(String(err));
    } finally {
      api?.dispose();
      if (!disposed) busyProviderKey.set(null);
    }
  };

  const handleRemoveInstance = async (p: AvailableProviderDto | null | undefined) => {
    if (!p || !p.provider) return;
    const inst = instances().find((i) => i.instanceId === p.provider);
    if (!props.hostId || !inst || busyProviderKey()) return;
    const confirm = await AlertDialog.show({
      title: t("shell.providers.deleteConfirmTitle"),
      description: t("shell.providers.deleteConfirmBody", {
        name: inst.displayName,
        id: inst.instanceId,
      }),
      actions: [
        { id: "cancel", label: t("common.actions.cancel"), role: "cancel" },
        { id: "delete", label: t("shell.providers.deleteConfirmAction"), role: "destructive" },
      ],
    });
    if (confirm.action !== "delete") return;
    busyProviderKey.set(`remove:${inst.instanceId}`);
    let api: HostApi | null = null;
    try {
      api = HostRuntime.getApi(props.hostId);
      await api.deleteProviderInstance(inst.instanceId);
      if (!disposed) {
        await loadAll(props.hostId);
        if (props.selectedProviderId === inst.instanceId) {
          props.onBack();
        }
      }
    } catch (err) {
      if (!disposed) errorMsg.set(String(err));
    } finally {
      api?.dispose();
      if (!disposed) busyProviderKey.set(null);
    }
  };

  const listNode = (
    <View testID="settings-providers-section" class="gap-4">
      {() => (errorMsg() ? <Alert variant="error" title={errorMsg()!} /> : null)}
      {() => {
        if (!isHostConnected()) {
          return (
            <SettingsCard>
              <View class="p-4">
                <Text class="text-xs text-muted-foreground">
                  {t("shell.providers.noConnectedHost")}
                </Text>
              </View>
            </SettingsCard>
          );
        }
        if (loading() && providers().length === 0) {
          return (
            <View class="items-center py-6">
              <Spinner accessibilityLabel={t("ui.loading")} />
            </View>
          );
        }
        return null;
      }}
      {() =>
        showProviderList() ? (
          <SettingsCard testID="provider-list">
            {() =>
              showEmptyProviders() ? (
                <View class="p-4">
                  <Text class="text-xs text-muted-foreground">
                    {t("shell.providers.emptyProviders")}
                  </Text>
                </View>
              ) : null
            }
            <Each of={sortedList()} key={(item) => item?.provider ?? ""}>
              {(item, rowIndex) => {
                const initialItem = item();
                const p = () => item() ?? initialItem;
                const idx = () => rowIndex();
                const pid = initialItem?.provider ?? "";
                if (!pid) return <View />;
                const selected = () => props.selectedProviderId === pid;
                const status = () => {
                  const cur = p();
                  if (!cur) return null;
                  const isBusy = (act: string) => busyProviderKey() === `${act}:${pid}`;
                  return resolveProviderStatus({
                    entry: cur,
                    snapshot: snapshotsById()[pid],
                    installInfo: installById()[pid],
                    updateCheck: updateCheckById()[pid],
                    updateOutcome: updateOutcomeById()[pid],
                    checking: isBusy("refresh") || isBusy("inspect"),
                    updating: isBusy("update"),
                  });
                };
                const hint = () => {
                  const cur = p();
                  const curStatus = status();
                  if (!cur || !curStatus) {
                    return { text: "", tone: "muted" as const };
                  }
                  return rowHintFor(cur, curStatus, snapshotsById()[pid]);
                };
                const inst = () => instances().find((i) => i.instanceId === pid);

                return (
                  <View testID={`provider-row-${pid}`}>
                    <View
                      class={`relative flex-row items-center justify-between gap-2 border-b border-border px-4 py-3 ${selected() ? "bg-surface-selected" : "hover:bg-surface-hover"}`}
                    >
                      <Button
                        testID={`provider-row-open-${pid}`}
                        variant="ghost"
                        size="sm"
                        class="h-auto min-w-0 flex-1 justify-start rounded-none px-0 py-0 hover:bg-transparent"
                        onPress={() => props.onOpenProvider(pid)}
                      >
                        <View class="w-full flex-row items-center gap-3">
                          <ProviderIcon provider={iconProviderFor(p())} size="md" />
                          <View class="min-w-0 flex-1 gap-0.5">
                            <View class="flex-row items-center gap-1.5">
                              <Text class="truncate text-sm font-medium text-foreground">
                                {() => formatProviderName(p())}
                              </Text>
                              {() => {
                                const cur = p();
                                return cur && cur.extends ? (
                                  <Badge variant="outline" size="sm">
                                    {cur.extends === "acp" ? "ACP" : cur.extends}
                                  </Badge>
                                ) : null;
                              }}
                            </View>
                            <Text
                              class={`truncate text-xs ${hint().tone === "error" ? "text-status-danger" : hint().tone === "info" ? "text-info" : "text-muted-foreground"}`}
                            >
                              {() => hint().text}
                            </Text>
                          </View>
                        </View>
                      </Button>

                      <View class="shrink-0 flex-row items-center gap-1.5">
                        <Menu
                          placement="bottom"
                          align="end"
                          trigger={
                            <View
                              testID={`provider-row-menu-${pid}`}
                              role="button"
                              focusable
                              accessibilityLabel={t("settings.providers.actions.menu", {
                                name: formatProviderName(p()),
                              })}
                              class="size-7 items-center justify-center rounded-md hover:bg-surface-hover focus-visible:ring-2 focus-visible:ring-ring"
                            >
                              <Icon name="ellipsis-vertical" size="sm" tone="muted-foreground" />
                            </View>
                          }
                        >
                          <MenuItem
                            testID={`provider-menu-check-${pid}`}
                            icon="rotate-cw"
                            disabled={Boolean(busyProviderKey())}
                            onSelect={() => void handleRefreshCatalog(pid)}
                          >
                            {t("settings.providers.actions.checkAgain")}
                          </MenuItem>
                          <MenuItem
                            testID={`provider-menu-diagnostic-${pid}`}
                            icon="stethoscope"
                            onSelect={() => diagnosticProviderId.set(pid)}
                          >
                            {t("settings.providers.diagnostic.button")}
                          </MenuItem>
                          {() => {
                            const cur = p();
                            const curStatus = status();
                            return cur && curStatus?.canToggleEnabled ? (
                              <MenuItem
                                testID={`provider-menu-toggle-${pid}`}
                                icon={cur.enabled ? "circle-slash" : "circle-check"}
                                disabled={Boolean(busyProviderKey())}
                                onSelect={() => void handleToggleEnabled(pid, !cur.enabled)}
                              >
                                {cur.enabled
                                  ? t("settings.providers.actions.disable")
                                  : t("settings.providers.actions.enable")}
                              </MenuItem>
                            ) : null;
                          }}
                          <MenuSeparator />
                          <MenuItem
                            testID={`provider-menu-move-up-${pid}`}
                            icon="arrow-up"
                            disabled={idx() === 0 || Boolean(busyProviderKey())}
                            onSelect={() => void handleMoveProvider(sortedList(), pid, "up")}
                          >
                            {t("settings.providers.actions.moveUp")}
                          </MenuItem>
                          <MenuItem
                            testID={`provider-menu-move-down-${pid}`}
                            icon="arrow-down"
                            disabled={
                              idx() === sortedList().length - 1 || Boolean(busyProviderKey())
                            }
                            onSelect={() => void handleMoveProvider(sortedList(), pid, "down")}
                          >
                            {t("settings.providers.actions.moveDown")}
                          </MenuItem>
                          {() => {
                            const cur = p();
                            return cur && !cur.extends ? (
                              <>
                                <MenuSeparator />
                                <MenuItem
                                  testID={`provider-menu-duplicate-${pid}`}
                                  icon="copy-plus"
                                  onSelect={() => {
                                    addSheetStep.set("duplicate");
                                    addSheetBaseId.set(pid);
                                    addSheetOpen.set(true);
                                  }}
                                >
                                  {t("settings.providers.instance.duplicate")}
                                </MenuItem>
                              </>
                            ) : null;
                          }}
                          {() =>
                            inst() ? (
                              <>
                                <MenuSeparator />
                                <MenuItem
                                  testID={`provider-menu-remove-${pid}`}
                                  icon="trash"
                                  destructive
                                  disabled={Boolean(busyProviderKey())}
                                  onSelect={() => void handleRemoveInstance(p())}
                                >
                                  {t("settings.providers.remove.confirm")}
                                </MenuItem>
                              </>
                            ) : null
                          }
                        </Menu>

                        {() => {
                          const cur = p();
                          const curStatus = status();
                          return cur && curStatus?.canToggleEnabled ? (
                            <Switch
                              testID={`provider-opt-in-switch-${pid}`}
                              checked={cur.enabled}
                              disabled={Boolean(busyProviderKey())}
                              accessibilityLabel={t("settings.providers.enableProvider", {
                                name: formatProviderName(cur),
                              })}
                              onChange={({ checked }) =>
                                void handleToggleEnabled(pid, checked)
                              }
                            />
                          ) : null;
                        }}
                        <Icon name="chevron-right" size="sm" tone="muted-foreground" />
                      </View>
                      {() =>
                        selected() ? (
                          <View
                            testID={`provider-row-accent-${pid}`}
                            class="absolute top-2 bottom-2 left-0 w-0.5 rounded-r bg-brand-accent"
                          />
                        ) : null
                      }
                    </View>
                  </View>
                );
              }}
            </Each>
            <SettingsAddRow
              testID="provider-list-add-row"
              label={t("settings.providers.addProvider")}
              disabled={!isHostConnected() || refreshingSnapshot()}
              onPress={() => {
                addSheetStep.set("choose");
                addSheetBaseId.set(null);
                addSheetOpen.set(true);
              }}
            />
          </SettingsCard>
        ) : null
      }
      {props.hostId ? (
        <>
          <AddProviderSheet
            hostId={props.hostId}
            open={addSheetOpen()}
            initialStep={addSheetStep()}
            initialBaseId={addSheetBaseId()}
            providers={providers()}
            onClose={() => addSheetOpen.set(false)}
            onAdded={(newId) => {
              if (props.hostId) {
                void loadAll(props.hostId).then(() => props.onOpenProvider(newId));
              }
            }}
          />
          <DiagnosticSheet
            hostId={props.hostId}
            open={diagnosticProviderId() !== null}
            provider={
              providers().find((p) => p.provider === diagnosticProviderId()) ?? null
            }
            onClose={() => diagnosticProviderId.set(null)}
          />
        </>
      ) : null}
    </View>
  );

  return (
    <SettingsListAndItem
      listKey={`providers:${props.hostId ?? "local"}`}
      title={t("settings.hostSections.providers")}
      list={listNode}
      action={
        isHostConnected()
          ? {
              testID: "provider-list-add",
              label: t("settings.providers.addProvider"),
              icon: "plus",
              onPress: () => {
                addSheetStep.set("choose");
                addSheetBaseId.set(null);
                addSheetOpen.set(true);
              },
            }
          : undefined
      }
      item={
        props.selectedProviderId && props.hostId
          ? {
              key: props.selectedProviderId,
              page: (
                <ProviderDetailPage
                  hostId={props.hostId}
                  providerId={props.selectedProviderId}
                  providers={providers}
                  instances={instances}
                  snapshotsById={snapshotsById}
                  installById={installById}
                  updateCheckById={updateCheckById}
                  updateOutcomeById={updateOutcomeById}
                  preferences={preferences}
                  busyKey={busyProviderKey}
                  onBack={props.onBack}
                  onToggleEnabled={handleToggleEnabled}
                  onRefreshCatalog={handleRefreshCatalog}
                  onInspectCli={handleInspectCli}
                  onCheckUpdates={handleCheckUpdates}
                  onUpdateCli={handleUpdateCli}
                  onOpenDiagnostic={(pid) => diagnosticProviderId.set(pid)}
                  onPreferencesSaved={async (next) => {
                    preferences.set(next);
                    if (props.hostId) {
                      let api: HostApi | null = null;
                      try {
                        api = HostRuntime.getApi(props.hostId);
                        const avail = await api.listAvailableProviders();
                        if (!disposed) providers.set(avail);
                      } catch {
                        // Keep saved preferences even if list refresh fails transiently.
                      } finally {
                        api?.dispose();
                      }
                    }
                  }}
                  onUpdated={async () => {
                    if (props.hostId) await loadAll(props.hostId);
                  }}
                  onRemoved={props.onBack}
                />
              ),
            }
          : null
      }
      onBack={props.onBack}
    />
  );
}
