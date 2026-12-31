import { cleanup, effect, signal, Text, View, type JSX } from "nsh";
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
  AdaptiveModalSheet,
  Alert,
  AlertDialog,
  Badge,
  Button,
  Field,
  Icon,
  IconButton,
  Input,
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
  fx: "FX",
  trae: "Trae",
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

/** Sorts providers into Paseo canonical order with `mock` fixture always last. */
export function sortProvidersForDisplay(
  list: readonly AvailableProviderDto[],
): AvailableProviderDto[] {
  const rank = (id: string): number => {
    const lower = id.toLowerCase();
    if (lower === "mock") return 10_000;
    const idx = CANONICAL_PROVIDER_ORDER.indexOf(lower);
    return idx >= 0 ? idx : 1_000;
  };
  return [...list].sort((a, b) => {
    const ra = rank(a.provider);
    const rb = rank(b.provider);
    if (ra !== rb) return ra - rb;
    return formatProviderName(a).localeCompare(formatProviderName(b));
  });
}

export function formatProviderName(p: AvailableProviderDto): string {
  const mapped = PROVIDER_DISPLAY_NAMES[p.provider.toLowerCase()];
  if (mapped) return mapped;
  if (p.displayName && p.displayName !== p.provider) return p.displayName;
  return p.provider.charAt(0).toUpperCase() + p.provider.slice(1);
}

export interface AddProviderSheetProps {
  readonly hostId: string;
  readonly open: boolean;
  readonly providers: readonly AvailableProviderDto[];
  readonly onClose: () => void;
  readonly onAdded: (providerId: string) => void;
}

/**
 * Add Provider modal (`AdaptiveModalSheet`) matching Paseo
 * `paseo/packages/app/src/provider-settings/internal/add-provider-sheet.tsx`.
 */
export function AddProviderSheet(props: AddProviderSheetProps): JSX.Element {
  const step = signal<"choose" | "duplicate" | "custom">("choose");
  const instId = signal("");
  const extendsId = signal("");
  const displayName = signal("");
  const configJson = signal("{}");
  const credsDir = signal("");
  const isolateCreds = signal(false);
  const formError = signal<string | null>(null);
  const saving = signal(false);

  const resetForm = (kind: "choose" | "duplicate" | "custom") => {
    step.set(kind);
    instId.set("");
    const firstBase = props.providers.find((p) => !p.extends) ?? props.providers[0];
    extendsId.set(kind === "custom" ? "acp" : firstBase?.provider ?? "claude");
    displayName.set("");
    configJson.set("{}");
    credsDir.set("");
    isolateCreds.set(false);
    formError.set(null);
  };

  const handleSave = async () => {
    if (saving()) return;
    const id = instId().trim();
    const base = extendsId().trim();
    if (!id || !base) {
      formError.set(t("shell.providers.instanceRequiredError"));
      return;
    }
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

    saving.set(true);
    formError.set(null);
    let api: HostApi | null = null;
    try {
      api = HostRuntime.getApi(props.hostId);
      await api.createProviderInstance({
        instanceId: id,
        extends: base,
        displayName: displayName().trim() || id,
        configJson: rawConfig,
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
      .filter((p) => !p.extends || p.extends === "acp")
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
      maxWidth={500}
      height={step() === "choose" ? 280 : 460}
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

            {step() === "duplicate" ? (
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
            ) : null}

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

export interface ProviderDetailPageProps {
  readonly hostId: string;
  readonly providerId: string;
  readonly providers: readonly AvailableProviderDto[];
  readonly instances: readonly ProviderInstanceDto[];
  readonly snapshotsById: Readonly<Record<string, ProviderCatalogSnapshot>>;
  readonly installById: Readonly<Record<string, ProviderInstallationInfoDto>>;
  readonly updateCheckById: Readonly<Record<string, ProviderUpdateCheckResultDto>>;
  readonly updateOutcomeById: Readonly<Record<string, ProviderUpdateOutcomeDto>>;
  readonly busyKey: string | null;
  readonly onBack: () => void;
  readonly onToggleEnabled: (providerId: string, next: boolean) => Promise<void>;
  readonly onRefreshCatalog: (providerId: string) => Promise<void>;
  readonly onInspectCli: (providerId: string) => Promise<void>;
  readonly onCheckUpdates: (providerId: string) => Promise<void>;
  readonly onUpdateCli: (providerId: string) => Promise<void>;
  readonly onUpdated: () => Promise<void>;
  readonly onRemoved: () => void;
}

/**
 * Provider detail view (`paseo/packages/app/src/provider-settings/internal/provider-detail-page.tsx`).
 */
export function ProviderDetailPage(props: ProviderDetailPageProps): JSX.Element {
  const split = SettingsSplitContext();
  const modelSearch = signal("");
  const instSaving = signal(false);
  const instError = signal<string | null>(null);
  const instNameDraft = signal("");
  const instConfigDraft = signal("{}");
  const instCredsDraft = signal("");
  const instIsolateDraft = signal(false);
  const syncedInstanceId = signal<string | null>(null);

  const providerEntry = () =>
    props.providers.find((p) => p.provider === props.providerId) ?? null;
  const instanceEntry = () =>
    props.instances.find((i) => i.instanceId === props.providerId) ?? null;

  effect(() => {
    const inst = instanceEntry();
    if (inst && syncedInstanceId() !== inst.instanceId) {
      queueMicrotask(() => {
        syncedInstanceId.set(inst.instanceId);
        instNameDraft.set(inst.displayName);
        instConfigDraft.set(inst.configJson || "{}");
        instCredsDraft.set(inst.credentialsDir ?? "");
        instIsolateDraft.set(inst.ownsDirectory);
        instError.set(null);
      });
    }
  });

  const handleSaveInstance = async () => {
    const inst = instanceEntry();
    if (!inst || instSaving()) return;
    const raw = instConfigDraft().trim() || "{}";
    try {
      const parsed = JSON.parse(raw);
      if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) {
        instError.set(t("shell.providers.instanceInvalidJson"));
        return;
      }
    } catch {
      instError.set(t("shell.providers.instanceInvalidJson"));
      return;
    }
    instSaving.set(true);
    instError.set(null);
    let api: HostApi | null = null;
    try {
      api = HostRuntime.getApi(props.hostId);
      await api.updateProviderInstance(inst.instanceId, {
        displayName: instNameDraft().trim() || inst.instanceId,
        configJson: raw,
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
    const inst = instanceEntry();
    if (!inst || instSaving()) return;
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

  return (
    <View testID="provider-detail-page" class="gap-6">
      {() => {
        const p = providerEntry();
        if (!p) {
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

        const snap = props.snapshotsById[p.provider];
        const info = props.installById[p.provider];
        const chk = props.updateCheckById[p.provider];
        const out = props.updateOutcomeById[p.provider];
        const inst = instanceEntry();
        const isBusy = (act: string) => props.busyKey === `${act}:${p.provider}`;
        const models = snap?.models ?? [];
        const q = modelSearch().trim().toLowerCase();
        const filteredModels = q
          ? models.filter(
              (m) => m.id.toLowerCase().includes(q) || (m.label ?? "").toLowerCase().includes(q),
            )
          : models;

        return (
          <>
            <SettingsDetailHeader
              testID="provider-detail-header"
              backLabel={split?.isSplit() ? undefined : t("settings.hostSections.providers")}
              onBack={props.onBack}
              icon={<ProviderIcon provider={p.provider} size="lg" />}
              title={formatProviderName(p)}
              status={
                <View class="flex-row flex-wrap items-center gap-2 pt-1">
                  <StatusPill
                    size="sm"
                    dot
                    tone={
                      p.requiresOptIn && !p.enabled
                        ? "muted"
                        : p.available
                          ? "success"
                          : "warning"
                    }
                  >
                    {p.requiresOptIn && !p.enabled
                      ? t("settings.providers.statuses.disabled")
                      : p.available
                        ? t("settings.providers.statuses.available")
                        : t("settings.providers.statuses.notInstalled")}
                  </StatusPill>
                  {p.extends ? (
                    <Badge variant="outline" size="sm">
                      {t("shell.providers.instanceBadge", { parent: p.extends })}
                    </Badge>
                  ) : null}
                </View>
              }
              actions={
                <View class="flex-row items-center gap-1.5">
                  {p.installed || p.requiresOptIn ? (
                    <Switch
                      checked={p.enabled}
                      disabled={Boolean(props.busyKey)}
                      accessibilityLabel={t("settings.providers.enableProvider", {
                        name: formatProviderName(p),
                      })}
                      onChange={({ checked }) => void props.onToggleEnabled(p.provider, checked)}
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

            {snap && !snap.available && snap.error ? (
              <Alert
                testID={`provider-error-${p.provider}`}
                variant="error"
                title={t("settings.providers.detail.unavailableTitle", {
                  name: formatProviderName(p),
                })}
                description={snap.error}
              />
            ) : null}

            {/* Authentication */}
            <ProviderAuthenticationSection hostId={props.hostId} providerId={p.provider} />

            {/* Installation */}
            {p.hasInstallationHooks ? (
              <SettingsSection title={t("settings.providers.installation.title")}>
                <SettingsCard>
                  <SettingsRow
                    label={t("settings.providers.installation.version")}
                    hint={
                      info
                        ? info.installed
                          ? t("shell.providers.cliInstalled", {
                              version: info.version ?? "unknown",
                            })
                          : t("shell.providers.cliNotInstalled")
                        : t("settings.providers.installation.checking")
                    }
                    control={
                      <View class="flex-row flex-wrap items-center gap-1.5">
                        <Button
                          testID={`provider-inspect-${p.provider}`}
                          variant="outline"
                          size="sm"
                          disabled={Boolean(props.busyKey)}
                          loading={isBusy("inspect")}
                          onPress={() => void props.onInspectCli(p.provider)}
                        >
                          {t("shell.providers.inspectCli")}
                        </Button>
                        <Button
                          testID={`provider-check-updates-${p.provider}`}
                          variant="outline"
                          size="sm"
                          disabled={Boolean(props.busyKey)}
                          loading={isBusy("check")}
                          onPress={() => void props.onCheckUpdates(p.provider)}
                        >
                          {t("shell.providers.checkUpdates")}
                        </Button>
                        <Button
                          testID={`provider-update-${p.provider}`}
                          variant="secondary"
                          size="sm"
                          disabled={Boolean(props.busyKey)}
                          loading={isBusy("update")}
                          onPress={() => void props.onUpdateCli(p.provider)}
                        >
                          {t("shell.providers.updateCli")}
                        </Button>
                      </View>
                    }
                  />
                  {chk ? (
                    <SettingsRow
                      label={t("settings.providers.installation.updates")}
                      hint={
                        chk.updateAvailable
                          ? t("shell.providers.cliUpdateAvailable", {
                              latest: chk.latestVersion ?? "unknown",
                            })
                          : t("shell.providers.cliUpToDate", {
                              version: chk.currentVersion ?? "—",
                            })
                      }
                    />
                  ) : null}
                  {out?.output ? (
                    <View class="border-t border-border bg-surface-0 px-4 py-3">
                      <Text
                        testID={`provider-update-output-${p.provider}`}
                        class="font-mono text-xs text-muted-foreground"
                      >
                        {out.output}
                      </Text>
                    </View>
                  ) : null}
                </SettingsCard>
              </SettingsSection>
            ) : null}

            {/* Models */}
            <SettingsSection
              title={t("settings.providers.models.title")}
              trailing={
                p.enabled && p.available ? (
                  <Button
                    testID={`provider-refresh-catalog-${p.provider}`}
                    variant="outline"
                    size="sm"
                    disabled={Boolean(props.busyKey)}
                    loading={isBusy("refresh")}
                    onPress={() => void props.onRefreshCatalog(p.provider)}
                  >
                    {t("settingsProviders.refreshCatalog")}
                  </Button>
                ) : undefined
              }
            >
              <SettingsCard>
                {models.length > 4 ? (
                  <View class="border-b border-border p-3">
                    <Input
                      size="sm"
                      value={modelSearch()}
                      placeholder={t("settings.providers.models.searchPlaceholder")}
                      onChange={({ value }) => modelSearch.set(value)}
                    />
                  </View>
                ) : null}
                {filteredModels.length === 0 ? (
                  <View class="px-4 py-3.5">
                    <Text class="text-xs text-muted-foreground">
                      {q
                        ? t("settings.providers.models.noSearchMatches")
                        : t("settings.providers.models.noneDetected")}
                    </Text>
                  </View>
                ) : (
                  filteredModels.slice(0, 24).map((m) => (
                    <SettingsRow
                      label={m.label || m.id}
                      hint={m.label && m.label !== m.id ? m.id : undefined}
                    />
                  ))
                )}
              </SettingsCard>
            </SettingsSection>

            {/* Instance Settings (when this provider is a created instance) */}
            {inst ? (
              <SettingsSection title={t("settings.providers.instance.settings")}>
                <SettingsCard>
                  <View class="gap-3 p-4">
                    <Field
                      label={t("shell.providers.instanceDisplayNameLabel")}
                      error={instError() ?? undefined}
                    >
                      <Input
                        size="sm"
                        value={instNameDraft()}
                        onChange={({ value }) => instNameDraft.set(value)}
                      />
                    </Field>
                    <Field label={t("shell.providers.instanceConfigLabel")}>
                      <Textarea
                        value={instConfigDraft()}
                        onChange={({ value }) => instConfigDraft.set(value)}
                      />
                    </Field>
                    <Field label={t("shell.providers.instanceCredsDirLabel")}>
                      <Input
                        size="sm"
                        value={instCredsDraft()}
                        onChange={({ value }) => instCredsDraft.set(value)}
                      />
                    </Field>
                    <Switch
                      size="sm"
                      checked={instIsolateDraft()}
                      onChange={({ checked }) => instIsolateDraft.set(checked)}
                    >
                      {t("shell.providers.instanceIsolateCreds")}
                    </Switch>
                    <View class="flex-row items-center justify-between pt-2">
                      <Button
                        testID={`provider-instance-delete-${inst.instanceId}`}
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
            ) : null}
          </>
        );
      }}
    </View>
  );
}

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
  const snapshotsById = signal<Record<string, ProviderCatalogSnapshot>>({});
  const installById = signal<Record<string, ProviderInstallationInfoDto>>({});
  const updateCheckById = signal<Record<string, ProviderUpdateCheckResultDto>>({});
  const updateOutcomeById = signal<Record<string, ProviderUpdateOutcomeDto>>({});
  const busyProviderKey = signal<string | null>(null);
  const loading = signal(false);
  const refreshingSnapshot = signal(false);
  const errorMsg = signal<string | null>(null);
  const addSheetOpen = signal(false);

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

  const loadAll = async (hostId: string) => {
    const seq = ++loadSeq;
    loading.set(true);
    errorMsg.set(null);
    let api: HostApi | null = null;
    try {
      api = HostRuntime.getApi(hostId);
      const [avail, instList] = await Promise.all([
        api.listAvailableProviders(),
        api.listProviderInstances().catch(() => [] as ProviderInstanceDto[]),
      ]);
      if (disposed || seq !== loadSeq) return;
      providers.set(avail);
      instances.set(instList);
    } catch (err) {
      if (!disposed && seq === loadSeq) errorMsg.set(String(err));
    } finally {
      api?.dispose();
      if (!disposed && seq === loadSeq) loading.set(false);
    }

    if (disposed || seq !== loadSeq) return;
    let snapApi: HostApi | null = null;
    try {
      snapApi = HostRuntime.getApi(hostId);
      const snapRaw = await snapApi.getProvidersSnapshot(null, null, null).catch(() => null);
      if (disposed || seq !== loadSeq) return;
      if (snapRaw) {
        const parsed = parseProviderSnapshots(snapRaw);
        const map: Record<string, ProviderCatalogSnapshot> = {};
        for (const entry of parsed) map[entry.provider] = entry;
        snapshotsById.set(map);
      }
    } finally {
      snapApi?.dispose();
    }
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
        snapshotsById.set({});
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
      if (!disposed) await loadAll(props.hostId);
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
      if (!disposed) updateOutcomeById.update((prev) => ({ ...prev, [providerId]: res }));
    } catch (err) {
      if (!disposed) errorMsg.set(String(err));
    } finally {
      api?.dispose();
      if (!disposed) busyProviderKey.set(null);
    }
  };

  const subtitleFor = (p: AvailableProviderDto): string => {
    const snap = snapshotsById()[p.provider];
    const info = installById()[p.provider];
    const modelCount = snap?.models.length ?? 0;
    const version = info?.version ?? null;
    if (p.requiresOptIn && !p.enabled) return t("settings.providers.statuses.disabled");
    if (!p.available) return t("settingsProviders.notInstalled");
    if (snap && snap.error) return t("settingsProviders.probeError", { error: snap.error });
    if (!snap || (!snap.available && modelCount === 0)) {
      return version
        ? `${version} · ${t("settingsProviders.catalogNotProbed")}`
        : t("settingsProviders.catalogNotProbed");
    }
    if (version && modelCount > 0) {
      return t("settingsProviders.versionAndModels", { version, count: modelCount });
    }
    if (modelCount > 0) {
      return t("settingsProviders.modelsCount", { count: modelCount });
    }
    return version
      ? `${version} · ${t("settingsProviders.zeroModels")}`
      : t("settingsProviders.zeroModels");
  };

  const listNode = (
    <View testID="settings-providers-section" class="gap-4">
      {() =>
        errorMsg() ? (
          <Alert variant="error" title={errorMsg()!} />
        ) : null
      }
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

        const rawList = providers();
        const hasReal = rawList.some((p) => p.provider !== "mock");
        const visibleList = hasReal
          ? rawList.filter((p) => p.provider !== "mock" || p.available)
          : rawList;
        const sortedList = sortProvidersForDisplay(visibleList);

        return (
          <>
            <SettingsCard testID="provider-list">
              {sortedList.length === 0 ? (
                <View class="p-4">
                  <Text class="text-xs text-muted-foreground">
                    {t("shell.providers.emptyProviders")}
                  </Text>
                </View>
              ) : (
                sortedList.map((p) => {
                  const selected = () => props.selectedProviderId === p.provider;
                  return (
                    <View testID={`provider-row-${p.provider}`}>
                      <View
                        class={`relative flex-row items-center justify-between gap-2 border-b border-border px-4 py-3 ${selected() ? "bg-surface-selected" : "hover:bg-surface-hover"}`}
                      >
                        <Button
                          testID={`provider-row-open-${p.provider}`}
                          variant="ghost"
                          size="sm"
                          class="h-auto min-w-0 flex-1 justify-start rounded-none px-0 py-0 hover:bg-transparent"
                          onPress={() => props.onOpenProvider(p.provider)}
                        >
                          <View class="w-full flex-row items-center gap-3">
                            <ProviderIcon provider={p.provider} size="md" />
                            <View class="min-w-0 flex-1 gap-0.5">
                              <Text class="truncate text-sm font-medium text-foreground">
                                {formatProviderName(p)}
                              </Text>
                              <Text class="truncate text-xs text-muted-foreground">
                                {subtitleFor(p)}
                              </Text>
                            </View>
                          </View>
                        </Button>
                        <View class="shrink-0 flex-row items-center gap-2">
                          {p.installed || p.requiresOptIn ? (
                            <Switch
                              testID={`provider-opt-in-switch-${p.provider}`}
                              checked={p.enabled}
                              disabled={Boolean(busyProviderKey())}
                              accessibilityLabel={`${formatProviderName(p)} enabled`}
                              onChange={({ checked }) =>
                                void handleToggleEnabled(p.provider, checked)
                              }
                            />
                          ) : null}
                          <Icon name="chevron-right" size="sm" tone="muted-foreground" />
                        </View>
                        {() =>
                          selected() ? (
                            <View
                              testID={`provider-row-accent-${p.provider}`}
                              class="absolute top-2 bottom-2 left-0 w-0.5 rounded-r bg-brand-accent"
                            />
                          ) : null
                        }
                      </View>
                    </View>
                  );
                })
              )}
              <SettingsAddRow
                testID="provider-list-add-row"
                label={t("settings.providers.addProvider")}
                disabled={!isHostConnected() || refreshingSnapshot()}
                onPress={() => addSheetOpen.set(true)}
              />
            </SettingsCard>
          </>
        );
      }}
      {props.hostId ? (
        <AddProviderSheet
          hostId={props.hostId}
          open={addSheetOpen()}
          providers={providers()}
          onClose={() => addSheetOpen.set(false)}
          onAdded={(newId) => {
            if (props.hostId) {
              void loadAll(props.hostId).then(() => props.onOpenProvider(newId));
            }
          }}
        />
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
              onPress: () => addSheetOpen.set(true),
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
                  providers={providers()}
                  instances={instances()}
                  snapshotsById={snapshotsById()}
                  installById={installById()}
                  updateCheckById={updateCheckById()}
                  updateOutcomeById={updateOutcomeById()}
                  busyKey={busyProviderKey()}
                  onBack={props.onBack}
                  onToggleEnabled={handleToggleEnabled}
                  onRefreshCatalog={handleRefreshCatalog}
                  onInspectCli={handleInspectCli}
                  onCheckUpdates={handleCheckUpdates}
                  onUpdateCli={handleUpdateCli}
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
