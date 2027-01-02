import { View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import { Icon, Menu, MenuItem } from "../ui";

export interface ComposerAddMenuProps {
  disabled?: boolean;
  onAttachPhoto?: () => void;
  onAttachFile?: () => void;
  onAttachIssueOrPr?: () => void;
  onNotice?: (message: string) => void;
}

/**
 * `+` action menu inside **Agent controls** for attaching images, issues/PRs, or local files.
 * Uses a bare focusable `View` trigger inside `Menu` to avoid nested-button double toggling.
 */
export function ComposerAddMenu(props: ComposerAddMenuProps): JSX.Element {
  return (
    <Menu
      testID="composer-plus-menu"
      placement="top"
      align="start"
      trigger={
        <View
          testID="composer-plus-menu-btn"
          role="button"
          focusable={!props.disabled}
          accessibilityLabel={t("settingsProviders.moreComposerActions")}
          class={`size-7 items-center justify-center rounded-full ${
            props.disabled ? "opacity-50" : "hover:bg-surface-2"
          }`}
        >
          <Icon name="plus" size="sm" tone="muted-foreground" />
        </View>
      }
    >
      <MenuItem
        testID="composer-plus-add-photo"
        icon="image"
        disabled={props.disabled || !(props.onAttachPhoto ?? props.onAttachFile)}
        onSelect={() => (props.onAttachPhoto ?? props.onAttachFile)?.()}
      >
        {t("composer.attachments.addImage")}
      </MenuItem>
      <MenuItem
        testID="composer-plus-add-issue-pr"
        icon="git-pull-request"
        disabled={props.disabled}
        onSelect={() =>
          (props.onAttachIssueOrPr ??
            (() => props.onNotice?.(t("composer.attachments.addIssueOrPr"))))()
        }
      >
        {t("composer.attachments.addIssueOrPr")}
      </MenuItem>
      <MenuItem
        testID="composer-plus-attach-file"
        icon="paperclip"
        disabled={props.disabled || !props.onAttachFile}
        onSelect={() => props.onAttachFile?.()}
      >
        {t("composer.attachments.addFile")}
      </MenuItem>
    </Menu>
  );
}
