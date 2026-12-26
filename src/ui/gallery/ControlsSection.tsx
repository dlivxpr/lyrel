import { signal, Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import {
  Button,
  Checkbox,
  Combobox,
  Field,
  IconButton,
  Input,
  Radio,
  RadioGroup,
  Select,
  ShortcutInput,
  Switch,
  Textarea,
  Toggle,
  ToggleGroup,
} from "../controls";

const GALLERY_MODEL_ITEMS = [
  { value: "claude-sonnet", title: "Claude Sonnet", group: "Anthropic" },
  { value: "claude-opus", title: "Claude Opus", group: "Anthropic" },
  { value: "gpt-5", title: "GPT-5", group: "OpenAI" },
  { value: "codex-mini", title: "Codex Mini", group: "OpenAI" },
  { value: "legacy", title: "Legacy Model", disabled: true, group: "Deprecated" },
];

const GALLERY_PROVIDER_ITEMS = [
  { value: "claude", title: "Claude Code" },
  { value: "codex", title: "Codex" },
  { value: "copilot", title: "Copilot" },
  { value: "opencode", title: "OpenCode" },
  { value: "pi", title: "Pi" },
  { value: "omp", title: "OMP" },
];

/**
 * Interactive showcase of all 12 Slice 0 action, input, form-field, and
 * selection controls across variants, sizes, and states.
 */
export function ControlsSection(): JSX.Element {
  const workspaceDraft = signal("");
  const workspaceSaved = signal("");
  const fieldLoading = signal(false);
  const notesDraft = signal("");
  const policyChecked = signal(true);
  const mixedChecked = signal(true);
  const checkUsage = signal(true);
  const modeValue = signal("planning");
  const viewMode = signal("list");
  const formatFlags = signal<string[]>(["bold"]);
  const selectedModel = signal<string | null>("claude-sonnet");
  const selectedProviders = signal<string[]>(["claude"]);
  const comboLoading = signal(false);
  const commandShortcut = signal("ctrl+k");

  const handleFieldSubmit = () => {
    const trimmed = workspaceDraft().trim();
    if (!trimmed) return;
    fieldLoading.set(true);
    workspaceSaved.set(trimmed);
    fieldLoading.set(false);
  };

  return (
    <View testID="gallery-controls-section" class="gap-3">
      <Text role="header" class="text-sm font-semibold text-foreground">
        {t("gallery.sections.controls")}
      </Text>

      <View class="gap-3 rounded-(--radius) border border-border bg-card p-3">
        <Text class="text-xs font-medium text-muted-foreground">
          {t("gallery.controlsGallery.buttonsHeading")}
        </Text>
        <View class="flex-row flex-wrap items-center gap-2">
          <Button testID="gallery-btn-primary" variant="primary">
            {t("gallery.controlsGallery.variantPrimary")}
          </Button>
          <Button testID="gallery-btn-secondary" variant="secondary">
            {t("gallery.controlsGallery.variantSecondary")}
          </Button>
          <Button testID="gallery-btn-outline" variant="outline">
            {t("gallery.controlsGallery.variantOutline")}
          </Button>
          <Button testID="gallery-btn-ghost" variant="ghost">
            {t("gallery.controlsGallery.variantGhost")}
          </Button>
          <Button testID="gallery-btn-destructive" variant="destructive">
            {t("gallery.controlsGallery.variantDestructive")}
          </Button>
        </View>
        <View class="flex-row flex-wrap items-center gap-2">
          <Button variant="secondary" selected>
            {t("gallery.controlsGallery.stateSelected")}
          </Button>
          <Button variant="primary" disabled>
            {t("gallery.controlsGallery.stateDisabled")}
          </Button>
          <Button variant="primary" loading>
            {t("gallery.controlsGallery.stateLoading")}
          </Button>
          <Button variant="outline" size="sm">
            {t("gallery.controlsGallery.sizeSmall")}
          </Button>
          <Button variant="outline" size="md">
            {t("gallery.controlsGallery.sizeMedium")}
          </Button>
          <Button variant="outline" size="lg">
            {t("gallery.controlsGallery.sizeLarge")}
          </Button>
        </View>
        <View class="flex-row flex-wrap items-center gap-2">
          <IconButton
            icon="plus"
            variant="primary"
            size="sm"
            accessibilityLabel={t("gallery.controlsGallery.iconAddLabel")}
          />
          <IconButton
            icon="settings"
            variant="outline"
            size="md"
            accessibilityLabel={t("gallery.controlsGallery.iconSettingsLabel")}
          />
          <IconButton
            icon="trash"
            variant="destructive"
            size="lg"
            accessibilityLabel={t("gallery.controlsGallery.iconDeleteLabel")}
          />
          <IconButton
            icon="settings"
            variant="ghost"
            size="md"
            disabled
            accessibilityLabel={t("gallery.controlsGallery.stateDisabled")}
          />
          <IconButton
            icon="settings"
            variant="secondary"
            size="md"
            loading
            accessibilityLabel={t("gallery.controlsGallery.stateLoading")}
          />
        </View>
      </View>

      <View class="gap-3 rounded-(--radius) border border-border bg-card p-3">
        <Text class="text-xs font-medium text-muted-foreground">
          {t("gallery.controlsGallery.inputsHeading")}
        </Text>
        <Field
          testID="gallery-field-workspace"
          label={t("gallery.controlsGallery.workspaceLabel")}
          required
          description={t("gallery.controlsGallery.workspaceDescription")}
          error={
            workspaceDraft().trim().length === 0
              ? t("gallery.controlsGallery.workspaceError")
              : undefined
          }
          loading={fieldLoading()}
          onSubmit={handleFieldSubmit}
        >
          {({ submit, pending }) => (
            <View class="flex-row flex-wrap items-center gap-2">
              <Input
                testID="gallery-input-workspace"
                value={workspaceDraft()}
                placeholder={t("gallery.controlsGallery.workspacePlaceholder")}
                accessibilityLabel={t("gallery.controlsGallery.workspaceLabel")}
                onChange={({ value }) => workspaceDraft.set(value)}
                onSubmit={submit}
                class="min-w-48 flex-1"
              />
              <Button
                testID="gallery-btn-save-workspace"
                variant="primary"
                loading={pending()}
                onPress={submit}
              >
                {t("gallery.controlsGallery.workspaceSubmit")}
              </Button>
            </View>
          )}
        </Field>
        {() =>
          workspaceSaved() ? (
            <Text class="text-xs text-success">
              {t("gallery.controlsGallery.workspaceSubmitted", { value: workspaceSaved() })}
            </Text>
          ) : null
        }
        <View class="flex-row flex-wrap gap-2">
          <Input
            readonly
            value={t("gallery.controlsGallery.readonlyPlaceholder")}
            accessibilityLabel={t("gallery.controlsGallery.readonlyPlaceholder")}
            class="min-w-40 flex-1"
          />
          <Input
            masked
            defaultValue="secret-token-value"
            placeholder={t("gallery.controlsGallery.maskedPlaceholder")}
            accessibilityLabel={t("gallery.controlsGallery.maskedPlaceholder")}
            class="min-w-40 flex-1"
          />
          <Input
            invalid
            defaultValue={t("gallery.controlsGallery.invalidSample")}
            accessibilityLabel={t("gallery.controlsGallery.invalidSample")}
            class="min-w-40 flex-1"
          />
        </View>
        <Textarea
          testID="gallery-textarea-notes"
          value={notesDraft()}
          placeholder={t("gallery.controlsGallery.notesPlaceholder")}
          accessibilityLabel={t("gallery.controlsGallery.notesLabel")}
          onChange={({ value }) => notesDraft.set(value)}
        />
      </View>

      <View class="gap-3 rounded-(--radius) border border-border bg-card p-3">
        <Text class="text-xs font-medium text-muted-foreground">
          {t("gallery.controlsGallery.selectionHeading")}
        </Text>
        <View class="flex-row flex-wrap items-center gap-4">
          <Checkbox
            testID="gallery-checkbox-policy"
            checked={policyChecked()}
            onChange={({ checked }) => policyChecked.set(checked)}
          >
            {t("gallery.controlsGallery.checkboxLabel")}
          </Checkbox>
          <Checkbox
            checked={false}
            indeterminate={mixedChecked()}
            onChange={({ checked }) => {
              mixedChecked.set(false);
              policyChecked.set(checked);
            }}
          >
            {t("gallery.controlsGallery.checkboxMixedLabel")}
          </Checkbox>
          <Checkbox checked disabled>
            {t("gallery.controlsGallery.checkboxDisabledLabel")}
          </Checkbox>
        </View>

        <View class="flex-row flex-wrap items-center gap-4">
          <Switch
            testID="gallery-switch-usage"
            checked={checkUsage()}
            onChange={({ checked }) => checkUsage.set(checked)}
          >
            {t("gallery.controlsGallery.switchLabel")}
          </Switch>
          <Switch checked={false} disabled>
            {t("gallery.controlsGallery.switchDisabledLabel")}
          </Switch>
        </View>

        <RadioGroup
          testID="gallery-radio-mode"
          axis="horizontal"
          accessibilityLabel={t("gallery.controlsGallery.radioGroupLabel")}
          value={modeValue()}
          onChange={({ value }) => modeValue.set(value)}
        >
          <Radio value="planning">{t("gallery.modes.planning")}</Radio>
          <Radio value="moderate">{t("gallery.modes.moderate")}</Radio>
          <Radio value="dangerous">{t("gallery.modes.dangerous")}</Radio>
        </RadioGroup>

        <View class="flex-row flex-wrap items-center gap-3">
          <ToggleGroup
            testID="gallery-toggle-view"
            axis="horizontal"
            value={viewMode()}
            onChange={({ value }) => viewMode.set(value)}
          >
            <Toggle value="list">{t("gallery.controlsGallery.toggleList")}</Toggle>
            <Toggle value="grid">{t("gallery.controlsGallery.toggleGrid")}</Toggle>
            <Toggle value="split">{t("gallery.controlsGallery.toggleSplit")}</Toggle>
          </ToggleGroup>

          <ToggleGroup
            testID="gallery-toggle-format"
            axis="horizontal"
            multiple
            value={formatFlags()}
            onChange={({ value }) => formatFlags.set(value)}
          >
            <Toggle value="bold">{t("gallery.controlsGallery.toggleBold")}</Toggle>
            <Toggle value="italic">{t("gallery.controlsGallery.toggleItalic")}</Toggle>
          </ToggleGroup>
        </View>
      </View>

      <View class="gap-3 rounded-(--radius) border border-border bg-card p-3">
        <Text class="text-xs font-medium text-muted-foreground">
          {t("gallery.controlsGallery.pickersHeading")}
        </Text>
        <View class="flex-row flex-wrap items-center gap-3">
          <View class="min-w-52 flex-1 gap-1">
            <Text class="text-xs font-medium text-muted-foreground">
              {t("gallery.controlsGallery.selectLabel")}
            </Text>
            <Select
              testID="gallery-select-model"
              items={GALLERY_MODEL_ITEMS}
              value={selectedModel()}
              placeholder={t("gallery.controlsGallery.selectPlaceholder")}
              searchable
              searchPlaceholder={t("gallery.controlsGallery.selectSearchPlaceholder")}
              searchAccessibilityLabel={t("gallery.controlsGallery.selectSearchPlaceholder")}
              cleanable
              clearButtonAccessibilityLabel={t("gallery.controlsGallery.selectClearLabel")}
              accessibilityLabel={t("gallery.controlsGallery.selectLabel")}
              onChange={({ value }) => selectedModel.set(value)}
            />
          </View>

          <View class="min-w-52 flex-1 gap-1">
            <Text class="text-xs font-medium text-muted-foreground">
              {t("gallery.controlsGallery.comboboxLabel")}
            </Text>
            <Combobox
              testID="gallery-combobox-provider"
              items={GALLERY_PROVIDER_ITEMS}
              multiple
              value={selectedProviders()}
              loading={comboLoading()}
              cleanable
              clearButtonAccessibilityLabel={t("gallery.controlsGallery.comboboxClearLabel")}
              placeholder={t("gallery.controlsGallery.comboboxPlaceholder")}
              accessibilityLabel={t("gallery.controlsGallery.comboboxLabel")}
              onChange={({ value }) => selectedProviders.set(value)}
            />
          </View>

          <View class="min-w-44 gap-1">
            <Text class="text-xs font-medium text-muted-foreground">
              {t("gallery.controlsGallery.shortcutLabel")}
            </Text>
            <ShortcutInput
              testID="gallery-shortcut-input"
              value={commandShortcut()}
              placeholder={t("gallery.controlsGallery.shortcutPlaceholder")}
              accessibilityLabel={t("gallery.controlsGallery.shortcutLabel")}
              onChange={({ value }) => commandShortcut.set(value)}
            />
          </View>
        </View>

        <View class="flex-row flex-wrap items-center justify-between gap-2">
          <Text testID="gallery-picker-summary" class="text-xs text-muted-foreground">
            {t("gallery.controlsGallery.selectedSummary", {
              model: selectedModel() ?? t("gallery.controlsGallery.noneValue"),
              providers:
                selectedProviders().length > 0
                  ? selectedProviders().join(", ")
                  : t("gallery.controlsGallery.noneValue"),
              shortcut: commandShortcut() || t("gallery.controlsGallery.noneValue"),
            })}
          </Text>
          <Button
            variant="outline"
            size="sm"
            onPress={() => comboLoading.update((loading) => !loading)}
          >
            {t("gallery.controlsGallery.comboboxLoadingToggle")}
          </Button>
        </View>
      </View>
    </View>
  );
}
