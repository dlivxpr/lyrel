/**
 * Empty state & creation form for a new **Change request** (PR/MR).
 */
import { Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import {
  Button,
  Checkbox,
  Empty,
  Field,
  Input,
  Separator,
  Surface,
  Textarea,
} from "../ui";

export interface CreateChangeRequestFormProps {
  /** Forge abbreviation (`"PR"` or `"MR"`). */
  readonly abbrev: () => string;
  /** Forge noun (`"pull request"` or `"merge request"`). */
  readonly noun: () => string;
  readonly title: () => string;
  readonly body: () => string;
  readonly base: () => string;
  readonly draft: () => boolean;
  readonly error: () => string | null;
  readonly busy: () => boolean;
  readonly onTitleChange: (value: string) => void;
  readonly onBodyChange: (value: string) => void;
  readonly onBaseChange: (value: string) => void;
  readonly onDraftChange: (checked: boolean) => void;
  readonly onSubmit: () => void;
}

/**
 * Renders the empty state and form card allowing the user to open a new
 * **Change request** when the current branch does not yet have one.
 */
export function CreateChangeRequestForm(props: CreateChangeRequestFormProps): JSX.Element {
  return (
    <Surface testID="forge-create-panel" variant="card" class="gap-3 border border-border-accent bg-surface-1 p-4">
      <Empty
        icon="git-branch"
        title={t("forgePanel.panel.emptyTitle")}
        description={t("forgePanel.panel.emptyDesc", { abbrev: props.abbrev() })}
      />
      <Separator />
      <Text role="header" class="text-xs font-semibold text-foreground">
        {t("forgePanel.create.heading", { abbrev: props.abbrev() })}
      </Text>
      <Field
        label={t("forgePanel.create.titleLabel")}
        error={props.error() ?? undefined}
        required
      >
        <Input
          testID="forge-create-title-input"
          size="sm"
          value={props.title()}
          placeholder={t("forgePanel.create.titlePlaceholder", { noun: props.noun() })}
          accessibilityLabel={t("forgePanel.create.titleLabel")}
          onChange={({ value }) => props.onTitleChange(value)}
        />
      </Field>
      <Field label={t("forgePanel.create.bodyLabel")}>
        <Textarea
          testID="forge-create-body-input"
          value={props.body()}
          placeholder={t("forgePanel.create.bodyPlaceholder")}
          accessibilityLabel={t("forgePanel.create.bodyLabel")}
          onChange={({ value }) => props.onBodyChange(value)}
        />
      </Field>
      <Field label={t("forgePanel.create.baseLabel")}>
        <Input
          testID="forge-create-base-input"
          size="sm"
          value={props.base()}
          placeholder={t("forgePanel.create.basePlaceholder")}
          accessibilityLabel={t("forgePanel.create.baseLabel")}
          onChange={({ value }) => props.onBaseChange(value)}
        />
      </Field>
      <Checkbox
        testID="forge-create-draft-checkbox"
        checked={props.draft()}
        size="sm"
        onChange={({ checked }) => props.onDraftChange(checked)}
      >
        {t("forgePanel.create.draftLabel")}
      </Checkbox>
      <View class="flex-row justify-end">
        <Button
          testID="forge-create-submit-btn"
          variant="primary"
          size="sm"
          disabled={props.busy()}
          loading={props.busy()}
          onPress={props.onSubmit}
        >
          {props.busy()
            ? t("forgePanel.create.submitting")
            : t("forgePanel.create.submit", { abbrev: props.abbrev() })}
        </Button>
      </View>
    </Surface>
  );
}
