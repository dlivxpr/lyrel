import { cleanup, Clipboard, openUrl, signal, Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import {
  Button,
  currentDensity,
  HoverCard,
  Icon,
  Separator,
  type IconName,
} from "../ui";
import type { DirectoryWorkspaceView } from "../store/workspace_catalog_store";

export interface WorkspaceHoverCardProps {
  readonly workspace: DirectoryWorkspaceView;
  readonly disabled?: boolean;
  readonly children: JSX.Element;
}

function shortenPath(raw: string): string {
  const parts = raw.split(/[\\/]/).filter(Boolean);
  if (parts.length <= 3) return raw;
  return `…/${parts.slice(-3).join("/")}`;
}

function CopyableRow(props: {
  readonly icon: IconName;
  readonly value: string;
  readonly copyValue: string;
  readonly copyLabel: string;
  readonly testID: string;
}): JSX.Element {
  const copied = signal(false);
  const hovered = signal(false);
  let timer: ReturnType<typeof setTimeout> | null = null;

  cleanup(() => {
    if (timer !== null) {
      clearTimeout(timer);
      timer = null;
    }
  });

  const handleCopy = () => {
    void Clipboard.writeText(props.copyValue).catch(() => {});
    copied.set(true);
    if (timer !== null) clearTimeout(timer);
    timer = setTimeout(() => {
      copied.set(false);
      timer = null;
    }, 2000);
  };

  return (
    <Button
      testID={props.testID}
      variant="ghost"
      size="sm"
      accessibilityLabel={props.copyLabel}
      class="h-auto min-h-6 w-full justify-start rounded-none px-3 py-1 hover:bg-surface-2/60"
      onPress={handleCopy}
    >
      <View
        class="min-w-0 flex-1 flex-row items-center gap-1.5"
        onMouseEnter={() => hovered.set(true)}
        onMouseLeave={() => hovered.set(false)}
      >
        {() => (
          <Icon
            name={copied() ? "check" : hovered() ? "copy" : props.icon}
            size="xs"
            tone={copied() ? "success" : hovered() ? "foreground" : "muted-foreground"}
          />
        )}
        <Text
          class={`min-w-0 flex-1 truncate text-xs ${copied() || hovered() ? "text-foreground" : "text-muted-foreground"}`}
        >
          {props.value}
        </Text>
      </View>
    </Button>
  );
}

/**
 * Desktop hover preview card (`260pt` wide) showing Workspace title, PR badge,
 * DiffStat, Host label, copyable Branch & path, and CI checks summary.
 */
export function WorkspaceHoverCard(props: WorkspaceHoverCardProps): JSX.Element {
  if (currentDensity().family === "mobile") {
    return props.children;
  }

  return (
    <HoverCard
      testID="workspace-hover-card"
      placement="right"
      align="start"
      openDelay={600}
      closeDelay={300}
      offset={8}
      open={props.disabled ? false : null}
      popupClass="w-[260px] rounded-lg border border-border-accent bg-surface-1 p-0 pt-2 shadow-lg"
      trigger={props.children}
    >
      <View class="min-w-0">
        {/* Title header */}
        <View class="px-3 pb-2">
          <Text
            testID="hover-card-workspace-name"
            class="truncate text-sm font-normal text-foreground"
          >
            {props.workspace.title ?? props.workspace.displayName}
          </Text>
        </View>

        {/* PR badge if available */}
        {props.workspace.changeRequest ? (
          <View class="flex-row items-center gap-1.5 px-3 pb-2">
            <Icon name="git-pull-request" size="xs" tone="muted-foreground" />
            <Text class="text-xs text-muted-foreground tabular-nums">
              #{props.workspace.changeRequest.number}
            </Text>
          </View>
        ) : null}

        {/* Diff stat if non-empty */}
        {props.workspace.diffStat &&
        (props.workspace.diffStat.additions > 0 || props.workspace.diffStat.deletions > 0) ? (
          <View class="flex-row items-center gap-1.5 px-3 pb-2">
            <Icon name="file-diff" size="xs" tone="muted-foreground" />
            <View class="flex-row items-center gap-1">
              <Text class="text-xs tabular-nums text-success">
                +{props.workspace.diffStat.additions}
              </Text>
              <Text class="text-xs tabular-nums text-destructive">
                −{props.workspace.diffStat.deletions}
              </Text>
            </View>
          </View>
        ) : null}

        {/* Host row */}
        <View class="flex-row items-center gap-1.5 px-3 pb-2">
          <Icon name="server" size="xs" tone="muted-foreground" />
          <Text
            testID="hover-card-workspace-host"
            class="min-w-0 flex-1 truncate text-xs text-muted-foreground"
          >
            {props.workspace.hostLabel}
          </Text>
        </View>

        {/* Copyable Branch */}
        {props.workspace.branch ? (
          <CopyableRow
            testID="hover-card-workspace-branch"
            icon="git-branch"
            value={props.workspace.branch}
            copyValue={props.workspace.branch}
            copyLabel={t("workspace.hoverCard.copyBranchName")}
          />
        ) : null}

        {/* Copyable Directory Path */}
        {props.workspace.cwd ? (
          <CopyableRow
            testID="hover-card-workspace-cwd"
            icon="folder"
            value={shortenPath(props.workspace.cwd)}
            copyValue={props.workspace.cwd}
            copyLabel={t("workspace.hoverCard.copyPath")}
          />
        ) : null}

        {/* Checks summary footer */}
        {props.workspace.checksStatus ? (
          <>
            <Separator />
            <View class="flex-row items-center justify-between gap-2 px-3 py-1.5">
              <View class="flex-row items-center gap-1.5">
                <Icon
                  name={
                    props.workspace.checksStatus === "success"
                      ? "check-circle"
                      : props.workspace.checksStatus === "failure"
                        ? "alert-circle"
                        : "clock"
                  }
                  size="xs"
                  tone={
                    props.workspace.checksStatus === "success"
                      ? "success"
                      : props.workspace.checksStatus === "failure"
                        ? "destructive"
                        : "warning"
                  }
                />
                <Text class="text-xs text-muted-foreground">
                  {props.workspace.checksStatus === "success"
                    ? t("shell.sidebar.checksPassed")
                    : props.workspace.checksStatus === "failure"
                      ? t("shell.sidebar.checksFailed")
                      : t("shell.sidebar.checksPending")}
                </Text>
              </View>
            </View>
          </>
        ) : (
          <View class="h-1" />
        )}
      </View>
    </HoverCard>
  );
}

export { openUrl as hoverCardOpenExternalUrl };
