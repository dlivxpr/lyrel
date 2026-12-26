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
import { ShortcutInput } from "./ShortcutInput";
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
  const radioValue = signal("plan");
  const toggleSingle = signal("list");
  const toggleMulti = signal<string[]>(["bold"]);
  const model = signal<string | null>(null);
  const selectEvents = signal<string[]>([]);
  const comboValues = signal<string[]>(["rust"]);
  const comboConfirmed = signal<string[]>([]);
  const comboLoading = signal(false);
  const shortcut = signal("ctrl+k");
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
          testID="input-masked"
          placeholder="API key"
          masked
          accessibilityLabel="Secret API key"
        />
        <Textarea
          testID="textarea-notes"
          value={notes()}
          placeholder="Add notes"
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
      </View>
    </Scroll>
  );
}

mount(() => <Window id="controls-fixture">{ControlsFixture}</Window>);
