/**
 * Branch search/switch and new-branch creation section for [`GitOperationsPopover`].
 */
import { Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import {
  Button,
  Input,
  Select,
  Separator,
  Surface,
} from "../ui";

export interface GitBranchSectionProps {
  readonly currentBranch: () => string | null;
  readonly branchItems: () => Array<{ value: string; title: string }>;
  readonly newBranchName: () => string;
  readonly branchValidating: () => boolean;
  readonly branchValid: () => boolean | null;
  readonly branchValidationMessage: () => string | null;
  readonly busyOp: () => string | null;
  readonly reducedMotion: () => boolean;
  readonly onQueryChange: (query: string) => void;
  readonly onSwitchBranch: (branchName: string) => void;
  readonly onNewBranchNameChange: (value: string) => void;
  readonly onCreateBranch: () => void;
}

/**
 * Renders the searchable branch selector and live-validated new branch form.
 */
export function GitBranchSection(props: GitBranchSectionProps): JSX.Element {
  return (
    <Surface variant="card" class="gap-2 p-3">
      <Select
        testID="branch-select"
        searchable
        size="sm"
        items={props.branchItems()}
        value={props.currentBranch()}
        placeholder={t("editorPanel.branchSwitcher.selectPlaceholder")}
        searchPlaceholder={t("editorPanel.branchSwitcher.searchPlaceholder")}
        reducedMotion={props.reducedMotion()}
        onQueryChange={({ query }) => props.onQueryChange(query)}
        onChange={({ value }) => {
          if (value && value !== props.currentBranch()) {
            props.onSwitchBranch(value);
          }
        }}
      />

      <Separator class="my-1" />

      <Text class="text-xs font-medium text-foreground">
        {t("editorPanel.branchSwitcher.createHeading")}
      </Text>
      <View class="flex-row items-center gap-2">
        <Input
          testID="branch-create-input"
          size="sm"
          value={props.newBranchName()}
          invalid={props.branchValid() === false}
          placeholder={t("editorPanel.branchSwitcher.createPlaceholder")}
          onChange={({ value }) => props.onNewBranchNameChange(value)}
          class="flex-1"
        />
        <Button
          testID="branch-create-btn"
          size="sm"
          variant="primary"
          disabled={
            !props.newBranchName().trim() ||
            props.branchValid() === false ||
            props.branchValidating() ||
            Boolean(props.busyOp())
          }
          loading={props.busyOp() === "switch"}
          reducedMotion={props.reducedMotion()}
          onPress={props.onCreateBranch}
        >
          {t("editorPanel.branchSwitcher.createButton")}
        </Button>
      </View>
      {() =>
        props.branchValidating() ? (
          <Text testID="branch-validation-status" class="text-xs text-muted-foreground">
            {t("editorPanel.branchSwitcher.validating")}
          </Text>
        ) : props.branchValidationMessage() ? (
          <Text
            testID="branch-validation-status"
            class={`text-xs ${
              props.branchValid() === false ? "text-destructive" : "text-success"
            }`}
          >
            {props.branchValidationMessage()}
          </Text>
        ) : null
      }
    </Surface>
  );
}
