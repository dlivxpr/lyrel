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
import { parseProviderSnapshots, type ProviderCatalogSnapshot } from "../composer/draft_options";
import {
  AlertDialog,
  Badge,
  Button,
  Field,
  Icon,
  IconButton,
  Input,
  ProviderIcon,
  Select,
  Separator,
  Spinner,
  Surface,
  Switch,
  Textarea,
} from "../ui";
import { hostsMirror } from "./directory_state";
import { ProviderAuthenticationSection } from "./ProviderAuthenticationSection";
import { resolveProviderStatus } from "./provider_auth_projection";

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

/**
 * Sorts providers into persisted order (when provided) or stable canonical order
 * matching Paseo while always keeping the synthetic `mock` test fixture at the bottom (UI-09).
 */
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
  const rank = (id: string): number => {
    const lower = id.toLowerCase();
    if (lower === "mock" || lower === "mock-slow") return 10_000;
    const idx = CANONICAL_PROVIDER_ORDER.indexOf(lower);
    return idx >= 0 ? idx : 1_000;
  };
  return [...list].sort((a, b) => {
    const oa = orderMap.get(a.provider.toLowerCase());
    const ob = orderMap.get(b.provider.toLowerCase());
    if (oa !== undefined && ob !== undefined && oa !== ob) return oa - ob;
    if (oa !== undefined && ob === undefined) return -1;
    if (ob !== undefined && oa === undefined) return 1;
    const ra = rank(a.provider);
    const rb = rank(b.provider);
    if (ra !== rb) return ra - rb;
    return formatProviderName(a).localeCompare(formatProviderName(b));
  });
}

function formatProviderName(p: AvailableProviderDto): string {
  const mapped = PROVIDER_DISPLAY_NAMES[p.provider.toLowerCase()];
  if (mapped) return mapped;
  if (p.label && p.label !== p.provider) return p.label;
  if (p.displayName && p.displayName !== p.provider) return p.displayName;
  return p.provider.charAt(0).toUpperCase() + p.provider.slice(1);
}

export interface ProvidersSettingsSectionProps {
  /** Optional explicit host ID selected in Settings (STD-04). When set and offline, never falls back to another host. */
  hostId?: string | null;
}

/**
 * Settings section managing:
 * - Registered **Providers**, **Provider instances**, and **Custom command providers** (`extends: "acp"`)
 * - Availability / unavailable reasons & manual snapshot refresh (`refreshProvidersSnapshot`)
 * - CLI lifecycle: `inspect`, `checkForUpdates`, `update` (per-provider duplicate-submit guard)
 * - **Provider instances** CRUD (`lyrel.provider_instance.{list,create,update,delete}`)
 */
export function ProvidersSettingsSection(props: ProvidersSettingsSectionProps = {}): JSX.Element {
  const providers = signal<AvailableProviderDto[]>([]);
  const snapshotsById = signal<Record<string, ProviderCatalogSnapshot>>({});
  const instances = signal<ProviderInstanceDto[]>([]);
  const installById = signal<Record<string, ProviderInstallationInfoDto>>({});
  const updateCheckById = signal<Record<string, ProviderUpdateCheckResultDto>>({});
  const updateOutcomeById = signal<Record<string, ProviderUpdateOutcomeDto>>({});
  const busyProviderKey = signal<string | null>(null);
  const loading = signal(false);
  const refreshingSnapshot = signal(false);
  const errorMsg = signal<string | null>(null);
  const noticeMsg = signal<string | null>(null);
  const expandedProviderId = signal<string | null>(null);

  // Instance form state (strictly using `Field` + `Input` / `Textarea` / `Select` / `Switch`).
  const formOpen = signal(false);
  const editingId = signal<string | null>(null);
  const instIdDraft = signal("");
  const instExtendsDraft = signal("");
  const instNameDraft = signal("");
  const instConfigDraft = signal("{}");
  const instCredsDirDraft = signal("");
  const instIsolateDraft = signal(false);
  const instFormError = signal<string | null>(null);
  const instSaving = signal(false);

  const activeHost = () => {
    const hosts = hostsMirror();
    if (props.hostId !== undefined) {
      if (!props.hostId) return null;
      const target = hosts.find((h) => h.hostId === props.hostId);
      return target && target.state === "connected" ? target : null;
    }
    return hosts.find((h) => h.state === "connected") ?? null;
  };

  let loadSeq = 0;
  let disposed = false;

  cleanup(() => {
    disposed = true;
    loadSeq += 1;
  });

  const loadLists = async (expectedSeq?: number, expectedHostId?: string) => {
    const hostId = expectedHostId ?? activeHost()?.hostId;
    if (!hostId) return;
    let api: HostApi | null = null;
    try {
      api = HostRuntime.getApi(hostId);
      const [avail, instList] = await Promise.all([
        api.listAvailableProviders(),
        api.listProviderInstances().catch(() => [] as ProviderInstanceDto[]),
      ]);
      if (disposed || (expectedSeq !== undefined && expectedSeq !== loadSeq)) return;
      if (activeHost()?.hostId !== hostId) return;
      providers.set(avail);
      instances.set(instList);
      if (!instExtendsDraft() && avail.length > 0) {
        const base = avail.find((p) => !p.extends) ?? avail[0];
        instExtendsDraft.set(base.provider);
      }
      // Opportunistically fetch CLI version info for installed real providers (UI-09).
      const inspectTargets = sortProvidersForDisplay(avail)
        .filter(
          (p) =>
            p.provider !== "mock" &&
            p.provider !== "mock-slow" &&
            (p.installed || p.available) &&
            p.hasInstallationHooks &&
            !installById()[p.provider],
        );
      if (inspectTargets.length > 0) {
        void (async () => {
          let inspectApi: HostApi | null = null;
          try {
            inspectApi = HostRuntime.getApi(hostId);
            const results = await Promise.all(
              inspectTargets.map((p) =>
                inspectApi!
                  .inspectProviderInstallation(p.provider)
                  .then((info) => ({ id: p.provider, info }))
                  .catch(() => null),
              ),
            );
            if (disposed || (expectedSeq !== undefined && expectedSeq !== loadSeq)) return;
            if (activeHost()?.hostId !== hostId) return;
            const updates: Record<string, ProviderInstallationInfoDto> = {};
            for (const item of results) {
              if (item) updates[item.id] = item.info;
            }
            if (Object.keys(updates).length > 0) {
              installById.update((prev) => ({ ...prev, ...updates }));
            }
          } catch {
            // Version probe is best-effort metadata; keep row state clean on failure.
          } finally {
            inspectApi?.dispose();
          }
        })();
      }
    } catch (err) {
      if (disposed || (expectedSeq !== undefined && expectedSeq !== loadSeq)) return;
      errorMsg.set(String(err));
    } finally {
      api?.dispose();
    }
  };

  const loadAll = async (hostId: string) => {
    const seq = ++loadSeq;
    loading.set(true);
    errorMsg.set(null);
    try {
      await loadLists(seq, hostId);
    } catch (err) {
      if (disposed || seq !== loadSeq) return;
      errorMsg.set(String(err));
    } finally {
      // Stop blocking on full-page spinner as soon as provider list arrives!
      if (!disposed && seq === loadSeq) {
        loading.set(false);
      }
    }
    if (disposed || seq !== loadSeq || activeHost()?.hostId !== hostId) return;
    // Fetch heavyweight catalog snapshots progressively in the background.
    let api: HostApi | null = null;
    try {
      api = HostRuntime.getApi(hostId);
      const snapRaw = await api.getProvidersSnapshot(null, null, null).catch(() => null);
      if (disposed || seq !== loadSeq || activeHost()?.hostId !== hostId) return;
      if (snapRaw) {
        const parsed = parseProviderSnapshots(snapRaw);
        const map: Record<string, ProviderCatalogSnapshot> = {};
        for (const entry of parsed) {
          map[entry.provider] = entry;
        }
        snapshotsById.set(map);
      }
    } catch {
      // Background snapshot probe failed; keep provider list interactive.
    } finally {
      api?.dispose();
    }
  };

  effect(() => {
    const hostId = activeHost()?.hostId ?? null;
    if (hostId) {
      queueMicrotask(() => {
        if (!disposed) void loadAll(hostId);
      });
    } else {
      loadSeq += 1;
      queueMicrotask(() => {
        if (disposed) return;
        providers.set([]);
        instances.set([]);
        snapshotsById.set({});
        installById.set({});
        updateCheckById.set({});
        updateOutcomeById.set({});
        expandedProviderId.set(null);
        errorMsg.set(null);
        noticeMsg.set(null);
        loading.set(false);
      });
    }
  });

  const handleRefreshProviderCatalog = async (providerId: string) => {
    const host = activeHost();
    const key = `refresh:${providerId}`;
    if (!host || busyProviderKey()) return;
    const targetHostId = host.hostId;
    busyProviderKey.set(key);
    errorMsg.set(null);
    noticeMsg.set(null);
    let api: HostApi | null = null;
    try {
      api = HostRuntime.getApi(targetHostId);
      const snapRaw = await api.refreshProvidersSnapshot(null, [providerId]);
      if (disposed || activeHost()?.hostId !== targetHostId) return;
      const parsed = parseProviderSnapshots(snapRaw);
      snapshotsById.update((prev) => {
        const next = { ...prev };
        for (const entry of parsed) {
          next[entry.provider] = entry;
        }
        return next;
      });
      const avail = await api.listAvailableProviders();
      if (disposed || activeHost()?.hostId !== targetHostId) return;
      providers.set(avail);
      noticeMsg.set(t("shell.providers.snapshotRefreshed"));
    } catch (err) {
      if (!disposed && activeHost()?.hostId === targetHostId) {
        errorMsg.set(String(err));
      }
    } finally {
      api?.dispose();
      if (!disposed) busyProviderKey.set(null);
    }
  };

  const handleToggleProviderEnabled = async (providerId: string, nextEnabled: boolean) => {
    const host = activeHost();
    const key = `toggle:${providerId}`;
    if (!host || busyProviderKey()) return;
    const targetHostId = host.hostId;
    busyProviderKey.set(key);
    errorMsg.set(null);
    noticeMsg.set(null);
    let api: HostApi | null = null;
    try {
      api = HostRuntime.getApi(targetHostId);
      await api.setProviderEnabled(providerId, nextEnabled);
      if (disposed || activeHost()?.hostId !== targetHostId) return;
      const avail = await api.listAvailableProviders();
      if (disposed || activeHost()?.hostId !== targetHostId) return;
      providers.set(avail);
      if (nextEnabled) {
        const snapRaw = await api.refreshProvidersSnapshot(null, [providerId]);
        if (disposed || activeHost()?.hostId !== targetHostId) return;
        const parsed = parseProviderSnapshots(snapRaw);
        snapshotsById.update((prev) => {
          const next = { ...prev };
          for (const entry of parsed) {
            next[entry.provider] = entry;
          }
          return next;
        });
      }
      noticeMsg.set(t("shell.providers.snapshotRefreshed"));
    } catch (err) {
      if (!disposed && activeHost()?.hostId === targetHostId) {
        errorMsg.set(String(err));
      }
    } finally {
      api?.dispose();
      if (!disposed) busyProviderKey.set(null);
    }
  };

  const handleRefreshSnapshot = async () => {
    const host = activeHost();
    if (!host || refreshingSnapshot()) return;
    refreshingSnapshot.set(true);
    errorMsg.set(null);
    noticeMsg.set(null);
    let api: HostApi | null = null;
    try {
      api = HostRuntime.getApi(host.hostId);
      const snapRaw = await api.refreshProvidersSnapshot(null, null);
      const parsed = parseProviderSnapshots(snapRaw);
      const map: Record<string, ProviderCatalogSnapshot> = {};
      for (const entry of parsed) {
        map[entry.provider] = entry;
      }
      snapshotsById.set(map);
      const avail = await api.listAvailableProviders();
      providers.set(avail);
      noticeMsg.set(t("shell.providers.snapshotRefreshed"));
    } catch (err) {
      errorMsg.set(String(err));
    } finally {
      api?.dispose();
      refreshingSnapshot.set(false);
    }
  };

  const handleInspectCli = async (providerId: string) => {
    const host = activeHost();
    const key = `inspect:${providerId}`;
    if (!host || busyProviderKey()) return;
    busyProviderKey.set(key);
    errorMsg.set(null);
    let api: HostApi | null = null;
    try {
      api = HostRuntime.getApi(host.hostId);
      const info = await api.inspectProviderInstallation(providerId, true);
      installById.update((prev) => ({ ...prev, [providerId]: info }));
    } catch (err) {
      errorMsg.set(String(err));
    } finally {
      api?.dispose();
      busyProviderKey.set(null);
    }
  };

  const handleCheckUpdates = async (providerId: string) => {
    const host = activeHost();
    const key = `check:${providerId}`;
    if (!host || busyProviderKey()) return;
    busyProviderKey.set(key);
    errorMsg.set(null);
    let api: HostApi | null = null;
    try {
      api = HostRuntime.getApi(host.hostId);
      const res = await api.checkProviderUpdates(providerId, true);
      updateCheckById.update((prev) => ({ ...prev, [providerId]: res }));
    } catch (err) {
      errorMsg.set(String(err));
    } finally {
      api?.dispose();
      busyProviderKey.set(null);
    }
  };

  const handleUpdateCli = async (providerId: string) => {
    const host = activeHost();
    const key = `update:${providerId}`;
    if (!host || busyProviderKey()) return;
    busyProviderKey.set(key);
    errorMsg.set(null);
    noticeMsg.set(null);
    let api: HostApi | null = null;
    try {
      api = HostRuntime.getApi(host.hostId);
      const out = await api.updateProviderInstallation(providerId);
      updateOutcomeById.update((prev) => ({ ...prev, [providerId]: out }));
      if (out.success) {
        noticeMsg.set(
          t("shell.providers.cliUpdateSucceeded", { code: out.exitCode ?? 0 }),
        );
      } else {
        errorMsg.set(
          t("shell.providers.cliUpdateFailed", {
            error: out.error ?? `exit ${out.exitCode ?? "unknown"}`,
          }),
        );
      }
    } catch (err) {
      errorMsg.set(String(err));
    } finally {
      api?.dispose();
      busyProviderKey.set(null);
    }
  };

  const startCreateInstance = () => {
    editingId.set(null);
    instIdDraft.set("");
    const base = providers().find((p) => !p.extends) ?? providers()[0];
    instExtendsDraft.set(base?.provider ?? "");
    instNameDraft.set("");
    instConfigDraft.set("{}");
    instCredsDirDraft.set("");
    instIsolateDraft.set(false);
    instFormError.set(null);
    formOpen.set(true);
  };

  const startEditInstance = (inst: ProviderInstanceDto) => {
    editingId.set(inst.instanceId);
    instIdDraft.set(inst.instanceId);
    instExtendsDraft.set(inst.extends);
    instNameDraft.set(inst.displayName);
    instConfigDraft.set(inst.configJson || "{}");
    instCredsDirDraft.set(inst.credentialsDir ?? "");
    instIsolateDraft.set(inst.ownsDirectory);
    instFormError.set(null);
    formOpen.set(true);
  };

  const handleSaveInstance = async () => {
    const host = activeHost();
    if (!host || instSaving()) return;
    const isEdit = editingId() !== null;
    const id = instIdDraft().trim();
    const extendsParent = instExtendsDraft().trim();
    if (!isEdit && (!id || !extendsParent)) {
      instFormError.set(t("shell.providers.instanceRequiredError"));
      return;
    }

    const configRaw = instConfigDraft().trim() || "{}";
    try {
      const parsed = JSON.parse(configRaw);
      if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) {
        instFormError.set(t("shell.providers.instanceInvalidJson"));
        return;
      }
    } catch {
      instFormError.set(t("shell.providers.instanceInvalidJson"));
      return;
    }

    instSaving.set(true);
    instFormError.set(null);
    errorMsg.set(null);
    noticeMsg.set(null);
    let api: HostApi | null = null;
    try {
      api = HostRuntime.getApi(host.hostId);
      const displayName = instNameDraft().trim() || id;
      const credsDir = instCredsDirDraft().trim() || undefined;
      if (isEdit) {
        const targetId = editingId()!;
        await api.updateProviderInstance(targetId, {
          displayName,
          configJson: configRaw,
          credentialsDir: credsDir,
          clearCredentialsDir: !credsDir && !instIsolateDraft(),
          isolateCredentials: instIsolateDraft(),
        });
        noticeMsg.set(t("shell.providers.instanceUpdated", { id: targetId }));
      } else {
        await api.createProviderInstance({
          instanceId: id,
          extends: extendsParent,
          displayName,
          configJson: configRaw,
          credentialsDir: credsDir,
          isolateCredentials: instIsolateDraft(),
        });
        noticeMsg.set(t("shell.providers.instanceCreated", { id }));
      }
      formOpen.set(false);
      editingId.set(null);
      await loadLists();
    } catch (err) {
      instFormError.set(String(err));
    } finally {
      api?.dispose();
      instSaving.set(false);
    }
  };

  const handleDeleteInstance = async (inst: ProviderInstanceDto) => {
    const host = activeHost();
    if (!host || instSaving()) return;
    const confirm = await AlertDialog.show({
      title: t("shell.providers.deleteConfirmTitle"),
      description: t("shell.providers.deleteConfirmBody", {
        name: inst.displayName,
        id: inst.instanceId,
      }),
      actions: [
        { id: "cancel", label: t("shell.archive.cancel"), role: "cancel" },
        { id: "delete", label: t("shell.providers.deleteConfirmAction"), role: "destructive" },
      ],
    });
    if (confirm.action !== "delete") return;

    instSaving.set(true);
    errorMsg.set(null);
    noticeMsg.set(null);
    let api: HostApi | null = null;
    try {
      api = HostRuntime.getApi(host.hostId);
      await api.deleteProviderInstance(inst.instanceId);
      noticeMsg.set(t("shell.providers.instanceDeleted", { id: inst.instanceId }));
      await loadLists();
    } catch (err) {
      errorMsg.set(String(err));
    } finally {
      api?.dispose();
      instSaving.set(false);
    }
  };

  const baseProviderOptions = () =>
    providers()
      .filter((p) => !p.extends || p.extends === "acp")
      .map((p) => ({
        value: p.provider,
        title: p.displayName ? `${p.displayName} (${p.provider})` : p.provider,
      }));

  return (
    <View testID="settings-providers-section" class="gap-4">
      <View class="flex-row items-center justify-between gap-2 px-1">
        <Text role="header" class="text-xs font-medium text-muted-foreground">
          {t("settingsNav.providers")}
        </Text>
        <View class="flex-row items-center gap-1.5">
          <IconButton
            testID="settings-providers-refresh-btn"
            icon="rotate-cw"
            size="sm"
            variant="ghost"
            disabled={!activeHost() || refreshingSnapshot()}
            accessibilityLabel={t("shell.providers.refreshSnapshot")}
            onPress={() => void handleRefreshSnapshot()}
          />
          <Button
            testID="provider-instance-new-btn"
            variant="ghost"
            size="sm"
            disabled={providers().length === 0 || instSaving()}
            onPress={startCreateInstance}
          >
            <View class="flex-row items-center gap-1">
              <Icon name="plus" size="sm" tone="muted-foreground" />
              <Text class="text-xs font-medium text-muted-foreground">
                {t("settingsProviders.addProvider")}
              </Text>
            </View>
          </Button>
        </View>
      </View>

      {() =>
        errorMsg() ? (
          <View
            testID="settings-providers-error"
            class="rounded-lg bg-destructive/10 px-3 py-2"
          >
            <Text class="text-xs text-destructive">{errorMsg()}</Text>
          </View>
        ) : null
      }

      {() =>
        noticeMsg() ? (
          <View
            testID="settings-providers-notice"
            class="rounded-lg bg-success/10 px-3 py-2"
          >
            <Text class="text-xs text-foreground">{noticeMsg()}</Text>
          </View>
        ) : null
      }

      {() => {
        if (!activeHost()) {
          return (
            <View class="rounded-xl border border-border bg-card p-4">
              <Text class="text-xs text-muted-foreground">
                {t("shell.providers.noConnectedHost")}
              </Text>
            </View>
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
        const hasReal = rawList.some(
          (p) => p.provider !== "mock" && p.provider !== "mock-slow",
        );
        const visibleList = hasReal
          ? rawList.filter(
              (p) => p.provider !== "mock-slow" && (p.provider !== "mock" || p.available),
            )
          : rawList;
        // Sort providers into stable canonical order with `mock` fixture always last (UI-09).
        const sortedList = sortProvidersForDisplay(visibleList);

        return (
          <View class="gap-5">
            {/* Unified Paseo-style rounded card list (`06-settings-providers.png`) */}
            <View class="overflow-hidden rounded-xl border border-border bg-card">
              {sortedList.length === 0 ? (
                <View class="p-4">
                  <Text class="text-xs text-muted-foreground">
                    {t("shell.providers.emptyProviders")}
                  </Text>
                </View>
              ) : (
                sortedList.map((p, idx) => {
                  const snap = () => snapshotsById()[p.provider];
                  const install = () => installById()[p.provider];
                  const check = () => updateCheckById()[p.provider];
                  const outcome = () => updateOutcomeById()[p.provider];
                  const isExpanded = () => expandedProviderId() === p.provider;
                  const isBusy = (action: string) =>
                    busyProviderKey() === `${action}:${p.provider}`;

                  const subtitleText = () => {
                    const s = snap();
                    const info = install();
                    const status = resolveProviderStatus({
                      entry: p,
                      snapshot: s,
                      installInfo: info,
                      updateCheck: check(),
                      updateOutcome: outcome(),
                      checking: isBusy("refresh") || isBusy("inspect"),
                      updating: isBusy("update"),
                    });
                    const modelCount = status.modelCount;
                    const version = status.version;
                    if (status.kind === "disabled") {
                      return p.requiresOptIn
                        ? t("settingsProviders.disabledOptIn")
                        : t("settings.providers.statuses.disabled");
                    }
                    if (status.kind === "notInstalled") {
                      return t("settingsProviders.notInstalled");
                    }
                    if (status.kind === "requiresSetup") {
                      return t("settings.providers.statuses.requiresSetup");
                    }
                    if (status.kind === "error") {
                      return status.errorMessage
                        ? t("settingsProviders.probeError", { error: status.errorMessage })
                        : t("settings.providers.statuses.unavailable");
                    }
                    if (!s || (!s.available && modelCount === 0)) {
                      return version
                        ? `${version} · ${t("settingsProviders.catalogNotProbed")}`
                        : t("settingsProviders.catalogNotProbed");
                    }
                    if (version && modelCount > 0) {
                      return t("settingsProviders.versionAndModels", {
                        version,
                        count: modelCount,
                      });
                    }
                    if (modelCount > 0) {
                      return t("settingsProviders.modelsCount", {
                        count: modelCount,
                      });
                    }
                    return version
                      ? `${version} · ${t("settingsProviders.zeroModels")}`
                      : t("settingsProviders.zeroModels");
                  };

                  return (
                    <View testID={`provider-row-${p.provider}`}>
                      <Button
                        variant="ghost"
                        size="sm"
                        class="h-auto w-full justify-between rounded-none px-4 py-3 hover:bg-accent/40"
                        onPress={() =>
                          expandedProviderId.set(isExpanded() ? null : p.provider)
                        }
                      >
                        <View class="flex-1 flex-row items-center justify-between gap-3">
                          <View class="min-w-0 flex-1 flex-row items-center gap-3">
                            <ProviderIcon provider={p.provider} size="md" />
                            <View class="min-w-0 flex-1 gap-0.5">
                              <Text class="text-sm font-medium text-foreground">
                                {formatProviderName(p)}
                              </Text>
                              <Text class="text-xs text-muted-foreground">
                                {subtitleText()}
                              </Text>
                            </View>
                          </View>

                          <View class="shrink-0 flex-row items-center gap-2">
                            {p.installed || p.requiresOptIn ? (
                              <Switch
                                testID={`provider-opt-in-switch-${p.provider}`}
                                checked={p.enabled}
                                disabled={Boolean(busyProviderKey())}
                                accessibilityLabel={`${formatProviderName(p)} enabled`}
                                onChange={({ checked }) =>
                                  void handleToggleProviderEnabled(p.provider, checked)
                                }
                              />
                            ) : null}
                            {p.available ? (
                              <View class="size-2 rounded-full bg-status-dot-success" />
                            ) : null}
                            <Icon
                              name={isExpanded() ? "chevron-down" : "chevron-right"}
                              size="sm"
                              tone="muted-foreground"
                            />
                          </View>
                        </View>
                      </Button>

                      {() => {
                        if (!isExpanded()) return null;
                        const s = snap();
                        const info = install();
                        const chk = check();
                        const out = outcome();
                        return (
                          <View class="gap-2 border-t border-border/60 bg-surface-1 px-4 py-3">
                            <ProviderAuthenticationSection
                              hostId={activeHost()?.hostId ?? null}
                              providerId={p.provider}
                            />
                            {s && !s.available && s.error ? (
                              <Text
                                testID={`provider-error-${p.provider}`}
                                class="text-xs text-destructive"
                              >
                                {s.error}
                              </Text>
                            ) : null}

                            {p.enabled && p.available ? (
                              <Button
                                testID={`provider-refresh-catalog-${p.provider}`}
                                variant="outline"
                                size="sm"
                                disabled={Boolean(busyProviderKey())}
                                loading={isBusy("refresh")}
                                onPress={() => void handleRefreshProviderCatalog(p.provider)}
                              >
                                {t("settingsProviders.refreshCatalog")}
                              </Button>
                            ) : null}

                            {p.hasInstallationHooks ? (
                              <View class="flex-row flex-wrap items-center gap-1.5">
                                <Button
                                  testID={`provider-inspect-${p.provider}`}
                                  variant="outline"
                                  size="sm"
                                  disabled={Boolean(busyProviderKey())}
                                  loading={isBusy("inspect")}
                                  onPress={() => void handleInspectCli(p.provider)}
                                >
                                  {t("shell.providers.inspectCli")}
                                </Button>
                                <Button
                                  testID={`provider-check-updates-${p.provider}`}
                                  variant="outline"
                                  size="sm"
                                  disabled={Boolean(busyProviderKey())}
                                  loading={isBusy("check")}
                                  onPress={() => void handleCheckUpdates(p.provider)}
                                >
                                  {t("shell.providers.checkUpdates")}
                                </Button>
                                <Button
                                  testID={`provider-update-${p.provider}`}
                                  variant="secondary"
                                  size="sm"
                                  disabled={Boolean(busyProviderKey())}
                                  loading={isBusy("update")}
                                  onPress={() => void handleUpdateCli(p.provider)}
                                >
                                  {t("shell.providers.updateCli")}
                                </Button>
                              </View>
                            ) : null}

                            {info ? (
                              <Text
                                testID={`provider-install-info-${p.provider}`}
                                class="font-mono text-xs text-muted-foreground"
                              >
                                {info.installed
                                  ? t("shell.providers.cliInstalled", {
                                      version: info.version ?? "unknown",
                                    })
                                  : t("shell.providers.cliNotInstalled")}
                              </Text>
                            ) : null}
                            {chk ? (
                              <Text
                                testID={`provider-update-check-${p.provider}`}
                                class="font-mono text-xs text-muted-foreground"
                              >
                                {chk.updateAvailable
                                  ? t("shell.providers.cliUpdateAvailable", {
                                      latest: chk.latestVersion ?? "unknown",
                                    })
                                  : t("shell.providers.cliUpToDate", {
                                      version: chk.currentVersion ?? "—",
                                    })}
                              </Text>
                            ) : null}
                            {out ? (
                              <View class="gap-0.5">
                                {out.output ? (
                                  <Text
                                    testID={`provider-update-output-${p.provider}`}
                                    class="font-mono text-xs text-muted-foreground"
                                  >
                                    {out.output}
                                  </Text>
                                ) : null}
                                {out.truncated ? (
                                  <Text class="text-xs text-warning">
                                    {t("shell.providers.cliOutputTruncated")}
                                  </Text>
                                ) : null}
                              </View>
                            ) : null}
                          </View>
                        );
                      }}

                      {idx < sortedList.length - 1 ? <Separator /> : null}
                    </View>
                  );
                })
              )}
            </View>

            {/* Provider instances CRUD (only shown when form open or instances exist) */}
            {() => {
              if (!formOpen() && instances().length === 0) return null;
              return (
                <View class="gap-2">
                  <Text class="px-1 text-xs font-medium text-muted-foreground">
                    {t("shell.providers.instancesHeading")}
                  </Text>

              {() =>
                formOpen() ? (
                  <Surface
                    testID="provider-instance-form"
                    variant="muted"
                    class="gap-2.5 border border-border p-3"
                  >
                    <Field
                      label={t("shell.providers.instanceIdLabel")}
                      required
                      error={instFormError() ?? undefined}
                    >
                      <Input
                        testID="provider-instance-id-input"
                        size="sm"
                        disabled={editingId() !== null}
                        value={instIdDraft()}
                        placeholder={t("shell.providers.instanceIdPlaceholder")}
                        accessibilityLabel={t("shell.providers.instanceIdLabel")}
                        onChange={({ value }) => {
                          instIdDraft.set(value);
                          if (instFormError()) instFormError.set(null);
                        }}
                      />
                    </Field>

                    <Field label={t("shell.providers.instanceExtendsLabel")} required>
                      <Select
                        testID="provider-instance-extends-select"
                        size="sm"
                        presentation="auto"
                        disabled={editingId() !== null}
                        value={instExtendsDraft() || null}
                        accessibilityLabel={t("shell.providers.instanceExtendsLabel")}
                        items={baseProviderOptions()}
                        onChange={({ value }) => {
                          if (value) instExtendsDraft.set(value);
                        }}
                      />
                    </Field>

                    <Field label={t("shell.providers.instanceDisplayNameLabel")}>
                      <Input
                        testID="provider-instance-name-input"
                        size="sm"
                        value={instNameDraft()}
                        placeholder={t("shell.providers.instanceDisplayNamePlaceholder")}
                        accessibilityLabel={t("shell.providers.instanceDisplayNameLabel")}
                        onChange={({ value }) => instNameDraft.set(value)}
                      />
                    </Field>

                    <Field label={t("shell.providers.instanceConfigLabel")}>
                      <Textarea
                        testID="provider-instance-config-input"
                        size="sm"
                        value={instConfigDraft()}
                        placeholder={t("shell.providers.instanceConfigPlaceholder")}
                        accessibilityLabel={t("shell.providers.instanceConfigLabel")}
                        onChange={({ value }) => {
                          instConfigDraft.set(value);
                          if (instFormError()) instFormError.set(null);
                        }}
                      />
                    </Field>

                    <Field label={t("shell.providers.instanceCredsDirLabel")}>
                      <Input
                        testID="provider-instance-creds-input"
                        size="sm"
                        value={instCredsDirDraft()}
                        placeholder={t("shell.providers.instanceCredsDirPlaceholder")}
                        accessibilityLabel={t("shell.providers.instanceCredsDirLabel")}
                        onChange={({ value }) => instCredsDirDraft.set(value)}
                      />
                    </Field>

                    <Switch
                      testID="provider-instance-isolate-switch"
                      size="sm"
                      checked={instIsolateDraft()}
                      onChange={({ checked }) => instIsolateDraft.set(checked)}
                    >
                      {t("shell.providers.instanceIsolateCreds")}
                    </Switch>

                    <View class="flex-row justify-end gap-2">
                      <Button
                        testID="provider-instance-cancel-btn"
                        variant="outline"
                        size="sm"
                        onPress={() => {
                          formOpen.set(false);
                          editingId.set(null);
                          instFormError.set(null);
                        }}
                      >
                        {t("shell.providers.instanceCancel")}
                      </Button>
                      <Button
                        testID="provider-instance-save-btn"
                        variant="primary"
                        size="sm"
                        disabled={instSaving()}
                        loading={instSaving()}
                        onPress={() => void handleSaveInstance()}
                      >
                        {t("shell.providers.instanceSave")}
                      </Button>
                    </View>
                  </Surface>
                ) : null
              }

              {() => {
                const instList = instances();
                if (instList.length === 0) {
                  return (
                    <Text
                      testID="provider-instances-empty"
                      class="text-xs text-muted-foreground"
                    >
                      {t("shell.providers.emptyInstances")}
                    </Text>
                  );
                }
                return instList.map((inst) => (
                  <Surface
                    testID={`provider-instance-row-${inst.instanceId}`}
                    variant="card"
                    class="flex-row flex-wrap items-center justify-between gap-2 border border-border p-2.5"
                  >
                    <View class="min-w-0 flex-1 gap-0.5">
                      <View class="flex-row flex-wrap items-center gap-1.5">
                        <Text class="text-xs font-semibold text-foreground">
                          {inst.displayName}
                        </Text>
                        <Text class="font-mono text-xs text-muted-foreground">
                          {inst.instanceId}
                        </Text>
                        <Badge variant="outline" size="sm">
                          {t("shell.providers.instanceBadge", { parent: inst.extends })}
                        </Badge>
                        {inst.credentialsDir ? (
                          <Badge variant="secondary" size="sm">
                            {inst.ownsDirectory
                              ? t("shell.providers.instanceCredsOwned")
                              : t("shell.providers.instanceCredsExternal")}
                          </Badge>
                        ) : null}
                      </View>
                      {inst.credentialsDir ? (
                        <Text class="font-mono text-xs text-muted-foreground">
                          {inst.credentialsDir}
                        </Text>
                      ) : null}
                    </View>
                    <View class="flex-row items-center gap-1.5">
                      <Button
                        testID={`provider-instance-edit-${inst.instanceId}`}
                        variant="outline"
                        size="sm"
                        disabled={instSaving()}
                        onPress={() => startEditInstance(inst)}
                      >
                        {t("shell.providers.editInstance")}
                      </Button>
                      <Button
                        testID={`provider-instance-delete-${inst.instanceId}`}
                        variant="destructive"
                        size="sm"
                        disabled={instSaving()}
                        onPress={() => void handleDeleteInstance(inst)}
                      >
                        {t("shell.providers.deleteInstance")}
                      </Button>
                    </View>
                  </Surface>
                ));
              }}
                </View>
              );
            }}
          </View>
        );
      }}
    </View>
  );
}
