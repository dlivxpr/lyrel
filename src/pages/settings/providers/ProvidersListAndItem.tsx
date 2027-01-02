import { cleanup, computed, effect, signal, Text, View, type JSX } from "nsh";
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
import { parseProviderSnapshots, type ProviderCatalogSnapshot } from "../../../composer/draft_options";
import {
  moveProviderIdInOrder,
  parseProviderPreferencesDto,
  resolveProviderStatus,
  type ParsedProviderPreferences,
} from "../../../providers/auth_status_projection";
import { hostsMirror } from "../../../store/workspace_catalog_store";
import {
  Alert,
  AlertDialog,
  Badge,
  Button,
  Icon,
  Menu,
  MenuItem,
  MenuSeparator,
  ProviderIcon,
  SettingsAddRow,
  SettingsCard,
  SettingsListAndItem,
  Spinner,
  Switch,
} from "../../../ui";
import { AddProviderSheet } from "./AddProviderSheet";
import {
  formatProviderName,
  iconProviderFor,
  rowHintFor,
  sortProvidersForDisplay,
} from "./provider_display";
import { ProviderDetailPage } from "./ProviderDetailPage";
import { DiagnosticSheet } from "./ProviderDiagnosticSheet";

export interface ProvidersListAndItemProps {
  readonly hostId: string | null;
  readonly selectedProviderId: string | null;
  readonly onOpenProvider: (providerId: string) => void;
  readonly onBack: () => void;
}

/** 3-column-ready Providers master-detail list (`SettingsListAndItem`). */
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
    currentList: readonly AvailableProviderDto[],
    providerId: string,
    direction: "up" | "down",
  ) => {
    if (!props.hostId || busyProviderKey()) return;
    const ids = currentList.map((p) => p.provider);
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
