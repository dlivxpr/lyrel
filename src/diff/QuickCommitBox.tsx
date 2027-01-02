/**
 * Inline quick-commit input bar rendered inside [`RecentCommitsDrawer`].
 */
import { View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import { Button, Input } from "../ui";

export interface QuickCommitBoxProps {
  readonly rootId: () => string;
  readonly commitMessage: () => string;
  readonly busy: () => boolean;
  readonly disabled: () => boolean;
  readonly onMessageChange: (value: string) => void;
  readonly onSubmit: () => void;
}

/**
 * Compact commit message input and submit button for [`ChangesSidePane`].
 */
export function QuickCommitBox(props: QuickCommitBoxProps): JSX.Element {
  return (
    <View class="flex-row items-center gap-1.5">
      <Input
        testID={`${props.rootId()}-commit-input`}
        size="sm"
        value={props.commitMessage()}
        placeholder={t("editorPanel.branchSwitcher.commitPlaceholder")}
        class="min-w-0 flex-1"
        onChange={({ value }) => props.onMessageChange(value)}
      />
      <Button
        testID={`${props.rootId()}-commit-submit-btn`}
        variant="primary"
        size="sm"
        loading={props.busy()}
        disabled={props.disabled()}
        onPress={props.onSubmit}
      >
        {t("workspace.git.actions.commit.label")}
      </Button>
    </View>
  );
}
