/**
 * Commit (with optional AI-generated message) and stash save/list/pop sections
 * for [`GitOperationsPopover`].
 */
import { Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import type { StashEntrySummary } from "../editor/git_utils";
import {
  Button,
  Checkbox,
  Input,
  Surface,
} from "../ui";

export interface GitCommitStashSectionProps {
  readonly commitMessage: () => string;
  readonly stageAll: () => boolean;
  readonly stashMessage: () => string;
  readonly stashIncludeUntracked: () => boolean;
  readonly stashes: () => readonly StashEntrySummary[];
  readonly busyOp: () => string | null;
  readonly reducedMotion: () => boolean;
  readonly onCommitMessageChange: (value: string) => void;
  readonly onStageAllChange: (checked: boolean) => void;
  readonly onCommit: (forceAiMessage: boolean) => void;
  readonly onStashMessageChange: (value: string) => void;
  readonly onStashIncludeUntrackedChange: (checked: boolean) => void;
  readonly onStashSave: () => void;
  readonly onStashPop: (entry: StashEntrySummary) => void;
}

/**
 * Renders the Commit & AI Commit Message card and Stash save/list/pop card.
 */
export function GitCommitStashSection(props: GitCommitStashSectionProps): JSX.Element {
  return (
    <>
      {/* Commit & AI Commit Message */}
      <Surface variant="card" class="gap-2 p-3">
        <Text class="text-xs font-medium text-foreground">
          {t("editorPanel.branchSwitcher.commitHeading")}
        </Text>
        <Input
          testID="commit-message-input"
          size="sm"
          value={props.commitMessage()}
          placeholder={t("editorPanel.branchSwitcher.commitPlaceholder")}
          onChange={({ value }) => props.onCommitMessageChange(value)}
        />
        <Checkbox
          testID="commit-stage-all-checkbox"
          size="sm"
          checked={props.stageAll()}
          reducedMotion={props.reducedMotion()}
          onChange={({ checked }) => props.onStageAllChange(checked)}
        >
          {t("editorPanel.branchSwitcher.stageAllLabel")}
        </Checkbox>
        <View class="flex-row flex-wrap items-center gap-1.5">
          <Button
            testID="commit-submit-btn"
            size="sm"
            variant="primary"
            disabled={Boolean(props.busyOp())}
            loading={props.busyOp() === "commit"}
            reducedMotion={props.reducedMotion()}
            onPress={() => props.onCommit(false)}
          >
            {t("editorPanel.branchSwitcher.commitButton")}
          </Button>
          <Button
            testID="commit-ai-btn"
            size="sm"
            variant="secondary"
            disabled={Boolean(props.busyOp())}
            loading={props.busyOp() === "commit"}
            reducedMotion={props.reducedMotion()}
            onPress={() => props.onCommit(true)}
          >
            {t("editorPanel.branchSwitcher.aiCommitButton")}
          </Button>
        </View>
      </Surface>

      {/* Stash */}
      <Surface variant="card" class="gap-2 p-3">
        <Text class="text-xs font-medium text-foreground">
          {t("editorPanel.branchSwitcher.stashHeading")}
        </Text>
        <View class="flex-row items-center gap-2">
          <Input
            testID="stash-message-input"
            size="sm"
            value={props.stashMessage()}
            placeholder={t("editorPanel.branchSwitcher.stashPlaceholder")}
            onChange={({ value }) => props.onStashMessageChange(value)}
            class="flex-1"
          />
          <Button
            testID="stash-save-btn"
            size="sm"
            variant="outline"
            disabled={Boolean(props.busyOp())}
            loading={props.busyOp() === "stash-save"}
            reducedMotion={props.reducedMotion()}
            onPress={props.onStashSave}
          >
            {t("editorPanel.branchSwitcher.stashSaveButton")}
          </Button>
        </View>
        <Checkbox
          testID="stash-untracked-checkbox"
          size="sm"
          checked={props.stashIncludeUntracked()}
          reducedMotion={props.reducedMotion()}
          onChange={({ checked }) => props.onStashIncludeUntrackedChange(checked)}
        >
          {t("editorPanel.branchSwitcher.includeUntrackedLabel")}
        </Checkbox>

        {() =>
          props.stashes().length === 0 ? (
            <Text testID="stash-empty" class="text-xs text-muted-foreground">
              {t("editorPanel.branchSwitcher.stashEmpty")}
            </Text>
          ) : (
            <View testID="stash-list" class="gap-1.5">
              {() =>
                props.stashes().map((entry) => (
                  <View
                    testID={`stash-entry-${entry.index}`}
                    class="flex-row items-center justify-between gap-2 rounded-(--radius) border border-border bg-muted/40 px-2 py-1.5"
                  >
                    <View class="flex-1 gap-0.5">
                      <Text class="font-mono text-xs font-medium text-foreground">
                        {entry.ref}
                      </Text>
                      <Text class="text-xs text-muted-foreground">{entry.message}</Text>
                    </View>
                    <Button
                      testID={`stash-pop-${entry.index}`}
                      size="sm"
                      variant="outline"
                      disabled={Boolean(props.busyOp())}
                      reducedMotion={props.reducedMotion()}
                      onPress={() => props.onStashPop(entry)}
                    >
                      {t("editorPanel.branchSwitcher.stashPopButton")}
                    </Button>
                  </View>
                ))
              }
            </View>
          )
        }
      </Surface>
    </>
  );
}
