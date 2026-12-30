import { locale, Scroll, signal, Storage, Text, View, windowSize, type JSX } from "nsh";
import { setLocale, t } from "nsh/i18n";
import { DesktopDaemon, HostRuntime } from "lyrel-native";
import { COMMAND_IDS, commandBus } from "../actions";
import { AboutSettingsSection } from "../about";
import { BrowserDataSettingsSection } from "../browser";
import { lastNonSettingsRoute } from "../components/AppShell";
import { ShortcutList } from "../components/KeyboardShortcutsDialog";
import {
  hostsMirror,
  projectsMirror,
  refreshDirectoryMirror,
} from "../components/directory_state";
import {
  AgentProfilesSettingsSection,
  TerminalsSettingsSection,
  ToolsSettingsSection,
} from "../components/HostSettingsSections";
import { ProvidersSettingsSection } from "../components/ProvidersSettingsSection";
import { ArchivedWorkspacesDialog } from "../components/WorkspaceArchiveFlow";
import { DevicesGovernanceSection } from "../devices";
import { ConnectedHostsPanel } from "../hosts";
import { ExternalMcpSettingsSection } from "../mcp-server";
import { NotificationsSettingsSection } from "../notifications";
import { reopenOnboarding } from "../onboarding";
import { PluginsSettingsSection } from "../plugins/ui";
import { currentRoute, navigate } from "../router";
import { localDaemonBootstrapPhase, localDaemonHome } from "../runtime/localDaemonBootstrap";
import {
  autoExpandReasoning,
  chatDisplay,
  chatOutlineEnabled,
  codeFontFamily,
  codeFontSize,
  contentFontSize,
  contentWidthPreset,
  defaultSendBehavior,
  sendShortcut,
  setAutoExpandReasoning,
  setChatDisplay,
  setChatOutlineEnabled,
  setCodeFontFamily,
  setCodeFontSize,
  setContentFontSize,
  setContentWidthPreset,
  setDefaultSendBehavior,
  setSendShortcut,
  setShowHostBadges,
  setSidebarSortMode,
  setSyntaxTheme,
  setTerminalScrollback,
  setThemePreset,
  setUiFontFamily,
  setUiFontSize,
  setVimKeybindings,
  showHostBadges,
  sidebarSortMode,
  SYNTAX_THEME_OPTIONS,
  syntaxTheme,
  terminalScrollback,
  themePreset,
  uiFontFamily,
  uiFontSize,
  vimKeybindings,
  type ChatDisplayMode,
  type ContentWidthPreset,
  type SendBehavior,
  type SendShortcut,
  type SyntaxThemeId,
} from "../store";
import {
  AlertDialog,
  Button,
  Field,
  Icon,
  Input,
  PASEO_THEME_OPTIONS,
  SegmentedControl,
  Select,
  Separator,
  StatusPill,
  Switch,
  WindowDragBar,
} from "../ui";
import { UsageSettingsSection } from "../usage";
import { SpeechSettingsSection } from "../voice";
import {
  normalizeSettingsSection,
  projectSettingsResponsive,
  SETTINGS_NAV_GROUPS,
  type SettingsSectionId,
} from "./settings_projection";

const DEVICE_SECTIONS = SETTINGS_NAV_GROUPS[0].items;
const HOST_SECTIONS = SETTINGS_NAV_GROUPS[1].items;

function SettingsGroupCard(props: {
  title?: string;
  children?: JSX.Element;
}): JSX.Element {
  return (
    <View class="gap-2">
      {props.title ? (
        <Text role="header" class="text-xs font-medium text-muted-foreground">
          {props.title}
        </Text>
      ) : null}
      <View class="rounded-xl border border-border bg-surface-1">
        {props.children}
      </View>
    </View>
  );
}

function SettingsRowItem(props: {
  title: string;
  description?: string;
  control: JSX.Element;
  divider?: boolean;
}): JSX.Element {
  return (
    <View>
      <View class="flex-row items-center justify-between gap-4 px-4 py-3.5">
        <View class="min-w-0 flex-1 gap-0.5">
          <Text class="text-sm font-medium text-foreground">{props.title}</Text>
          {props.description ? (
            <Text class="text-xs text-muted-foreground">{props.description}</Text>
          ) : null}
        </View>
        <View class="shrink-0">{props.control}</View>
      </View>
      {props.divider ? <Separator /> : null}
    </View>
  );
}

/**
 * Paseo-aligned full-window 2-column Settings screen (`04-settings.png`,
 * `05-settings-appearance.png`, `06-settings-providers.png`):
 * - Left Settings Navigation Sidebar (`← 返回`, `此设备` + `主机` sections with host switcher)
 * - Right centered scrollable Settings cards (`max-w-[700px]`)
 */
export function SettingsPage(): JSX.Element {
  const hostLabel = signal("Local Daemon");
  const hostUrl = signal("ws://127.0.0.1:6789/ws");
  const hostError = signal<string | null>(null);
  const busy = signal(false);
  const archivedOpen = signal(false);
  const selectedHostId = signal<string>("");
  const pluginAutoRun = signal(false);
  void Storage.getItem("lyrel.plugins.bypassPrompts.v1")
    .then((v) => {
      if (v === "true") pluginAutoRun.set(true);
    })
    .catch(() => {});
  const scrollbackDraft = signal(String(terminalScrollback()));
  const daemonLogs = signal<string[]>([]);
  const mobileDetail = signal(false);
  const uiFontDraft = signal(String(uiFontSize()));
  const contentFontDraft = signal(String(contentFontSize()));
  const codeFontDraft = signal(String(codeFontSize()));

  const commitFontDraft = (
    draft: { (): string; set: (v: string) => void },
    min: number,
    max: number,
    current: () => number,
    setter: (px: number) => void,
  ) => {
    const raw = draft().trim();
    const n = Number(raw);
    if (raw.length > 0 && Number.isFinite(n)) {
      setter(Math.max(min, Math.min(max, Math.round(n))));
    }
    draft.set(String(current()));
  };

  const SYNTAX_PREVIEW_PALETTES: Record<
    SyntaxThemeId,
    { bg: string; keyword: string; ident: string; literal: string; punct: string }
  > = {
    github: { bg: "#ffffff", keyword: "#cf222e", ident: "#0550ae", literal: "#0a3069", punct: "#24292f" },
    catppuccin: { bg: "#1e1e2e", keyword: "#cba6f7", ident: "#89b4fa", literal: "#a6e3a1", punct: "#cdd6f4" },
    dracula: { bg: "#282a36", keyword: "#ff79c6", ident: "#8be9fd", literal: "#50fa7b", punct: "#f8f8f2" },
    "tokyo-night": { bg: "#1a1b26", keyword: "#bb9af7", ident: "#7aa2f7", literal: "#9ece6a", punct: "#c0caf5" },
    one: { bg: "#282c34", keyword: "#c678dd", ident: "#61afef", literal: "#98c379", punct: "#abb2bf" },
    nord: { bg: "#2e3440", keyword: "#81a1c1", ident: "#88c0d0", literal: "#a3be8c", punct: "#d8dee9" },
    gruvbox: { bg: "#282828", keyword: "#fb4934", ident: "#83a598", literal: "#b8bb26", punct: "#ebdbb2" },
    solarized: { bg: "#002b36", keyword: "#859900", ident: "#268bd2", literal: "#2aa198", punct: "#839496" },
  };

  const activeSection = (): SettingsSectionId => {
    const r = currentRoute();
    return normalizeSettingsSection(r.kind === "settings" ? r.section : undefined);
  };

  const responsive = () => {
    const route = currentRoute();
    return projectSettingsResponsive(
      windowSize().width,
      route.kind === "settings" ? route.section : undefined,
      mobileDetail(),
    );
  };

  const selectSection = (id: SettingsSectionId) => {
    if (windowSize().width < 720) mobileDetail.set(true);
    navigate({ kind: "settings", section: id });
  };

  const leaveDetail = () => {
    mobileDetail.set(false);
    navigate({ kind: "settings" });
  };

  const resolvedHost = () => {
    const all = hostsMirror();
    return (
      all.find((h) => h.hostId === selectedHostId()) ??
      all.find((h) => h.state === "connected") ??
      all[0] ??
      null
    );
  };

  const activeHostId = () => resolvedHost()?.hostId ?? null;

  const handleAddHost = async () => {
    const url = hostUrl().trim();
    const label = hostLabel().trim() || url;
    if (!url) {
      hostError.set(t("shell.settings.hostUrlPlaceholder"));
      return;
    }
    busy.set(true);
    hostError.set(null);
    try {
      const id = `host_${Date.now()}`;
      await HostRuntime.addHost({ hostId: id, label, url, transport: "directWs" });
      try {
        await HostRuntime.connect(id);
      } catch (connErr) {
        hostError.set(String(connErr));
      }
      await refreshDirectoryMirror();
    } catch (err) {
      hostError.set(String(err));
    } finally {
      busy.set(false);
    }
  };

  const handleConnect = async (hostId: string) => {
    busy.set(true);
    hostError.set(null);
    try {
      await HostRuntime.connect(hostId);
      await refreshDirectoryMirror();
    } catch (err) {
      hostError.set(String(err));
    } finally {
      busy.set(false);
    }
  };

  const handleDisconnect = async (hostId: string) => {
    busy.set(true);
    hostError.set(null);
    try {
      await HostRuntime.disconnect(hostId);
      await refreshDirectoryMirror();
    } catch (err) {
      hostError.set(String(err));
    } finally {
      busy.set(false);
    }
  };

  const handleRemove = async (hostId: string) => {
    busy.set(true);
    hostError.set(null);
    try {
      await HostRuntime.removeHost(hostId, true);
      await refreshDirectoryMirror();
    } catch (err) {
      hostError.set(String(err));
    } finally {
      busy.set(false);
    }
  };

  const renderSectionTitle = (sec: SettingsSectionId): string => {
    const dev = DEVICE_SECTIONS.find((s) => s.id === sec);
    if (dev) return t(dev.labelKey as Parameters<typeof t>[0]);
    const host = HOST_SECTIONS.find((s) => s.id === sec);
    if (host) return t(host.labelKey as Parameters<typeof t>[0]);
    return t("shell.settings.title");
  };

  const renderGeneralSection = (): JSX.Element => (
    <View class="gap-6">
      <SettingsGroupCard title={t("settingsNav.general")}>
        <SettingsRowItem
          title={t("settingsGeneral.languageTitle")}
          description={t("settingsGeneral.languageDesc")}
          divider
          control={
            <Select
              testID="settings-language-select"
              size="sm"
              presentation="auto"
              value={locale().toLowerCase().startsWith("zh") ? "zh-CN" : "en"}
              accessibilityLabel={t("settingsGeneral.languageTitle")}
              items={[
                { value: "system", title: t("settingsGeneral.languageSystem") },
                { value: "zh-CN", title: t("gallery.controls.zhCN") },
                { value: "en", title: t("gallery.controls.en") },
              ]}
              onChange={({ value }) => {
                if (value === "zh-CN" || value === "en") setLocale(value);
                else if (value === "system") setLocale("en");
              }}
            />
          }
        />
        <SettingsRowItem
          title={t("settingsGeneral.setupTitle")}
          description={t("settingsGeneral.setupDesc")}
          divider
          control={
            <Button
              testID="settings-reopen-onboarding-btn"
              variant="secondary"
              size="sm"
              onPress={() => reopenOnboarding()}
            >
              {t("settingsGeneral.showAction")}
            </Button>
          }
        />
        <SettingsRowItem
          title={t("settingsGeneral.pluginsAutoRunTitle")}
          description={t("settingsGeneral.pluginsAutoRunDesc")}
          control={
            <Switch
              checked={pluginAutoRun()}
              accessibilityLabel={t("settingsGeneral.pluginsAutoRunTitle")}
              onChange={({ checked }) => {
                if (checked) {
                  void AlertDialog.show({
                    title: t("settingsGeneral.pluginsAutoRunTitle"),
                    description: t("settingsGeneral.pluginsAutoRunDesc"),
                    actions: [
                      { id: "cancel", label: t("ui.dismiss"), role: "cancel" },
                      { id: "confirm", label: t("settingsGeneral.pluginsAutoRunTitle"), role: "destructive" },
                    ],
                  }).then((choice) => {
                    if (choice.action === "confirm") {
                      pluginAutoRun.set(true);
                      void Storage.setItem("lyrel.plugins.bypassPrompts.v1", "true").catch(() => {});
                    }
                  });
                  return;
                }
                pluginAutoRun.set(false);
                void Storage.setItem("lyrel.plugins.bypassPrompts.v1", "false").catch(() => {});
              }}
            />
          }
        />
      </SettingsGroupCard>
    </View>
  );

  const renderAppearanceSection = (): JSX.Element => (
    <View class="gap-6">
      {/* 9 Visual Theme Preview Cards matching Paseo 05-settings-appearance.png (5 + 4 grid) */}
      <SettingsGroupCard title={t("appearance.themeHeading")}>
        <View class="flex-row flex-wrap gap-2.5 p-4">
          {PASEO_THEME_OPTIONS.map((opt) => {
            const isSelected = () => themePreset() === opt.id;
            return (
              <Button
                testID={`settings-theme-card-${opt.id}`}
                variant="ghost"
                size="sm"
                selected={isSelected()}
                accessibilityLabel={t(opt.labelKey as Parameters<typeof t>[0])}
                class={`h-auto w-[118px] flex-col items-start gap-1.5 rounded-xl p-1.5 ${isSelected()
                    ? "border-2 border-ring bg-surface-2/60"
                    : "border border-transparent hover:bg-surface-2/40"
                  }`}
                onPress={() => setThemePreset(opt.id)}
              >
                <View class="w-full gap-1.5">
                  {/* Mini window preview thumbnail */}
                  {opt.preview.isSplitSystem ? (
                    <View
                      testID="settings-theme-card-system-split"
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
                        style={{ backgroundColor: opt.preview.canvas }}
                      >
                        <View
                          class="h-full w-4 gap-1 p-1"
                          style={{ backgroundColor: opt.preview.sidebar }}
                        >
                          <View class="h-1 w-2 rounded-full" style={{ backgroundColor: opt.preview.line1 }} />
                          <View class="h-1 w-1.5 rounded-full" style={{ backgroundColor: opt.preview.line2 }} />
                        </View>
                        <View class="flex-1 justify-between p-1.5">
                          <View class="gap-1">
                            <View class="h-1 w-6 rounded-full" style={{ backgroundColor: opt.preview.line1 }} />
                            <View class="h-1 w-4 rounded-full" style={{ backgroundColor: opt.preview.line2 }} />
                          </View>
                          <View class="h-1.5 w-3 self-end rounded-full" style={{ backgroundColor: opt.preview.accent }} />
                        </View>
                      </View>
                    </View>
                  ) : (
                    <View
                      class="h-14 w-full flex-row overflow-hidden rounded-lg border border-border/60"
                      style={{ backgroundColor: opt.preview.canvas }}
                    >
                      <View
                        class="h-full w-7 gap-1 p-1.5"
                        style={{ backgroundColor: opt.preview.sidebar }}
                      >
                        <View
                          class="h-1 w-4 rounded-full"
                          style={{ backgroundColor: opt.preview.line1 }}
                        />
                        <View
                          class="h-1 w-3.5 rounded-full"
                          style={{ backgroundColor: opt.preview.line2 }}
                        />
                        <View
                          class="h-1 w-3 rounded-full"
                          style={{ backgroundColor: opt.preview.line2 }}
                        />
                      </View>
                      <View class="flex-1 justify-between p-1.5">
                        <View class="gap-1">
                          <View
                            class="h-1 w-12 rounded-full"
                            style={{ backgroundColor: opt.preview.line1 }}
                          />
                          <View
                            class="h-1 w-9 rounded-full"
                            style={{ backgroundColor: opt.preview.line2 }}
                          />
                          <View
                            class="h-1 w-10 rounded-full"
                            style={{ backgroundColor: opt.preview.line2 }}
                          />
                        </View>
                        <View class="flex-row items-center justify-between">
                          <View
                            class="h-1.5 w-8 rounded-sm"
                            style={{ backgroundColor: opt.preview.sidebar }}
                          />
                          <View
                            class="h-1.5 w-5 rounded-full"
                            style={{ backgroundColor: opt.preview.accent }}
                          />
                        </View>
                      </View>
                    </View>
                  )}
                  <Text class="px-0.5 text-xs font-medium text-foreground">
                    {t(opt.labelKey as Parameters<typeof t>[0])}
                  </Text>
                </View>
              </Button>
            );
          })}
        </View>
      </SettingsGroupCard>

      {/* Typography sizes */}
      <SettingsGroupCard title={t("appearance.fontsHeading")}>
        <SettingsRowItem
          title={t("appearance.uiFontSizeTitle")}
          description={t("appearance.uiFontSizeDesc")}
          divider
          control={
            <View class="flex-row items-center gap-1.5">
              <Input
                testID="settings-ui-font-size"
                size="sm"
                class="w-16"
                value={uiFontDraft()}
                onChange={({ value }) => {
                  uiFontDraft.set(value);
                  const n = Number(value.trim());
                  if (value.trim().length > 0 && Number.isFinite(n) && n >= 10 && n <= 21) {
                    setUiFontSize(n);
                  }
                }}
                onBlur={() =>
                  commitFontDraft(uiFontDraft, 10, 21, uiFontSize, setUiFontSize)
                }
                onSubmit={() =>
                  commitFontDraft(uiFontDraft, 10, 21, uiFontSize, setUiFontSize)
                }
              />
              <Text class="text-xs text-muted-foreground">px</Text>
            </View>
          }
        />
        <SettingsRowItem
          title={t("appearance.contentFontSizeTitle")}
          description={t("appearance.contentFontSizeDesc")}
          divider
          control={
            <View class="flex-row items-center gap-1.5">
              <Input
                testID="settings-content-font-size"
                size="sm"
                class="w-16"
                value={contentFontDraft()}
                onChange={({ value }) => {
                  contentFontDraft.set(value);
                  const n = Number(value.trim());
                  if (value.trim().length > 0 && Number.isFinite(n) && n >= 10 && n <= 21) {
                    setContentFontSize(n);
                  }
                }}
                onBlur={() =>
                  commitFontDraft(
                    contentFontDraft,
                    10,
                    21,
                    contentFontSize,
                    setContentFontSize,
                  )
                }
                onSubmit={() =>
                  commitFontDraft(
                    contentFontDraft,
                    10,
                    21,
                    contentFontSize,
                    setContentFontSize,
                  )
                }
              />
              <Text class="text-xs text-muted-foreground">px</Text>
            </View>
          }
        />
        <SettingsRowItem
          title={t("appearance.uiFontFamilyTitle")}
          description={t("appearance.uiFontFamilyDesc")}
          divider
          control={
            <Input
              testID="settings-ui-font-family"
              size="sm"
              class="w-44"
              value={uiFontFamily()}
              placeholder={t("appearance.uiFontFamilyPlaceholder")}
              accessibilityLabel={t("appearance.uiFontFamilyTitle")}
              onChange={({ value }) => setUiFontFamily(value)}
            />
          }
        />
        <SettingsRowItem
          title={t("appearance.codeFontFamilyTitle")}
          description={t("appearance.codeFontFamilyDesc")}
          divider
          control={
            <Input
              testID="settings-code-font-family"
              size="sm"
              class="w-44"
              value={codeFontFamily()}
              placeholder={t("appearance.codeFontFamilyPlaceholder")}
              accessibilityLabel={t("appearance.codeFontFamilyTitle")}
              onChange={({ value }) => setCodeFontFamily(value)}
            />
          }
        />
        <SettingsRowItem
          title={t("appearance.codeFontSizeTitle")}
          description={t("appearance.codeFontSizeDesc")}
          divider
          control={
            <View class="flex-row items-center gap-1.5">
              <Input
                testID="settings-code-font-size"
                size="sm"
                class="w-16"
                value={codeFontDraft()}
                onChange={({ value }) => {
                  codeFontDraft.set(value);
                  const n = Number(value.trim());
                  if (value.trim().length > 0 && Number.isFinite(n) && n >= 9 && n <= 22) {
                    setCodeFontSize(n);
                  }
                }}
                onBlur={() =>
                  commitFontDraft(
                    codeFontDraft,
                    9,
                    22,
                    codeFontSize,
                    setCodeFontSize,
                  )
                }
                onSubmit={() =>
                  commitFontDraft(
                    codeFontDraft,
                    9,
                    22,
                    codeFontSize,
                    setCodeFontSize,
                  )
                }
              />
              <Text class="text-xs text-muted-foreground">px</Text>
            </View>
          }
        />
        <SettingsRowItem
          title={t("appearance.syntaxThemeTitle")}
          description={t("appearance.syntaxThemeDesc")}
          control={
            <Select
              testID="settings-syntax-theme-select"
              size="sm"
              presentation="auto"
              value={syntaxTheme()}
              accessibilityLabel={t("appearance.syntaxThemeTitle")}
              items={SYNTAX_THEME_OPTIONS.map((opt) => ({
                value: opt.id,
                title: t(opt.labelKey as Parameters<typeof t>[0]),
              }))}
              onChange={({ value }) => {
                if (value) setSyntaxTheme(value as SyntaxThemeId);
              }}
            />
          }
        />
      </SettingsGroupCard>

      {/* Live typography & syntax preview card */}
      <SettingsGroupCard title={t("appearance.previewHeading")}>
        <View
          testID="settings-appearance-live-preview"
          class="gap-3 p-4"
        >
          <Text
            style={{
              fontSize: uiFontSize(),
              ...(uiFontFamily() ? { fontFamily: uiFontFamily() } : {}),
            }}
            class="font-medium text-foreground"
          >
            {t("appearance.previewUiSample")}
          </Text>
          <Text
            style={{ fontSize: contentFontSize() }}
            class="text-muted-foreground"
          >
            {t("appearance.previewProseSample")}
          </Text>
          {() => {
            const palette = SYNTAX_PREVIEW_PALETTES[syntaxTheme()];
            const codeStyle = {
              fontSize: codeFontSize(),
              ...(codeFontFamily() ? { fontFamily: codeFontFamily() } : {}),
            };
            return (
              <View
                testID="settings-syntax-preview-code"
                class="gap-1.5 rounded-lg border border-border bg-background px-3 py-2.5"
                style={palette ? { backgroundColor: palette.bg } : undefined}
              >
                <View class="flex-row items-center justify-between gap-2">
                  <Text
                    class="text-xs font-medium text-muted-foreground"
                    style={palette ? { color: palette.punct } : undefined}
                  >
                    {t("appearance.previewCodeLabel")}
                  </Text>
                  {() => {
                    const found = SYNTAX_THEME_OPTIONS.find(
                      (o) => o.id === syntaxTheme(),
                    );
                    const label = found
                      ? t(found.labelKey as Parameters<typeof t>[0])
                      : syntaxTheme();
                    return (
                      <StatusPill size="sm" tone="info">
                        {label}
                      </StatusPill>
                    );
                  }}
                </View>
                <View class="gap-0.5">
                  <View class="flex-row flex-wrap">
                    <Text
                      class="font-mono text-foreground"
                      style={[codeStyle, palette ? { color: palette.keyword } : undefined]}
                    >
                      {"const "}
                    </Text>
                    <Text
                      class="font-mono text-foreground"
                      style={[codeStyle, palette ? { color: palette.ident } : undefined]}
                    >
                      {"ready"}
                    </Text>
                    <Text
                      class="font-mono text-foreground"
                      style={[codeStyle, palette ? { color: palette.punct } : undefined]}
                    >
                      {" = "}
                    </Text>
                    <Text
                      class="font-mono text-foreground"
                      style={[codeStyle, palette ? { color: palette.keyword } : undefined]}
                    >
                      {"await "}
                    </Text>
                    <Text
                      class="font-mono text-foreground"
                      style={[codeStyle, palette ? { color: palette.ident } : undefined]}
                    >
                      {"host.connect(endpoint);"}
                    </Text>
                  </View>
                  <View class="flex-row flex-wrap">
                    <Text
                      class="font-mono text-foreground"
                      style={[codeStyle, palette ? { color: palette.keyword } : undefined]}
                    >
                      {"return "}
                    </Text>
                    <Text
                      class="font-mono text-foreground"
                      style={[codeStyle, palette ? { color: palette.punct } : undefined]}
                    >
                      {"ready ? { ok: "}
                    </Text>
                    <Text
                      class="font-mono text-foreground"
                      style={[codeStyle, palette ? { color: palette.literal } : undefined]}
                    >
                      {"true"}
                    </Text>
                    <Text
                      class="font-mono text-foreground"
                      style={[codeStyle, palette ? { color: palette.punct } : undefined]}
                    >
                      {" } : { ok: "}
                    </Text>
                    <Text
                      class="font-mono text-foreground"
                      style={[codeStyle, palette ? { color: palette.literal } : undefined]}
                    >
                      {"false"}
                    </Text>
                    <Text
                      class="font-mono text-foreground"
                      style={[codeStyle, palette ? { color: palette.punct } : undefined]}
                    >
                      {" };"}
                    </Text>
                  </View>
                </View>
              </View>
            );
          }}
        </View>
      </SettingsGroupCard>

      {/* Content width */}
      <SettingsGroupCard title={t("appearance.layoutHeading")}>
        <SettingsRowItem
          title={t("appearance.contentWidthTitle")}
          description={t("appearance.contentWidthDesc")}
          control={
            <SegmentedControl
              testID="settings-content-width-segmented"
              size="sm"
              value={contentWidthPreset()}
              items={(["default", "wide", "full"] as ContentWidthPreset[]).map((preset) => ({
                value: preset,
                label: t(`appearance.width.${preset}` as Parameters<typeof t>[0]),
              }))}
              onChange={({ value }) => {
                if (value === "default" || value === "wide" || value === "full") {
                  setContentWidthPreset(value);
                }
              }}
            />
          }
        />
      </SettingsGroupCard>
    </View>
  );

  const renderHostsSection = (): JSX.Element => (
    <View class="gap-6">
      <SettingsGroupCard title={t("shell.settings.hostsHeading")}>
        <View class="gap-3 p-4">
          <View class="flex-row flex-wrap items-end gap-2">
            <View class="min-w-36 flex-1">
              <Field label={t("shell.settings.hostLabelPlaceholder")}>
                <Input
                  testID="settings-host-label-input"
                  size="sm"
                  value={hostLabel()}
                  placeholder={t("shell.settings.hostLabelPlaceholder")}
                  onChange={({ value }) => hostLabel.set(value)}
                />
              </Field>
            </View>
            <View class="min-w-52 flex-1">
              <Field
                label={t("shell.settings.hostUrlPlaceholder")}
                error={hostError() ?? undefined}
              >
                <Input
                  testID="settings-host-url-input"
                  size="sm"
                  value={hostUrl()}
                  placeholder={t("shell.settings.hostUrlPlaceholder")}
                  onChange={({ value }) => hostUrl.set(value)}
                />
              </Field>
            </View>
            <Button
              testID="settings-add-host-btn"
              variant="primary"
              size="sm"
              loading={busy()}
              onPress={() => void handleAddHost()}
            >
              {t("shell.settings.addHostAction")}
            </Button>
          </View>

          <Separator />

          <View class="gap-2">
            {() => {
              const list = hostsMirror();
              if (list.length === 0) {
                return (
                  <Text class="text-xs text-muted-foreground">
                    {t("shell.sidebar.emptyHosts")}
                  </Text>
                );
              }
              return list.map((host) => (
                <View class="flex-row flex-wrap items-center justify-between gap-2 rounded-lg border border-border bg-background/50 px-3 py-2.5">
                  <View class="min-w-0 flex-1 gap-0.5">
                    <View class="flex-row items-center gap-2">
                      <Text class="text-sm font-medium text-foreground">
                        {host.label}
                      </Text>
                      <StatusPill
                        size="sm"
                        dot
                        tone={
                          host.state === "connected"
                            ? "success"
                            : host.state === "error"
                              ? "destructive"
                              : "muted"
                        }
                      >
                        {host.state}
                      </StatusPill>
                    </View>
                    <Text class="text-xs text-muted-foreground tabular-nums">
                      {host.url}
                    </Text>
                  </View>
                  <View class="flex-row items-center gap-1.5">
                    {host.state === "connected" ? (
                      <Button
                        variant="outline"
                        size="sm"
                        disabled={busy()}
                        onPress={() => void handleDisconnect(host.hostId)}
                      >
                        {t("shell.settings.disconnectAction")}
                      </Button>
                    ) : (
                      <Button
                        variant="secondary"
                        size="sm"
                        disabled={busy()}
                        onPress={() => void handleConnect(host.hostId)}
                      >
                        {t("shell.settings.connectAction")}
                      </Button>
                    )}
                    <Button
                      variant="ghost"
                      size="sm"
                      disabled={busy()}
                      onPress={() => void handleRemove(host.hostId)}
                    >
                      {t("shell.settings.removeHostAction")}
                    </Button>
                  </View>
                </View>
              ));
            }}
          </View>
        </View>
      </SettingsGroupCard>

      <ConnectedHostsPanel hostId={activeHostId()} />
    </View>
  );

  const renderSidebarPrefsSection = (): JSX.Element => (
    <SettingsGroupCard title={t("settingsNav.sidebar")}>
      <SettingsRowItem
        title={t("shell.sidebar.itemSort")}
        description={t("settingsSidebar.sortDesc")}
        divider
        control={
          <Select
            size="sm"
            presentation="auto"
            value={sidebarSortMode()}
            items={[
              { value: "lastPrompt", title: t("shell.sidebar.sortLastPrompt") },
              { value: "updatedAt", title: t("shell.sidebar.sortUpdated") },
            ]}
            onChange={({ value }) => {
              if (value === "lastPrompt" || value === "updatedAt") {
                setSidebarSortMode(value);
              }
            }}
          />
        }
      />
      <SettingsRowItem
        title={t("shell.sidebar.showHostBadges")}
        description={t("settingsSidebar.hostBadgesDesc")}
        control={
          <Switch
            checked={showHostBadges()}
            onChange={({ checked }) => setShowHostBadges(checked)}
          />
        }
      />
    </SettingsGroupCard>
  );

  const renderShortcutsSection = (): JSX.Element => (
    <SettingsGroupCard title={t("settingsNav.shortcuts")}>
      <View class="p-3"><ShortcutList editable /></View>
    </SettingsGroupCard>
  );

  const renderDaemonSection = (): JSX.Element => {
    const loadTail = () => {
      try {
        const home = localDaemonHome() ?? DesktopDaemon.defaultHome();
        daemonLogs.set(DesktopDaemon.readLogs(home, 40));
      } catch {
        daemonLogs.set([]);
      }
    };

    return (
      <View class="gap-6">
        <SettingsGroupCard title={t("settingsNav.daemon")}>
          <SettingsRowItem
            title={t("settingsDaemon.statusTitle")}
            description={localDaemonHome() ?? "~/.lyrel"}
            divider
            control={
              <StatusPill
                size="sm"
                dot
                tone={
                  localDaemonBootstrapPhase() === "ready" || activeHostId()
                    ? "success"
                    : "muted"
                }
              >
                {activeHostId()
                  ? t("shell.sidebar.connected")
                  : localDaemonBootstrapPhase()}
              </StatusPill>
            }
          />
          <SettingsRowItem
            title={t("settingsDaemon.logsTitle")}
            description={t("settingsDaemon.logsDesc")}
            control={
              <Button variant="outline" size="sm" onPress={loadTail}>
                {t("settingsDaemon.refreshLogs")}
              </Button>
            }
          />
          {() => {
            const lines = daemonLogs();
            if (lines.length === 0) return null;
            return (
              <View class="border-t border-border bg-background/60 p-3">
                <Text class="font-mono text-[11px] text-muted-foreground">
                  {lines.join("\n")}
                </Text>
              </View>
            );
          }}
        </SettingsGroupCard>
      </View>
    );
  };

  const renderChatAndPanesSection = (): JSX.Element => (
    <View class="gap-6">
      <SettingsGroupCard title={t("settingsChat.sendingHeading")}>
        <SettingsRowItem
          title={t("settingsChat.sendShortcutTitle")}
          description={t("settingsChat.sendShortcutDesc")}
          divider
          control={
            <SegmentedControl
              testID="settings-send-shortcut-segmented"
              size="sm"
              value={sendShortcut()}
              items={[
                { value: "enter", label: "Enter" },
                { value: "mod-enter", label: "Mod+Enter" },
              ]}
              onChange={({ value }) => {
                if (value === "enter" || value === "mod-enter") {
                  setSendShortcut(value as SendShortcut);
                }
              }}
            />
          }
        />
        <SettingsRowItem
          title={t("settingsChat.defaultSendBehaviorTitle")}
          description={t("settingsChat.defaultSendBehaviorDesc")}
          control={
            <Select
              testID="settings-default-send-behavior"
              size="sm"
              presentation="auto"
              value={defaultSendBehavior()}
              accessibilityLabel={t("settingsChat.defaultSendBehaviorTitle")}
              items={[
                { value: "queue", title: t("settingsChat.behaviorQueue") },
                { value: "steer", title: t("settingsChat.behaviorSteer") },
                { value: "interrupt", title: t("settingsChat.behaviorInterrupt") },
              ]}
              onChange={({ value }) => {
                if (value === "queue" || value === "steer" || value === "interrupt") {
                  setDefaultSendBehavior(value as SendBehavior);
                }
              }}
            />
          }
        />
      </SettingsGroupCard>

      <SettingsGroupCard title={t("settingsChat.chatHeading")}>
        <SettingsRowItem
          title={t("settingsChat.autoExpandReasoningTitle")}
          description={t("settingsChat.autoExpandReasoningDesc")}
          divider
          control={
            <Switch
              testID="settings-auto-expand-reasoning"
              checked={autoExpandReasoning()}
              accessibilityLabel={t("settingsChat.autoExpandReasoningTitle")}
              onChange={({ checked }) => setAutoExpandReasoning(checked)}
            />
          }
        />
        <SettingsRowItem
          title={t("settingsChat.chatDisplayTitle")}
          description={t("settingsChat.chatDisplayDesc")}
          divider
          control={
            <Select
              testID="settings-chat-display"
              size="sm"
              presentation="auto"
              value={chatDisplay()}
              accessibilityLabel={t("settingsChat.chatDisplayTitle")}
              items={[
                { value: "full", title: t("settingsChat.displayFull") },
                { value: "collapseToolCalls", title: t("settingsChat.displayCollapseToolCalls") },
                { value: "collapseTurns", title: t("settingsChat.displayCollapseTurns") },
              ]}
              onChange={({ value }) => {
                if (
                  value === "full" ||
                  value === "collapseToolCalls" ||
                  value === "collapseTurns"
                ) {
                  setChatDisplay(value as ChatDisplayMode);
                }
              }}
            />
          }
        />
        <SettingsRowItem
          title={t("settingsChat.chatOutlineTitle")}
          description={t("settingsChat.chatOutlineDesc")}
          control={
            <Switch
              testID="settings-chat-outline"
              checked={chatOutlineEnabled()}
              accessibilityLabel={t("settingsChat.chatOutlineTitle")}
              onChange={({ checked }) => setChatOutlineEnabled(checked)}
            />
          }
        />
      </SettingsGroupCard>

      <SettingsGroupCard title={t("settingsChat.editingHeading")}>
        <SettingsRowItem
          title={t("settingsChat.vimKeybindingsTitle")}
          description={t("settingsChat.vimKeybindingsDesc")}
          control={
            <Switch
              testID="settings-vim-keybindings"
              checked={vimKeybindings()}
              accessibilityLabel={t("settingsChat.vimKeybindingsTitle")}
              onChange={({ checked }) => setVimKeybindings(checked)}
            />
          }
        />
      </SettingsGroupCard>

      <SettingsGroupCard title={t("settingsChat.terminalHeading")}>
        <SettingsRowItem
          title={t("settingsChat.scrollbackTitle")}
          description={t("settingsChat.scrollbackDesc")}
          control={
            <Input
              testID="settings-terminal-scrollback"
              size="sm"
              class="w-24"
              value={scrollbackDraft()}
              accessibilityLabel={t("settingsChat.scrollbackTitle")}
              onChange={({ value }) => {
                scrollbackDraft.set(value);
                const n = Number(value.trim());
                if (value.trim().length > 0 && Number.isFinite(n) && n >= 0) {
                  setTerminalScrollback(n);
                }
              }}
              onBlur={() => {
                const n = Number(scrollbackDraft().trim());
                if (Number.isFinite(n)) setTerminalScrollback(n);
                scrollbackDraft.set(String(terminalScrollback()));
              }}
            />
          }
        />
      </SettingsGroupCard>

      <BrowserDataSettingsSection />
    </View>
  );

  const renderSectionContent = (sec: SettingsSectionId): JSX.Element => {
    switch (sec) {
      case "general":
        return renderGeneralSection();
      case "hosts":
        return renderHostsSection();
      case "appearance":
        return renderAppearanceSection();
      case "sidebar":
        return renderSidebarPrefsSection();
      case "chat":
        return renderChatAndPanesSection();
      case "shortcuts":
        return renderShortcutsSection();
      case "notifications":
        return <NotificationsSettingsSection />;
      case "about":
        return <AboutSettingsSection />;
      case "providers":
        return <ProvidersSettingsSection hostId={activeHostId()} />;
      case "projects":
        return (
          <SettingsGroupCard title={t("settingsNav.projects")}>
            <View class="gap-2 p-4">
              {() => {
                const targetHost = activeHostId();
                const list = targetHost
                  ? projectsMirror().filter((p) => p.hostId === targetHost)
                  : [];
                if (list.length === 0) {
                  return (
                    <Text class="text-xs text-muted-foreground">
                      {t("shell.sidebar.noProject")}
                    </Text>
                  );
                }
                return list.map((p) => (
                  <View class="flex-row items-center justify-between gap-2 rounded-lg border border-border px-3 py-2">
                    <View class="min-w-0 flex-1">
                      <Text class="text-sm font-medium text-foreground">
                        {p.customName ?? p.displayName}
                      </Text>
                      <Text class="font-mono text-xs text-muted-foreground">
                        {p.rootPath}
                      </Text>
                    </View>
                  </View>
                ));
              }}
            </View>
          </SettingsGroupCard>
        );
      case "workspaces":
        return (
          <View class="gap-6">
            <SettingsGroupCard title={t("settingsWorkspaces.automationHeading")}>
              <SettingsRowItem
                title={t("settingsWorkspaces.archiveMergedTitle")}
                description={t("settingsWorkspaces.archiveMergedDesc")}
                control={
                  <Switch
                    testID="settings-archive-merged-switch"
                    checked={false}
                    disabled={!activeHostId()}
                    accessibilityLabel={t("settingsWorkspaces.archiveMergedTitle")}
                    onChange={({ checked }) => {
                      const hid = activeHostId();
                      if (!hid) return;
                      const api = HostRuntime.getApi(hid);
                      void api
                        .setDaemonConfig({ workspaces: { archiveMergedPrs: checked } })
                        .finally(() => api.dispose());
                    }}
                  />
                }
              />
            </SettingsGroupCard>
            <SettingsGroupCard title={t("settingsNav.workspaces")}>
              <SettingsRowItem
                title={t("shell.archive.dialogTitle")}
                description={t("shell.archive.dialogDesc")}
                control={
                  <Button
                    testID="settings-open-archived-btn"
                    variant="outline"
                    size="sm"
                    onPress={() => archivedOpen.set(true)}
                  >
                    {t("shell.archive.buttonLabel")}
                  </Button>
                }
              />
            </SettingsGroupCard>
          </View>
        );
      case "speech":
        return <SpeechSettingsSection hostId={activeHostId()} />;
      case "usage":
        return <UsageSettingsSection hostId={activeHostId()} />;
      case "plugins":
        return <PluginsSettingsSection hostId={activeHostId()} />;
      case "devices":
        return <DevicesGovernanceSection hostId={activeHostId()} />;
      case "mcp-server":
        return <ExternalMcpSettingsSection hostId={activeHostId()} />;
      case "daemon":
        return renderDaemonSection();
      case "agent-profiles":
        return <AgentProfilesSettingsSection />;
      case "tools":
        return <ToolsSettingsSection hostId={activeHostId()} />;
      case "terminals":
        return <TerminalsSettingsSection hostId={activeHostId()} />;
    }
  };

  return (
    <View
      testID="settings-page"
      class="min-h-0 flex-1 flex-row bg-background text-foreground"
    >
      {/* Left Settings Navigation Sidebar (matches Paseo 04-settings.png, 320px width) */}
      {() =>
        responsive().showNavigation ? (
          <View class="min-h-0 w-80 shrink-0 border-r border-sidebar-border bg-sidebar">
        <WindowDragBar
          safeLeft
          class="border-b border-sidebar-border/60 px-2.5"
        >
          <Button
            testID="settings-back-btn"
            variant="ghost"
            size="sm"
            class="justify-start gap-1.5 px-2"
            onPress={() => navigate(lastNonSettingsRoute())}
          >
            <View class="flex-row items-center gap-1.5">
              <Icon name="arrow-left" size="sm" tone="muted-foreground" />
              <Text class="text-sm font-medium text-foreground">
                {t("settingsNav.back")}
              </Text>
            </View>
          </Button>
        </WindowDragBar>

        <Scroll class="min-h-0 flex-1 px-2 py-3" fadingEdgeLength={12}>
          <View class="gap-0.5">
            <Text class="px-2.5 pb-1.5 text-xs font-medium text-muted-foreground">
              {t("settingsNav.thisDevice")}
            </Text>
            {DEVICE_SECTIONS.map((item) => {
              const selected = () => activeSection() === item.id;
              return (
                <Button
                  testID={`settings-nav-${item.id}`}
                  variant="ghost"
                  size="sm"
                  selected={selected()}
                  class={`min-h-8 w-full justify-start rounded-md px-2.5 py-1 ${selected()
                      ? "bg-sidebar-accent text-sidebar-accent-foreground"
                      : "text-sidebar-foreground/85 hover:bg-sidebar-accent/55"
                    }`}
                  onPress={() => selectSection(item.id)}
                >
                  <View class="flex-row items-center gap-2.5">
                    <Icon
                      name={item.icon}
                      size="sm"
                      tone={selected() ? "foreground" : "muted-foreground"}
                    />
                    <Text
                      class={`text-[13px] ${selected()
                          ? "font-medium text-sidebar-accent-foreground"
                          : "text-sidebar-foreground"
                        }`}
                    >
                      {t(item.labelKey as Parameters<typeof t>[0])}
                    </Text>
                  </View>
                </Button>
              );
            })}

            <Text class="px-2.5 pt-5 pb-1.5 text-xs font-medium text-muted-foreground">
              {t("settingsNav.hostGroup")}
            </Text>

            {/* Active Host Switcher */}
            {() => {
              const all = hostsMirror();
              const cur = resolvedHost();
              if (all.length === 0) return null;
              const isConn = cur?.state === "connected";
              return (
                <View class="px-1 pb-1">
                  <Select
                    testID="settings-host-switcher"
                    variant="ghost"
                    size="sm"
                    presentation="auto"
                    leadingIcon={
                      <View class="flex-row items-center gap-1">
                        <Icon name="laptop" size="sm" tone="muted-foreground" />
                        <View
                          class={`size-1.5 rounded-full ${
                            isConn ? "bg-status-dot-success" : "bg-foreground-extra-muted"
                          }`}
                        />
                      </View>
                    }
                    value={cur?.hostId ?? null}
                    accessibilityLabel={t("settingsNav.switchHost")}
                    items={all.map((h) => ({
                      value: h.hostId,
                      title: h.label,
                    }))}
                    onChange={({ value }) => {
                      if (value) selectedHostId.set(value);
                    }}
                  />
                </View>
              );
            }}

            {HOST_SECTIONS.map((item) => {
              const selected = () => activeSection() === item.id;
              return (
                <Button
                  testID={`settings-nav-${item.id}`}
                  variant="ghost"
                  size="sm"
                  selected={selected()}
                  class={`min-h-8 w-full justify-start rounded-md px-2.5 py-1 ${selected()
                      ? "bg-sidebar-accent text-sidebar-accent-foreground"
                      : "text-sidebar-foreground/85 hover:bg-sidebar-accent/55"
                    }`}
                  onPress={() => selectSection(item.id)}
                >
                  <View class="flex-row items-center gap-2.5">
                    <Icon
                      name={item.icon}
                      size="sm"
                      tone={selected() ? "foreground" : "muted-foreground"}
                    />
                    <Text
                      class={`text-[13px] ${selected()
                          ? "font-medium text-sidebar-accent-foreground"
                          : "text-sidebar-foreground"
                        }`}
                    >
                      {t(item.labelKey as Parameters<typeof t>[0])}
                    </Text>
                  </View>
                </Button>
              );
            })}
          </View>
        </Scroll>
      </View>
        ) : null
      }

      {/* Right Scrollable Settings Content Pane (centered column matching Paseo 04-settings.png) */}
      {() =>
        responsive().showDetail ? (
          <View class="min-h-0 flex-1 bg-background">
        {() => responsive().showBack ? (
          <View class="border-b border-border px-3 py-2">
            <Button
              testID="settings-detail-back-btn"
              variant="ghost"
              size="sm"
              accessibilityLabel={t("settingsNav.back")}
              onPress={leaveDetail}
            >
              <View class="flex-row items-center gap-1.5">
                <Icon name="arrow-left" size="sm" tone="muted-foreground" />
                <Text>{t("settingsNav.back")}</Text>
              </View>
            </Button>
          </View>
        ) : null}
        <WindowDragBar safeRight class="px-4" />
        <Scroll class="min-h-0 flex-1" fadingEdgeLength={12}>
          <View class="w-full items-center px-8 pt-2 pb-16">
            <View class="w-full max-w-[700px] gap-6">
              <Text role="header" class="text-xl font-medium text-foreground">
                {() => renderSectionTitle(activeSection())}
              </Text>

              {() => renderSectionContent(activeSection())}
            </View>
          </View>
        </Scroll>
      </View>
        ) : null
      }

      <ArchivedWorkspacesDialog
        open={archivedOpen()}
        hostId={activeHostId()}
        onOpenChange={(open) => archivedOpen.set(open)}
        onRestored={() => void refreshDirectoryMirror()}
      />
    </View>
  );
}
