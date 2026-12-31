import { mount, Scroll, signal, Text, View } from "nsh";
import { Window } from "nsh/desktop";
import { Button } from "./Button";
import { Checkbox } from "./Checkbox";
import { Combobox } from "./Combobox";
import { Field } from "./Field";
import { IconButton } from "./IconButton";
import { Input } from "./Input";
import { Radio, RadioGroup } from "./RadioGroup";
import { Select } from "./Select";
import { SegmentedControl } from "./SegmentedControl";
import { ShortcutInput } from "./ShortcutInput";
import { SettingsCard, SettingsInput, SettingsSelect, SettingsSwitch } from "../settings";
import { SteppedSlider } from "./SteppedSlider";
import { Switch } from "./Switch";
import { Textarea } from "./Textarea";
import { Toggle, ToggleGroup } from "./ToggleGroup";

const MODEL_ITEMS = [
  { value: "claude-sonnet", title: "Claude Sonnet", group: "Anthropic" },
  { value: "claude-opus", title: "Claude Opus", group: "Anthropic" },
  { value: "gpt-5", title: "GPT-5", group: "OpenAI" },
  { value: "legacy-model", title: "Legacy Model", disabled: true, group: "Deprecated" },
];

const TAG_ITEMS = [
  { value: "rust", title: "Rust" },
  { value: "tsx", title: "TSX" },
  { value: "wasm", title: "WebAssembly" },
];

function ControlsFixture() {
  const pressCount = signal(0);
  const selected = signal(false);
  const iconClicks = signal(0);
  const name = signal("");
  const submittedName = signal("");
  const notes = signal("");
  const fieldPending = signal(false);
  const fieldSubmitCount = signal(0);
  const checked = signal(false);
  const mixed = signal(true);
  const switched = signal(false);
  const thinkingStep = signal("medium");
  const segmentVal = signal("a");
  const radioValue = signal("plan");
  const toggleSingle = signal("list");
  const toggleMulti = signal<string[]>(["bold"]);
  const model = signal<string | null>(null);
  const selectEvents = signal<string[]>([]);
  const comboValues = signal<string[]>(["rust"]);
  const comboConfirmed = signal<string[]>([]);
  const comboLoading = signal(false);
  const shortcut = signal("ctrl+k");
  const settingsSwitchChecked = signal(false);
  const settingsSelectVal = signal<string | null>("claude-sonnet");
  const settingsInputVal = signal("alpha");
  const settingsBusy = signal(false);
  const settingsError = signal<string | null>(null);
  let resolvePending: (() => void) | null = null;

  return (
    <Scroll testID="controls-scroll" class="flex-1 bg-background" fadingEdgeLength={12}>
      <View class="gap-4 p-4">
      <View class="flex-row flex-wrap items-center gap-2">
        <Button
          testID="btn-primary"
          variant="primary"
          size="md"
          onPress={() => pressCount.update((c) => c + 1)}
        >
          Save changes
        </Button>
        <Button
          testID="btn-toggle-selected"
          variant="secondary"
          size="sm"
          selected={selected()}
          onPress={() => selected.update((s) => !s)}
        >
          Filter
        </Button>
        <Button testID="btn-outline" variant="outline" size="lg">
          Outline
        </Button>
        <Button testID="btn-ghost" variant="ghost">
          Ghost
        </Button>
        <Button testID="btn-destructive" variant="destructive">
          Delete
        </Button>
        <Button
          testID="btn-disabled"
          variant="primary"
          disabled
          onPress={() => pressCount.update((c) => c + 10)}
        >
          Disabled action
        </Button>
        <Button
          testID="btn-loading"
          variant="primary"
          loading
          onPress={() => pressCount.update((c) => c + 100)}
        >
          Saving
        </Button>
        <IconButton
          testID="icon-btn-settings"
          icon="settings"
          variant="outline"
          size="md"
          accessibilityLabel="Open settings"
          onPress={() => iconClicks.update((c) => c + 1)}
        />
      </View>

      <Text testID="press-count" class="text-sm text-foreground">
        {`Press count: ${pressCount()}`}
      </Text>
      <Text testID="icon-clicks" class="text-sm text-foreground">
        {`Icon clicks: ${iconClicks()}`}
      </Text>

      <View class="gap-3">
        <Field
          testID="field-workspace"
          label="Workspace name"
          required
          description="Used as the display title."
          error={name().trim().length === 0 ? "Name is required" : undefined}
          loading={fieldPending()}
          onSubmit={() => {
            fieldSubmitCount.update((c) => c + 1);
            fieldPending.set(true);
            return new Promise<void>((resolve) => {
              resolvePending = () => {
                fieldPending.set(false);
                resolve();
              };
            });
          }}
        >
          {({ submit, pending }) => (
            <View class="gap-2">
              <Input
                testID="input-workspace"
                value={name()}
                placeholder="Enter workspace name"
                accessibilityLabel="Workspace name"
                onChange={({ value }) => name.set(value)}
                onSubmit={({ text }) => submittedName.set(text)}
              />
              <Button
                testID="btn-field-submit"
                variant="primary"
                loading={pending()}
                onPress={submit}
              >
                Submit workspace
              </Button>
            </View>
          )}
        </Field>
        <Button
          testID="btn-resolve-pending"
          variant="outline"
          size="sm"
          onPress={() => resolvePending?.()}
        >
          Finish pending
        </Button>
        <Input
          testID="input-readonly"
          value="Locked value"
          readonly
          accessibilityLabel="Readonly token"
        />
        <Input
          testID="input-ascii"
          placeholder="ASCII identifier"
          spellCheck={false}
          keyboardType="ascii-capable"
          accessibilityLabel="ASCII identifier"
        />
        <Input
          testID="input-masked"
          placeholder="API key"
          masked
          accessibilityLabel="Secret API key"
        />
        <Textarea
          testID="textarea-notes"
          value={notes()}
          placeholder="Add notes"
          spellCheck={false}
          keyboardType="ascii-capable"
          accessibilityLabel="Workspace notes"
          onChange={({ value }) => notes.set(value)}
        />
        <Text testID="input-status" class="text-sm text-foreground">
          {`Name: ${name()} | Submitted: ${submittedName()} | Notes: ${notes()} | FieldSubmits: ${fieldSubmitCount()}`}
        </Text>
      </View>

      <View class="gap-3">
        <View class="flex-row flex-wrap items-center gap-4">
          <Checkbox
            testID="chk-agree"
            checked={checked()}
            onChange={({ checked: next }) => checked.set(next)}
          >
            Accept terms
          </Checkbox>
          <Checkbox
            testID="chk-mixed"
            checked={false}
            indeterminate={mixed()}
            onChange={({ checked: next }) => {
              mixed.set(false);
              checked.set(next);
            }}
          >
            Select all
          </Checkbox>
          <Switch
            testID="sw-usage"
            checked={switched()}
            onChange={({ checked: next }) => switched.set(next)}
          >
            Check usage
          </Switch>
          <Switch testID="sw-disabled" checked disabled>
            Locked setting
          </Switch>
          <Switch testID="sw-unknown" checked={null} accessibilityLabel="Unknown switch" />
        </View>

        <View class="gap-2">
          <SteppedSlider
            testID="stepped-thinking"
            accessibilityLabel="Thinking effort"
            value={thinkingStep()}
            onChange={({ value }) => thinkingStep.set(value)}
            options={[
              { value: "low", label: "Low" },
              { value: "medium", label: "Medium" },
              { value: "high", label: "High" },
              { value: "max", label: "Max" },
            ]}
          />
          <SteppedSlider
            testID="stepped-disabled"
            accessibilityLabel="Disabled slider"
            disabled
            value="low"
            options={[
              { value: "low", label: "Low" },
              { value: "high", label: "High" },
            ]}
          />
          <SegmentedControl
            testID="segment-sm"
            size="sm"
            value={segmentVal()}
            onChange={({ value }) => segmentVal.set(value)}
            items={[
              { value: "a", label: "Alpha" },
              { value: "b", label: "Beta" },
            ]}
          />
          <Text testID="stepped-status" class="text-sm text-foreground">
            {`Thinking: ${thinkingStep()} | Segment: ${segmentVal()}`}
          </Text>
        </View>

        <RadioGroup
          testID="radio-mode"
          axis="horizontal"
          accessibilityLabel="Mode"
          value={radioValue()}
          onChange={({ value }) => radioValue.set(value)}
        >
          <Radio testID="radio-plan" value="plan">
            Planning
          </Radio>
          <Radio testID="radio-mod" value="moderate">
            Moderate
          </Radio>
          <Radio testID="radio-danger" value="dangerous" disabled>
            Dangerous
          </Radio>
        </RadioGroup>

        <View class="flex-row flex-wrap items-center gap-4">
          <ToggleGroup
            testID="toggle-view"
            axis="horizontal"
            value={toggleSingle()}
            onChange={({ value }) => toggleSingle.set(value)}
          >
            <Toggle testID="toggle-list" value="list">
              List view
            </Toggle>
            <Toggle testID="toggle-grid" value="grid">
              Grid view
            </Toggle>
          </ToggleGroup>

          <ToggleGroup
            testID="toggle-format"
            axis="horizontal"
            multiple
            value={toggleMulti()}
            onChange={({ value }) => toggleMulti.set(value)}
          >
            <Toggle testID="toggle-bold" value="bold">
              Bold
            </Toggle>
            <Toggle testID="toggle-italic" value="italic">
              Italic
            </Toggle>
          </ToggleGroup>
        </View>

        <Text testID="selection-status" class="text-sm text-foreground">
          {`Checked: ${checked()} | Mixed: ${mixed()} | Switch: ${switched()} | Radio: ${radioValue()} | View: ${toggleSingle()} | Format: ${toggleMulti().join(",")}`}
        </Text>
      </View>

      <View class="gap-3">
        <Select
          testID="select-model"
          items={MODEL_ITEMS}
          value={model()}
          placeholder="Choose a model"
          header={
            <View testID="select-model-header" class="border-b border-border px-2.5 py-1.5">
              <Text class="text-xs font-medium text-muted-foreground">Select Model</Text>
            </View>
          }
          searchable
          searchPlaceholder="Filter models"
          searchAccessibilityLabel="Search models"
          searchTestID="select-model-search"
          cleanable
          clearButtonAccessibilityLabel="Clear model"
          accessibilityLabel="Model"
          onChange={({ value }) => model.set(value)}
          onOpenChange={({ open, reason }) =>
            selectEvents.update((prev) => [...prev, `${open ? "open" : "close"}:${reason}`])
          }
        />

        <Combobox
          testID="combo-tags"
          inputTestID="combo-tags-input"
          items={TAG_ITEMS}
          multiple
          header={
            <View testID="combo-tags-header" class="border-b border-border px-2.5 py-1.5">
              <Text class="text-xs font-medium text-muted-foreground">Select Tags</Text>
            </View>
          }
          value={comboValues()}
          loading={comboLoading()}
          cleanable
          clearButtonAccessibilityLabel="Clear tags"
          placeholder="Add tags"
          accessibilityLabel="Tags"
          onChange={({ value }) => comboValues.set(value)}
          onConfirm={({ value }) => comboConfirmed.set(value)}
        />

        <Button
          testID="btn-toggle-combo-loading"
          variant="outline"
          size="sm"
          onPress={() => comboLoading.update((l) => !l)}
        >
          Toggle combo loading
        </Button>

        <ShortcutInput
          testID="shortcut-command"
          value={shortcut()}
          placeholder="Record shortcut"
          accessibilityLabel="Command palette shortcut"
          onChange={({ value }) => shortcut.set(value)}
        />

        <Text testID="picker-status" class="text-sm text-foreground">
          {`Model: ${model() ?? "none"} | Events: ${selectEvents().join(",")} | Tags: ${comboValues().join(",")} | Confirmed: ${comboConfirmed().join(",")} | Shortcut: ${shortcut()}`}
        </Text>
      </View>

      <View class="gap-3">
        <SettingsCard testID="settings-reactive-card" title="Reactive settings">
          <SettingsSwitch
            testID="settings-sw-reactive"
            label="Reactive toggle"
            checked={settingsSwitchChecked()}
            disabled={settingsBusy()}
            error={settingsError()}
            onChange={({ checked: next }) => settingsSwitchChecked.set(next)}
          />
          <SettingsSelect
            testID="settings-sel-reactive"
            label="Reactive select"
            items={MODEL_ITEMS}
            value={settingsSelectVal()}
            disabled={settingsBusy()}
            onChange={({ value }) => settingsSelectVal.set(value)}
          />
          <SettingsInput
            testID="settings-inp-reactive"
            label="Reactive input"
            value={settingsInputVal()}
            disabled={settingsBusy()}
            error={settingsError()}
            onChange={({ value }) => settingsInputVal.set(value)}
          />
        </SettingsCard>
        <View class="flex-row flex-wrap gap-2">
          <Button
            testID="btn-mutate-settings-props"
            variant="outline"
            size="sm"
            onPress={() => {
              settingsSwitchChecked.set(true);
              settingsSelectVal.set("gpt-5");
              settingsInputVal.set("beta");
              settingsError.set("Sync failed");
            }}
          >
            Mutate settings props
          </Button>
          <Button
            testID="btn-toggle-settings-busy"
            variant="outline"
            size="sm"
            onPress={() => settingsBusy.update((b) => !b)}
          >
            Toggle settings busy
          </Button>
        </View>
        <Text testID="settings-reactive-status" class="text-sm text-foreground">
          {`SettingsSwitch: ${settingsSwitchChecked()} | SettingsSelect: ${settingsSelectVal()} | SettingsInput: ${settingsInputVal()} | Busy: ${settingsBusy()}`}
        </Text>
      </View>
      </View>
    </Scroll>
  );
}

mount(() => <Window id="controls-fixture">{ControlsFixture}</Window>);
