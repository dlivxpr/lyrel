import { signal, Text, View, windowSize, type JSX } from "nsh";
import { t } from "nsh/i18n";
import {
  activePluginTheme,
  applyPluginTheme,
  listPluginThemes,
  resetPluginTheme,
} from "../../plugins";
import {
  codeFontFamily,
  codeFontSize,
  contentFontSize,
  contentWidthPreset,
  setCodeFontFamily,
  setCodeFontSize,
  setContentFontSize,
  setContentWidthPreset,
  setSyntaxTheme,
  setThemePreset,
  setUiFontFamily,
  setUiFontSize,
  SYNTAX_THEME_OPTIONS,
  syntaxTheme,
  themePreset,
  uiFontFamily,
  uiFontSize,
  type ContentWidthPreset,
  type SyntaxThemeId,
} from "../../store";
import {
  Badge,
  Button,
  Input,
  PRESET_THEME_OPTIONS,
  SegmentedControl,
  Select,
  SettingsCard,
  SettingsRow,
  SettingsSection,
  StatusPill,
  SteppedSlider,
  type SteppedSliderOption,
} from "../../ui";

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

function buildPxOptions(min: number, max: number): SteppedSliderOption<string>[] {
  const out: SteppedSliderOption<string>[] = [];
  for (let px = min; px <= max; px += 1) {
    out.push({ value: String(px), label: `${px}px` });
  }
  return out;
}

const UI_SIZE_OPTIONS = buildPxOptions(10, 21);
const CONTENT_SIZE_OPTIONS = buildPxOptions(10, 21);
const CODE_SIZE_OPTIONS = buildPxOptions(9, 22);

/**
 * Settings -> Appearance section matching Paseo
 * `paseo/packages/app/src/screens/settings/appearance/appearance-section.tsx`:
 * 9 theme cards, `SteppedSlider` font size steppers, font families, content width,
 * syntax highlight theme, and live preview.
 */
export function AppearanceSection(): JSX.Element {
  const uiSizePreview = signal<number | null>(null);
  const contentSizePreview = signal<number | null>(null);
  const codeSizePreview = signal<number | null>(null);
  const uiSizeDraft = signal<string | null>(null);
  const contentSizeDraft = signal<string | null>(null);
  const codeSizeDraft = signal<string | null>(null);

  const lightPreview = PRESET_THEME_OPTIONS.find((opt) => opt.id === "light")?.preview;

  const activeUiSize = () => uiSizePreview() ?? uiFontSize();
  const activeContentSize = () => contentSizePreview() ?? contentFontSize();
  const activeCodeSize = () => codeSizePreview() ?? codeFontSize();

  return (
    <View testID="settings-appearance-section" class="gap-6">
      {/* 1. Theme (9 visual cards matching Paseo 5 + 4 grid) */}
      <SettingsSection title={t("appearance.themeHeading")}>
        <SettingsCard>
          <View class="flex-row flex-wrap p-3">
            {PRESET_THEME_OPTIONS.map((opt) => {
              const isSelected = () => !activePluginTheme() && themePreset() === opt.id;
              return (
                <View
                  style={{ width: windowSize().width < 600 ? "33.3333%" : "20%" }}
                  class="p-1"
                >
                  <Button
                    testID={`settings-theme-card-${opt.id}`}
                    variant="ghost"
                    size="sm"
                    accessibilityState={{ selected: isSelected() }}
                    accessibilityLabel={t(opt.labelKey as Parameters<typeof t>[0])}
                    class="h-auto w-full flex-col items-start gap-1.5 rounded-lg bg-transparent p-1 hover:bg-surface-2/30 active:bg-transparent"
                    onPress={() => {
                      resetPluginTheme();
                      setThemePreset(opt.id);
                    }}
                  >
                    <View class="w-full gap-1.5">
                      <View
                        class={
                          isSelected()
                            ? "w-full rounded-lg border-2 border-ring p-0.5"
                            : "w-full rounded-lg border-2 border-transparent p-0.5"
                        }
                      >
                        {opt.preview.isSplitSystem && lightPreview ? (
                          <View
                            testID="settings-theme-card-system-split"
                            class="h-14 w-full flex-row overflow-hidden rounded-md border border-border/60"
                          >
                            <View
                              class="h-full flex-1 flex-row"
                              style={{ backgroundColor: lightPreview.canvas }}
                            >
                              <View
                                class="h-full w-4 gap-1 p-1"
                                style={{ backgroundColor: lightPreview.sidebar }}
                              >
                                <View class="h-1 w-2 rounded-full" style={{ backgroundColor: lightPreview.line1 }} />
                                <View class="h-1 w-1.5 rounded-full" style={{ backgroundColor: lightPreview.line2 }} />
                              </View>
                              <View class="flex-1 gap-1 p-1.5">
                                <View class="h-1 w-6 rounded-full" style={{ backgroundColor: lightPreview.line1 }} />
                                <View class="h-1 w-4 rounded-full" style={{ backgroundColor: lightPreview.line2 }} />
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
                            class="h-14 w-full flex-row overflow-hidden rounded-md border border-border/60"
                            style={{ backgroundColor: opt.preview.canvas }}
                          >
                            <View
                              class="h-full w-7 gap-1 p-1.5"
                              style={{ backgroundColor: opt.preview.sidebar }}
                            >
                              <View class="h-1 w-4 rounded-full" style={{ backgroundColor: opt.preview.line1 }} />
                              <View class="h-1 w-3.5 rounded-full" style={{ backgroundColor: opt.preview.line2 }} />
                              <View class="h-1 w-3 rounded-full" style={{ backgroundColor: opt.preview.line2 }} />
                            </View>
                            <View class="flex-1 justify-between p-1.5">
                              <View class="gap-1">
                                <View class="h-1 w-12 rounded-full" style={{ backgroundColor: opt.preview.line1 }} />
                                <View class="h-1 w-9 rounded-full" style={{ backgroundColor: opt.preview.line2 }} />
                                <View class="h-1 w-10 rounded-full" style={{ backgroundColor: opt.preview.line2 }} />
                              </View>
                              <View class="flex-row items-center justify-between">
                                <View class="h-1.5 w-8 rounded-sm" style={{ backgroundColor: opt.preview.sidebar }} />
                                <View class="h-1.5 w-5 rounded-full" style={{ backgroundColor: opt.preview.accent }} />
                              </View>
                            </View>
                          </View>
                        )}
                      </View>
                      <Text class="px-1 text-xs font-medium text-foreground">
                        {t(opt.labelKey as Parameters<typeof t>[0])}
                      </Text>
                    </View>
                  </Button>
                </View>
              );
            })}
          </View>
          {() => {
            const pluginThemes = listPluginThemes();
            if (pluginThemes.length === 0) return null;
            const activeKey = activePluginTheme();
            return (
              <View
                testID="settings-plugin-themes-section"
                class="gap-2 border-t border-border/60 px-3 py-3"
              >
                <View class="flex-row items-center justify-between gap-2">
                  <Text class="text-xs font-medium text-muted-foreground">
                    {t("settings.appearance.sidebar.plugins.title")}
                  </Text>
                  {activeKey ? (
                    <Button
                      testID="settings-plugin-theme-reset-btn"
                      variant="ghost"
                      size="sm"
                      onPress={() => {
                        resetPluginTheme();
                        setThemePreset(themePreset());
                      }}
                    >
                      {t("shellShortcuts.reset")}
                    </Button>
                  ) : null}
                </View>
                <View class="flex-row flex-wrap">
                  {pluginThemes.map((pt) => {
                    const key = `${pt.pluginId}:${pt.id}`;
                    const isSelected = () => activePluginTheme() === key;
                    return (
                      <View
                        style={{ width: windowSize().width < 600 ? "33.3333%" : "20%" }}
                        class="p-1"
                      >
                        <Button
                          testID={`settings-plugin-theme-card-${pt.pluginId}-${pt.id}`}
                          variant="ghost"
                          size="sm"
                          accessibilityState={{ selected: isSelected() }}
                          accessibilityLabel={pt.label}
                          class="h-auto w-full flex-col items-start gap-1.5 rounded-lg bg-transparent p-1 hover:bg-surface-2/30 active:bg-transparent"
                          onPress={() => {
                            applyPluginTheme(pt.pluginId, pt.id);
                          }}
                        >
                          <View class="w-full gap-1.5">
                            <View
                              class={
                                isSelected()
                                  ? "w-full rounded-lg border-2 border-ring p-0.5"
                                  : "w-full rounded-lg border-2 border-transparent p-0.5"
                              }
                            >
                              <View class="h-14 w-full flex-row overflow-hidden rounded-md border border-border/60 bg-card">
                                <View class="h-full w-7 gap-1 bg-sidebar p-1.5">
                                  <View class="h-1 w-4 rounded-full bg-sidebar-foreground/60" />
                                  <View class="h-1 w-3.5 rounded-full bg-muted-foreground/40" />
                                </View>
                                <View class="flex-1 justify-between p-1.5">
                                  <View class="gap-1">
                                    <View class="h-1 w-10 rounded-full bg-foreground/60" />
                                    <View class="h-1 w-8 rounded-full bg-muted-foreground/40" />
                                  </View>
                                  <View class="h-1.5 w-5 self-end rounded-full bg-primary" />
                                </View>
                              </View>
                            </View>
                            <Text class="px-1 text-xs font-medium text-foreground">
                              {pt.label}
                            </Text>
                            <Text class="px-1 text-[10px] text-muted-foreground">
                              {pt.pluginId}
                            </Text>
                          </View>
                        </Button>
                      </View>
                    );
                  })}
                </View>
              </View>
            );
          }}
        </SettingsCard>
      </SettingsSection>

      {/* 2. Fonts & SteppedSlider size controls */}
      <SettingsSection title={t("appearance.fontsHeading")}>
        <SettingsCard>
          <SettingsRow
            label={t("appearance.uiFontFamilyTitle")}
            hint={t("appearance.uiFontFamilyDesc")}
            control={
              <Input
                testID="settings-ui-font-family"
                size="sm"
                class="w-48"
                value={uiFontFamily()}
                placeholder={t("appearance.uiFontFamilyPlaceholder")}
                accessibilityLabel={t("appearance.uiFontFamilyTitle")}
                onChange={({ value }) => setUiFontFamily(value)}
              />
            }
          />
          <SettingsRow
            label={t("appearance.uiFontSizeTitle")}
            hint={t("appearance.uiFontSizeDesc")}
            labelAccessory={
              <Badge testID="settings-ui-font-size-value" variant="outline" size="sm">
                {() => `${activeUiSize()}px`}
              </Badge>
            }
            control={
              <View class="flex-row items-center gap-2">
                <View class="w-44">
                  <SteppedSlider
                    testID="settings-ui-font-size-slider"
                    options={UI_SIZE_OPTIONS}
                    value={String(uiFontSize())}
                    accessibilityLabel={t("appearance.uiFontSizeTitle")}
                    onPreviewChange={(val) =>
                      uiSizePreview.set(val !== null ? Number(val) : null)
                    }
                    onChange={({ value }) => {
                      const n = Number(value);
                      uiSizeDraft.set(null);
                      if (Number.isFinite(n)) setUiFontSize(n);
                    }}
                  />
                </View>
                <Input
                  testID="settings-ui-font-size"
                  size="sm"
                  class="w-14"
                  value={uiSizeDraft() ?? String(uiFontSize())}
                  accessibilityLabel={t("appearance.uiFontSizeTitle")}
                  onChange={({ value }) => {
                    uiSizeDraft.set(value);
                    const n = Number(value.trim());
                    if (Number.isFinite(n) && n >= 10 && n <= 21) {
                      setUiFontSize(Math.round(n));
                      uiSizeDraft.set(null);
                    }
                  }}
                />
              </View>
            }
          />
          <SettingsRow
            label={t("appearance.contentFontSizeTitle")}
            hint={t("appearance.contentFontSizeDesc")}
            labelAccessory={
              <Badge testID="settings-content-font-size-value" variant="outline" size="sm">
                {() => `${activeContentSize()}px`}
              </Badge>
            }
            control={
              <View class="flex-row items-center gap-2">
                <View class="w-44">
                  <SteppedSlider
                    testID="settings-content-font-size-slider"
                    options={CONTENT_SIZE_OPTIONS}
                    value={String(contentFontSize())}
                    accessibilityLabel={t("appearance.contentFontSizeTitle")}
                    onPreviewChange={(val) =>
                      contentSizePreview.set(val !== null ? Number(val) : null)
                    }
                    onChange={({ value }) => {
                      const n = Number(value);
                      contentSizeDraft.set(null);
                      if (Number.isFinite(n)) setContentFontSize(n);
                    }}
                  />
                </View>
                <Input
                  testID="settings-content-font-size"
                  size="sm"
                  class="w-14"
                  value={contentSizeDraft() ?? String(contentFontSize())}
                  accessibilityLabel={t("appearance.contentFontSizeTitle")}
                  onChange={({ value }) => {
                    contentSizeDraft.set(value);
                    const n = Number(value.trim());
                    if (Number.isFinite(n) && n >= 10 && n <= 21) {
                      setContentFontSize(Math.round(n));
                      contentSizeDraft.set(null);
                    }
                  }}
                />
              </View>
            }
          />
          <SettingsRow
            label={t("appearance.codeFontFamilyTitle")}
            hint={t("appearance.codeFontFamilyDesc")}
            control={
              <Input
                testID="settings-code-font-family"
                size="sm"
                class="w-48"
                value={codeFontFamily()}
                placeholder={t("appearance.codeFontFamilyPlaceholder")}
                accessibilityLabel={t("appearance.codeFontFamilyTitle")}
                onChange={({ value }) => setCodeFontFamily(value)}
              />
            }
          />
          <SettingsRow
            label={t("appearance.codeFontSizeTitle")}
            hint={t("appearance.codeFontSizeDesc")}
            labelAccessory={
              <Badge testID="settings-code-font-size-value" variant="outline" size="sm">
                {() => `${activeCodeSize()}px`}
              </Badge>
            }
            control={
              <View class="flex-row items-center gap-2">
                <View class="w-44">
                  <SteppedSlider
                    testID="settings-code-font-size-slider"
                    options={CODE_SIZE_OPTIONS}
                    value={String(codeFontSize())}
                    accessibilityLabel={t("appearance.codeFontSizeTitle")}
                    onPreviewChange={(val) =>
                      codeSizePreview.set(val !== null ? Number(val) : null)
                    }
                    onChange={({ value }) => {
                      const n = Number(value);
                      codeSizeDraft.set(null);
                      if (Number.isFinite(n)) setCodeFontSize(n);
                    }}
                  />
                </View>
                <Input
                  testID="settings-code-font-size"
                  size="sm"
                  class="w-14"
                  value={codeSizeDraft() ?? String(codeFontSize())}
                  accessibilityLabel={t("appearance.codeFontSizeTitle")}
                  onChange={({ value }) => {
                    codeSizeDraft.set(value);
                    const n = Number(value.trim());
                    if (Number.isFinite(n) && n >= 9 && n <= 22) {
                      setCodeFontSize(Math.round(n));
                      codeSizeDraft.set(null);
                    }
                  }}
                />
              </View>
            }
          />
        </SettingsCard>
      </SettingsSection>

      {/* 3. Layout */}
      <SettingsSection title={t("appearance.layoutHeading")}>
        <SettingsCard>
          <SettingsRow
            label={t("appearance.contentWidthTitle")}
            hint={t("appearance.contentWidthDesc")}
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
        </SettingsCard>
      </SettingsSection>

      {/* 4. Syntax & Live Preview */}
      <SettingsSection title={t("appearance.syntaxThemeTitle")}>
        <SettingsCard>
          <SettingsRow
            label={t("appearance.syntaxThemeTitle")}
            hint={t("appearance.syntaxThemeDesc")}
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
        </SettingsCard>

        <SettingsCard testID="settings-appearance-live-preview">
          <View class="gap-3 p-4">
            <Text
              style={{
                fontSize: activeUiSize(),
                ...(uiFontFamily() ? { fontFamily: uiFontFamily() } : {}),
              }}
              class="font-medium text-foreground"
            >
              {t("appearance.previewUiSample")}
            </Text>
            <Text
              style={{ fontSize: activeContentSize() }}
              class="text-muted-foreground"
            >
              {t("appearance.previewProseSample")}
            </Text>
            {() => {
              const palette = SYNTAX_PREVIEW_PALETTES[syntaxTheme()];
              const codeStyle = {
                fontSize: activeCodeSize(),
                ...(codeFontFamily() ? { fontFamily: codeFontFamily() } : {}),
              };
              const found = SYNTAX_THEME_OPTIONS.find((o) => o.id === syntaxTheme());
              const label = found
                ? t(found.labelKey as Parameters<typeof t>[0])
                : syntaxTheme();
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
                    <StatusPill size="sm" tone="info">
                      {label}
                    </StatusPill>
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
        </SettingsCard>
      </SettingsSection>
    </View>
  );
}
