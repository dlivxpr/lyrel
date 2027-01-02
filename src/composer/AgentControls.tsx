import { computed, signal, Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import {
  Badge,
  Button,
  Icon,
  Menu,
  MenuItem,
  Popover,
  ProviderIcon,
  Select,
  Switch,
} from "../ui";
import {
  AgentProfileFormDialog,
  formatThinkingOptionLabel,
} from "./AgentProfileFormDialog";
import { ComposerAddMenu } from "./ComposerAddMenu";
import {
  projectComposerControlPresentation,
  type ComposerResponseDensity,
} from "./composer_density";
import {
  resolveAvailableModes,
  resolveAvailableModels,
  resolveAvailableProviderControls,
  resolveAvailableThinkingOptions,
  resolveModelLabel,
  resolveProviderLabel,
  switchModel,
  switchProvider,
  type DraftOptionSelection,
  type ProviderCatalogSnapshot,
} from "./draft_options";
import { ModelBrowserPopover } from "./ModelBrowserPopover";

function resolveModeIcon(
  modeId: string,
): "bot" | "shield" | "shield-check" | "shield-alert" | "shield-off" {
  const lower = modeId.toLowerCase();
  if (
    lower === "full" ||
    lower.includes("unattended") ||
    lower.includes("bypass") ||
    lower.includes("yolo")
  ) {
    return "shield-off";
  }
  if (lower === "write" || lower.includes("auto")) {
    return "shield-alert";
  }
  if (
    lower.includes("accept") ||
    lower.includes("allow") ||
    lower === "ask" ||
    lower.includes("safe")
  ) {
    return "shield-check";
  }
  if (lower.includes("plan")) {
    return "shield";
  }
  return "bot";
}

function isUnattendedMode(modeId: string): boolean {
  const lower = modeId.toLowerCase();
  return (
    lower === "full" ||
    lower.includes("unattended") ||
    lower.includes("bypass") ||
    lower.includes("yolo")
  );
}

export interface AgentControlsProps {
  /** Authoritative daemon provider catalogs (empty when disconnected/loading). */
  catalogs: readonly ProviderCatalogSnapshot[];
  /** Current draft option selection (owned by Composer / draft store). */
  selection: DraftOptionSelection;
  /** Enables the minimal single-row inline pickers (`[+] [ProviderIcon Model v] [Brain Thinking v]`). */
  compact?: boolean;
  /** 5-level responsive density (`full` -> `condensed` -> `tight` -> `compact` -> `iconOnly`). */
  density?: ComposerResponseDensity;
  /** Whether controls are interactive. */
  disabled?: boolean;
  /** Called whenever user changes provider/model/mode/thinking/options or applies a profile. */
  onChangeSelection: (next: DraftOptionSelection) => void;
  /** Called to refresh the catalog snapshot from daemon. */
  onRefreshCatalogs?: () => void;
  /** Optional handler to attach a local file from the `+` menu. */
  onAttachFile?: () => void;
  /** Optional handler to attach an image file from the `+` menu. */
  onAttachPhoto?: () => void;
  /** Optional handler to attach an issue or PR from the `+` menu. */
  onAttachIssueOrPr?: () => void;
  /** True while a manual snapshot refresh is in flight. */
  refreshing?: boolean;
  /** Optional callback to refresh a single provider catalog on demand (e.g. cold ACP providers). */
  onRefreshProvider?: (providerId: string) => void;
  /** Provider ID currently refreshing on demand. */
  refreshingProvider?: string | null;
  /** Optional status callback (e.g. one-shot profile applied confirmation). */
  onNotice?: (message: string) => void;
  /** Optional registration hook allowing `Mod+/` to toggle the active `ModelBrowserPopover`. */
  registerModelPickerToggle?: (toggle: () => void) => () => void;
  /** Optional stable test identifier. */
  testID?: string;
}

/**
 * Daemon-driven `AgentControls` bar (`Provider` / `Model` / `Mode` / `Thinking` /
 * provider-native `controls` & `options`) plus extracted `ComposerAddMenu` and
 * `AgentProfileFormDialog`.
 */
export function AgentControls(props: AgentControlsProps): JSX.Element {
  const modelPickerOpen = signal(false);
  const optionsOpen = signal(false);
  const profilesDialogOpen = signal(false);
  const hasCatalogs = computed(() => props.catalogs.length > 0);
  const isCompactMode = computed(() => Boolean(props.compact));
  const compactPres = computed(() =>
    projectComposerControlPresentation(props.density ?? "full"),
  );

  const renderPlusMenu = () => (
    <ComposerAddMenu
      disabled={props.disabled}
      onAttachPhoto={props.onAttachPhoto}
      onAttachFile={props.onAttachFile}
      onAttachIssueOrPr={props.onAttachIssueOrPr}
      onNotice={props.onNotice}
    />
  );

  return (
    <View
      testID={props.testID ?? "composer-agent-controls"}
      class="flex-row flex-wrap items-center gap-1.5"
    >
      {() => {
        if (!hasCatalogs()) {
          return (
            <View class="flex-row flex-wrap items-center gap-1">
              {renderPlusMenu()}
              {() => {
                const cats = props.catalogs;
                const sel = props.selection;
                return (
                  <>
                    <Button
                      testID="controls-hydrated-fallback"
                      variant="ghost"
                      size="sm"
                      disabled={props.disabled}
                      onPress={() => props.onRefreshCatalogs?.()}
                      class="h-7 gap-1.5 rounded-md px-2 hover:bg-surface-hover"
                    >
                      <View class="flex-row items-center gap-1.5">
                        {sel.provider ? <ProviderIcon provider={sel.provider} size="sm" /> : null}
                        <Text class="max-w-44 truncate text-xs font-medium text-foreground">
                          {resolveModelLabel(cats, sel.provider, sel.model) ||
                            (sel.provider ? resolveProviderLabel(cats, sel.provider) : "") ||
                            t("composerControls.controlsNoProviders")}
                        </Text>
                        <Icon name="chevron-down" size="xs" tone="muted-foreground" />
                      </View>
                    </Button>

                    {sel.thinking ? (
                      <Button
                        variant="ghost"
                        size="sm"
                        disabled={props.disabled}
                        onPress={() => props.onRefreshCatalogs?.()}
                        class="h-7 gap-1 rounded-md px-2 hover:bg-surface-hover"
                      >
                        <View class="flex-row items-center gap-1">
                          <Icon name="brain" size="sm" tone="muted-foreground" />
                          <Text class="text-xs font-medium text-muted-foreground">
                            {formatThinkingOptionLabel(sel.thinking)}
                          </Text>
                          <Icon name="chevron-down" size="xs" tone="muted-foreground" />
                        </View>
                      </Button>
                    ) : null}
                  </>
                );
              }}
            </View>
          );
        }

        if (isCompactMode()) {
          return (
            <View class="flex-row flex-wrap items-center gap-1">
              {renderPlusMenu()}

              <ModelBrowserPopover
                open={modelPickerOpen()}
                onOpenChange={({ open }) => modelPickerOpen.set(open)}
                catalogs={props.catalogs}
                selection={props.selection}
                disabled={props.disabled}
                showCaret={compactPres().showCarets}
                showLabel={compactPres().showModelLabel}
                onChangeSelection={props.onChangeSelection}
                onOpenProfilesDialog={() => profilesDialogOpen.set(true)}
                onNotice={props.onNotice}
                registerToggle={props.registerModelPickerToggle}
                onRefreshProvider={props.onRefreshProvider}
                refreshingProvider={props.refreshingProvider}
              />

              {() => {
                const cats = props.catalogs;
                const sel = props.selection;
                const modes = resolveAvailableModes(cats, sel.provider);
                const modeItems = modes.map((m) => ({
                  value: m.id,
                  title: m.label,
                }));
                const thinkingOpts = resolveAvailableThinkingOptions(
                  cats,
                  sel.provider,
                  sel.model,
                );
                const thinkingItems = thinkingOpts.map((opt) => ({
                  value: opt.id,
                  title: formatThinkingOptionLabel(opt.label || opt.id),
                }));
                const nativeControls = resolveAvailableProviderControls(cats, sel.provider);
                const activeMode = modes.find((m) => m.id === sel.mode);
                const pres = compactPres();
                const hasFoldableControls =
                  thinkingItems.length > 0 || modeItems.length > 1 || nativeControls.length > 0;

                const renderNativeControlsCompact = () => (
                  <>
                    {nativeControls.map((ctrl) => {
                      if (ctrl.kind === "boolean") {
                        const active = Boolean(sel.options[ctrl.key]);
                        const iconName =
                          ctrl.key.includes("fast") || ctrl.key.includes("speed")
                            ? ("zap" as const)
                            : ctrl.key.includes("plan")
                              ? ("list-todo" as const)
                              : ctrl.key.includes("accept")
                                ? ("shield-check" as const)
                                : ("settings" as const);
                        return (
                          <Button
                            testID={`controls-toggle-${ctrl.key}`}
                            variant="ghost"
                            size="sm"
                            disabled={props.disabled}
                            accessibilityLabel={ctrl.label}
                            class={`size-7 rounded-full px-0 ${
                              active
                                ? "bg-warning/15 hover:bg-warning/20"
                                : "hover:bg-surface-2"
                            }`}
                            onPress={() =>
                              props.onChangeSelection({
                                ...sel,
                                options: {
                                  ...sel.options,
                                  [ctrl.key]: !active,
                                },
                              })
                            }
                          >
                            <Icon
                              name={iconName}
                              size="sm"
                              tone={active ? "warning" : "muted-foreground"}
                            />
                          </Button>
                        );
                      }
                      if (ctrl.options && ctrl.options.length > 0) {
                        return (
                          <Select
                            testID={`controls-native-${ctrl.key}`}
                            variant="ghost"
                            size="sm"
                            presentation="auto"
                            placement="top"
                            align="start"
                            offset={6}
                            cover={false}
                            disabled={props.disabled}
                            value={
                              typeof sel.options[ctrl.key] === "string"
                                ? String(sel.options[ctrl.key])
                                : null
                            }
                            placeholder={ctrl.label}
                            accessibilityLabel={ctrl.label}
                            items={ctrl.options.map((o) => ({ value: o.value, title: o.label }))}
                            onChange={({ value }) =>
                              props.onChangeSelection({
                                ...sel,
                                options: {
                                  ...sel.options,
                                  [ctrl.key]: value,
                                },
                              })
                            }
                          />
                        );
                      }
                      return null;
                    })}
                  </>
                );

                return pres.foldControls ? (
                  hasFoldableControls ? (
                    <Popover
                      testID="controls-folded-popover"
                      placement="top"
                      align="start"
                      trigger={
                        <View
                          testID="controls-folded-trigger"
                          accessibilityLabel={t("agentControls.sheet.title")}
                          class="size-7 items-center justify-center rounded-full hover:bg-surface-2"
                        >
                          <Icon name="sliders-horizontal" size="sm" tone="muted-foreground" />
                        </View>
                      }
                    >
                      <View class="w-60 gap-2.5 p-1">
                        <Text class="text-xs font-semibold text-foreground">
                          {t("agentControls.sheet.title")}
                        </Text>
                        {thinkingItems.length > 0 ? (
                          <View class="gap-1">
                            <Text class="text-xs text-muted-foreground">
                              {t("agentControls.thinking.title")}
                            </Text>
                            <Select
                              testID="controls-thinking-select"
                              size="sm"
                              presentation="auto"
                              disabled={props.disabled}
                              value={sel.thinking}
                              accessibilityLabel={t("composerControls.controlsThinking")}
                              items={thinkingItems}
                              onChange={({ value }) => {
                                if (value === sel.thinking) return;
                                props.onChangeSelection({ ...sel, thinking: value });
                              }}
                            />
                          </View>
                        ) : null}
                        {modeItems.length > 1 ? (
                          <View class="gap-1">
                            <Text class="text-xs text-muted-foreground">
                              {t("agentControls.mode.title")}
                            </Text>
                            <Select
                              testID="controls-mode-select"
                              size="sm"
                              presentation="auto"
                              disabled={props.disabled}
                              value={sel.mode}
                              accessibilityLabel={t("composerControls.controlsMode")}
                              items={modeItems}
                              onChange={({ value }) => {
                                if (!value || value === sel.mode) return;
                                props.onChangeSelection({ ...sel, mode: value });
                              }}
                            />
                          </View>
                        ) : null}
                        {nativeControls.map((ctrl) =>
                          ctrl.kind === "boolean" ? (
                            <Switch
                              testID={`controls-toggle-${ctrl.key}`}
                              size="sm"
                              checked={Boolean(sel.options[ctrl.key])}
                              onChange={({ checked }) =>
                                props.onChangeSelection({
                                  ...sel,
                                  options: { ...sel.options, [ctrl.key]: checked },
                                })
                              }
                            >
                              {ctrl.label}
                            </Switch>
                          ) : ctrl.options && ctrl.options.length > 0 ? (
                            <Select
                              testID={`controls-native-${ctrl.key}`}
                              size="sm"
                              presentation="auto"
                              value={
                                typeof sel.options[ctrl.key] === "string"
                                  ? String(sel.options[ctrl.key])
                                  : null
                              }
                              accessibilityLabel={ctrl.label}
                              items={ctrl.options.map((o) => ({ value: o.value, title: o.label }))}
                              onChange={({ value }) =>
                                props.onChangeSelection({
                                  ...sel,
                                  options: { ...sel.options, [ctrl.key]: value },
                                })
                              }
                            />
                          ) : null,
                        )}
                      </View>
                    </Popover>
                  ) : null
                ) : (
                  <>
                    {thinkingItems.length > 0 ? (
                      pres.showThinkingLabel && pres.showCarets ? (
                        <Select
                          testID="controls-thinking-select"
                          variant="ghost"
                          size="sm"
                          presentation="auto"
                          placement="top"
                          align="start"
                          offset={6}
                          cover={false}
                          disabled={props.disabled}
                          leadingIcon={<Icon name="brain" size="sm" tone="muted-foreground" />}
                          value={sel.thinking}
                          placeholder={t("composerControls.controlsThinking")}
                          accessibilityLabel={t("composerControls.controlsThinking")}
                          items={thinkingItems}
                          onChange={({ value }) => {
                            if (value === sel.thinking) return;
                            props.onChangeSelection({ ...sel, thinking: value });
                          }}
                        />
                      ) : (
                        <Menu
                          testID="controls-thinking-menu"
                          placement="top"
                          align="start"
                          trigger={
                            <View
                              testID="controls-thinking-select"
                              accessibilityLabel={t("agentControls.thinking.selectWithValue", {
                                value:
                                  formatThinkingOptionLabel(sel.thinking ?? "") ||
                                  t("agentControls.thinking.title"),
                              })}
                              class={
                                pres.showThinkingLabel
                                  ? "h-7 flex-row items-center gap-1 rounded-full px-2 hover:bg-surface-2"
                                  : "size-7 items-center justify-center rounded-full hover:bg-surface-2"
                              }
                            >
                              <Icon name="brain" size="sm" tone="muted-foreground" />
                              {pres.showThinkingLabel ? (
                                <Text class="text-xs font-normal text-muted-foreground">
                                  {formatThinkingOptionLabel(sel.thinking ?? "")}
                                </Text>
                              ) : null}
                            </View>
                          }
                        >
                          {thinkingItems.map((opt) => (
                            <MenuItem
                              checked={sel.thinking === opt.value}
                              onSelect={() =>
                                props.onChangeSelection({ ...sel, thinking: opt.value })
                              }
                            >
                              {opt.title}
                            </MenuItem>
                          ))}
                        </Menu>
                      )
                    ) : null}

                    {modeItems.length > 1 ? (
                      pres.showModeLabel && pres.showCarets ? (
                        <Select
                          testID="controls-mode-select"
                          variant="ghost"
                          size="sm"
                          presentation="auto"
                          placement="top"
                          align="start"
                          offset={6}
                          cover={false}
                          disabled={props.disabled}
                          leadingIcon={
                            <Icon
                              name={resolveModeIcon(activeMode?.id ?? sel.mode ?? "")}
                              size="sm"
                              tone={
                                isUnattendedMode(activeMode?.id ?? sel.mode ?? "")
                                  ? "warning"
                                  : "muted-foreground"
                              }
                            />
                          }
                          value={sel.mode}
                          placeholder={t("composerControls.controlsMode")}
                          accessibilityLabel={t("composerControls.controlsMode")}
                          items={modeItems}
                          onChange={({ value }) => {
                            if (!value || value === sel.mode) return;
                            props.onChangeSelection({ ...sel, mode: value });
                          }}
                        />
                      ) : (
                        <Menu
                          testID="controls-mode-menu"
                          placement="top"
                          align="start"
                          trigger={
                            <View
                              testID="controls-mode-select"
                              accessibilityLabel={t("agentControls.mode.selectWithValue", {
                                value:
                                  activeMode?.label ?? sel.mode ?? t("agentControls.mode.title"),
                              })}
                              class={
                                pres.showModeLabel
                                  ? "h-7 flex-row items-center gap-1 rounded-full px-2 hover:bg-surface-2"
                                  : "size-7 items-center justify-center rounded-full hover:bg-surface-2"
                              }
                            >
                              <Icon
                                name={resolveModeIcon(activeMode?.id ?? sel.mode ?? "")}
                                size="sm"
                                tone={
                                  isUnattendedMode(activeMode?.id ?? sel.mode ?? "")
                                    ? "warning"
                                    : "muted-foreground"
                                }
                              />
                              {pres.showModeLabel ? (
                                <Text class="text-xs font-normal text-muted-foreground">
                                  {activeMode?.label ?? sel.mode ?? ""}
                                </Text>
                              ) : null}
                            </View>
                          }
                        >
                          {modeItems.map((opt) => (
                            <MenuItem
                              checked={sel.mode === opt.value}
                              onSelect={() =>
                                props.onChangeSelection({ ...sel, mode: opt.value })
                              }
                            >
                              {opt.title}
                            </MenuItem>
                          ))}
                        </Menu>
                      )
                    ) : null}

                    {nativeControls.length > 0 ? (
                      pres.aggregateFeatures ? (
                        <Popover
                          testID="controls-features-popover"
                          placement="top"
                          align="start"
                          trigger={
                            <View
                              testID="controls-features-btn"
                              accessibilityLabel={t("agentControls.features.open")}
                              class="size-7 items-center justify-center rounded-full hover:bg-surface-2"
                            >
                              <Icon name="sliders-horizontal" size="sm" tone="muted-foreground" />
                            </View>
                          }
                        >
                          <View class="w-56 gap-2 p-1">
                            <Text class="text-xs font-semibold text-foreground">
                              {t("agentControls.features.title")}
                            </Text>
                            {nativeControls.map((ctrl) =>
                              ctrl.kind === "boolean" ? (
                                <Switch
                                  testID={`controls-toggle-${ctrl.key}`}
                                  size="sm"
                                  checked={Boolean(sel.options[ctrl.key])}
                                  onChange={({ checked }) =>
                                    props.onChangeSelection({
                                      ...sel,
                                      options: { ...sel.options, [ctrl.key]: checked },
                                    })
                                  }
                                >
                                  {ctrl.label}
                                </Switch>
                              ) : ctrl.options && ctrl.options.length > 0 ? (
                                <Select
                                  testID={`controls-native-${ctrl.key}`}
                                  size="sm"
                                  presentation="auto"
                                  value={
                                    typeof sel.options[ctrl.key] === "string"
                                      ? String(sel.options[ctrl.key])
                                      : null
                                  }
                                  accessibilityLabel={ctrl.label}
                                  items={ctrl.options.map((o) => ({ value: o.value, title: o.label }))}
                                  onChange={({ value }) =>
                                    props.onChangeSelection({
                                      ...sel,
                                      options: { ...sel.options, [ctrl.key]: value },
                                    })
                                  }
                                />
                              ) : null,
                            )}
                          </View>
                        </Popover>
                      ) : (
                        renderNativeControlsCompact()
                      )
                    ) : null}
                  </>
                );
              }}
            </View>
          );
        }

        const cats = props.catalogs;
        const sel = props.selection;
        const providerItems = cats.map((c) => {
          const base = c.displayName ? `${c.displayName} (${c.provider})` : c.provider;
          return {
            value: c.provider,
            title: c.available ? base : `${base} — ${t("composerControls.controlsUnavailableBadge")}`,
          };
        });
        const activeCat = cats.find((c) => c.provider === sel.provider);
        const models = resolveAvailableModels(cats, sel.provider);
        const modelItems = models.map((m) => ({
          value: m.id,
          title: m.label,
        }));
        const modes = resolveAvailableModes(cats, sel.provider);
        const modeItems = modes.map((m) => ({
          value: m.id,
          title: m.label,
        }));
        const thinkingOpts = resolveAvailableThinkingOptions(
          cats,
          sel.provider,
          sel.model,
        );
        const thinkingItems = thinkingOpts.map((opt) => ({
          value: opt.id,
          title: formatThinkingOptionLabel(opt.label || opt.id),
        }));
        const nativeControls = resolveAvailableProviderControls(cats, sel.provider);

        return (
          <View class="flex-row flex-wrap items-center gap-1.5">
            <Select
              testID="controls-provider-select"
              size="sm"
              presentation="auto"
              placement="top"
              align="start"
              offset={6}
              cover={false}
              disabled={props.disabled}
              value={sel.provider || null}
              placeholder={t("composerControls.controlsProvider")}
              accessibilityLabel={t("composerControls.controlsProvider")}
              items={providerItems}
              onChange={({ value }) => {
                if (!value) return;
                props.onChangeSelection(switchProvider(cats, sel, value));
              }}
            />

            {activeCat?.extends ? (
              <Badge testID="controls-instance-badge" variant="outline" size="sm">
                {t("composerControls.controlsInstanceBadge", { parent: activeCat.extends })}
              </Badge>
            ) : null}

            {activeCat && !activeCat.available ? (
              <Badge testID="controls-unavailable-badge" variant="warning" size="sm">
                {activeCat.error
                  ? t("composerControls.controlsUnavailableReason", {
                      provider: activeCat.provider,
                      reason: activeCat.error,
                    })
                  : t("composerControls.controlsUnavailableBadge")}
              </Badge>
            ) : null}

            {modelItems.length > 0 ? (
              <Select
                testID="controls-model-select"
                size="sm"
                presentation="auto"
                placement="top"
                align="start"
                offset={6}
                cover={false}
                disabled={props.disabled}
                value={sel.model}
                placeholder={t("composerControls.controlsModel")}
                accessibilityLabel={t("composerControls.controlsModel")}
                items={modelItems}
                onChange={({ value }) => {
                  props.onChangeSelection(switchModel(cats, sel, value));
                }}
              />
            ) : null}

            {modeItems.length > 0 ? (
              <Select
                testID="controls-mode-select"
                size="sm"
                presentation="auto"
                placement="top"
                align="start"
                offset={6}
                cover={false}
                disabled={props.disabled}
                value={sel.mode}
                placeholder={t("composerControls.controlsMode")}
                accessibilityLabel={t("composerControls.controlsMode")}
                items={modeItems}
                onChange={({ value }) => {
                  props.onChangeSelection({ ...sel, mode: value });
                }}
              />
            ) : null}

            {thinkingItems.length > 0 ? (
              <Select
                testID="controls-thinking-select"
                size="sm"
                presentation="auto"
                placement="top"
                align="start"
                offset={6}
                cover={false}
                disabled={props.disabled}
                value={sel.thinking}
                placeholder={t("composerControls.controlsThinking")}
                accessibilityLabel={t("composerControls.controlsThinking")}
                items={thinkingItems}
                onChange={({ value }) => {
                  props.onChangeSelection({ ...sel, thinking: value });
                }}
              />
            ) : null}

            {nativeControls.length > 0 ? (
              <Popover
                testID="controls-native-options-popover"
                open={optionsOpen()}
                placement="top"
                align="start"
                onOpenChange={({ open }) => optionsOpen.set(open)}
                trigger={
                  <Button
                    testID="controls-native-options-btn"
                    variant="outline"
                    size="sm"
                    disabled={props.disabled}
                    hasPopup
                    expanded={optionsOpen()}
                  >
                    {t("composerControls.controlsOptionsButton")}
                  </Button>
                }
              >
                <View class="w-60 gap-2.5 p-2">
                  <Text class="text-xs font-semibold text-foreground">
                    {t("composerControls.controlsNativeHeading")}
                  </Text>
                  {nativeControls.map((ctrl) =>
                    ctrl.kind === "boolean" ? (
                      <Switch
                        testID={`controls-native-${ctrl.key}`}
                        size="sm"
                        checked={Boolean(sel.options[ctrl.key])}
                        onChange={({ checked }) => {
                          props.onChangeSelection({
                            ...sel,
                            options: { ...sel.options, [ctrl.key]: checked },
                          });
                        }}
                      >
                        {ctrl.label}
                      </Switch>
                    ) : (
                      <View class="gap-1">
                        <Text class="text-xs text-muted-foreground">{ctrl.label}</Text>
                        <Select
                          testID={`controls-native-${ctrl.key}`}
                          size="sm"
                          presentation="auto"
                          value={
                            typeof sel.options[ctrl.key] === "string"
                              ? String(sel.options[ctrl.key])
                              : null
                          }
                          accessibilityLabel={ctrl.label}
                          items={(ctrl.options ?? []).map((o) => ({
                            value: o.value,
                            title: o.label,
                          }))}
                          onChange={({ value }) => {
                            props.onChangeSelection({
                              ...sel,
                              options: { ...sel.options, [ctrl.key]: value },
                            });
                          }}
                        />
                      </View>
                    ),
                  )}
                </View>
              </Popover>
            ) : null}
            {props.onRefreshCatalogs ? (
              <Button
                testID="controls-refresh-btn"
                variant="ghost"
                size="sm"
                disabled={props.disabled || props.refreshing}
                loading={props.refreshing}
                onPress={() => props.onRefreshCatalogs?.()}
              >
                {props.refreshing
                  ? t("composerControls.controlsRefreshing")
                  : t("composerControls.controlsRefresh")}
              </Button>
            ) : null}
          </View>
        );
      }}

      {!props.compact ? (
        <Button
          testID="controls-profiles-btn"
          variant="ghost"
          size="sm"
          onPress={() => profilesDialogOpen.set(true)}
        >
          <View class="flex-row items-center gap-1">
            <Icon name="sparkles" size="sm" tone="muted-foreground" />
            <Text class="text-xs font-medium text-foreground">
              {t("composerControls.profilesButton")}
            </Text>
          </View>
        </Button>
      ) : null}

      <AgentProfileFormDialog
        open={profilesDialogOpen()}
        catalogs={props.catalogs}
        currentSelection={props.selection}
        onOpenChange={(open) => profilesDialogOpen.set(open)}
        onApplySelection={props.onChangeSelection}
        onNotice={props.onNotice}
      />
    </View>
  );
}
