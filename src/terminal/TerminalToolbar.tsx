import { Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import type { TerminalInfoDto, TerminalProfileDto } from "lyrel-native";
import { COMMAND_IDS, commandBus } from "../actions";
import {
  AI_CLI_TERMINAL_PRESETS,
  blockedKindIcon,
  extractTerminalProgramStatus,
  formatBlockedKindLabel,
  formatCompactCwdLabel,
  formatProgramStatusTooltip,
} from "../components/terminal_utils";
import {
  Badge,
  Button,
  Icon,
  IconButton,
  Menu,
  MenuItem,
  MenuSeparator,
  motionDuration,
  motionReducedDuration,
  Select,
  StatusPill,
  Tooltip,
} from "../ui";

export interface TerminalToolbarProps {
  isDesktop: boolean;
  isReducedMotion: boolean;
  profiles: readonly TerminalProfileDto[];
  selectedProfileId: string | null;
  activeTerminal: TerminalInfoDto | null;
  creating: boolean;
  sizeClaimed: boolean;
  focused: boolean;
  attentionReason: string | null;
  exitedInfo: { code: number | null } | null;
  findOpen: boolean;
  hasSplitHandler: boolean;
  hasCloseHandler: boolean;
  onSelectProfile: (profileId: string | null) => void;
  onCreateTerminal: (profileId?: string | null, launch?: { command?: string }) => void;
  onSplitTerminal: (direction: "right" | "down") => void;
  onClaimFocusAndSize: () => void;
  onPastePath: () => void;
  onToggleFind: () => void;
  onCopy: () => void;
  onCopyLastCommandOutput: () => void;
  onPaste: () => void;
  onClearBuffer: () => void;
  onKill: () => void;
  onClose: () => void;
}

export function TerminalToolbar(props: TerminalToolbarProps): JSX.Element {
  const profileItems = () =>
    props.profiles.map((p) => ({
      value: p.id,
      title: p.label,
    }));

  return (
    <View
      testID="terminal-toolbar"
      class="flex-row flex-wrap items-center justify-between gap-1.5 border-b border-border bg-card px-2 py-1"
    >
      <View class="flex-row flex-wrap items-center gap-1.5">
        <Icon name="terminal" size="sm" tone="muted-foreground" />
        <Select
          testID="terminal-profile-select"
          size={props.isDesktop ? "sm" : "md"}
          items={profileItems()}
          value={props.selectedProfileId}
          placeholder={t("terminal.profileLabel")}
          accessibilityLabel={t("terminal.profileLabel")}
          class="min-w-28"
          onChange={({ value }) => props.onSelectProfile(value)}
        />
        <Button
          testID="terminal-create-btn"
          variant="outline"
          size={props.isDesktop ? "sm" : "md"}
          loading={props.creating}
          onPress={() => props.onCreateTerminal(props.selectedProfileId)}
        >
          {t("terminal.createAction")}
        </Button>
        <Menu
          testID="terminal-ai-presets-menu"
          placement="bottom"
          align="start"
          reducedMotion={props.isReducedMotion}
          trigger={
            <View
              testID="terminal-ai-presets-trigger"
              role="button"
              accessibilityLabel={t("workspace.tabs.actions.terminalProfilesMenu")}
              class="h-8 flex-row items-center gap-1 rounded-md border border-border-accent bg-surface-1 px-2 hover:bg-muted/60 active:opacity-80"
            >
              <Icon name="sparkles" size="xs" tone="primary" />
              <Icon name="chevron-down" size="xs" tone="muted-foreground" />
            </View>
          }
        >
          {AI_CLI_TERMINAL_PRESETS.map((preset) => (
            <MenuItem
              testID={`terminal-ai-preset-${preset.id}`}
              icon="bot"
              reducedMotion={props.isReducedMotion}
              onSelect={() =>
                props.onCreateTerminal(props.selectedProfileId, { command: preset.command })
              }
            >
              {preset.label}
            </MenuItem>
          ))}
        </Menu>
        {props.hasSplitHandler ? (
          <IconButton
            testID="terminal-split-btn"
            icon="columns-2"
            size={props.isDesktop ? "sm" : "md"}
            variant="ghost"
            accessibilityLabel={t("workspace.tabs.actions.splitRight")}
            onPress={() => props.onSplitTerminal("right")}
          />
        ) : null}
        {() =>
          props.activeTerminal ? (
            <Button
              testID="terminal-claim-size-btn"
              variant={props.sizeClaimed ? "secondary" : "ghost"}
              size={props.isDesktop ? "sm" : "md"}
              onPress={() => props.onClaimFocusAndSize()}
            >
              {props.sizeClaimed ? t("terminal.ownerClaimed") : t("terminal.focusAction")}
            </Button>
          ) : null
        }
        {() => {
          const cwd = props.activeTerminal?.cwd?.trim() || null;
          const compact = formatCompactCwdLabel(cwd);
          if (!cwd || !compact) return null;
          return (
            <View
              tooltip={
                <Tooltip placement="bottom" reducedMotion={props.isReducedMotion}>
                  {t("terminal.cwdTooltip", { cwd })}
                </Tooltip>
              }
            >
              <View
                testID="terminal-cwd-chip"
                accessibilityLabel={t("terminal.cwdTooltip", { cwd })}
                class="max-w-52 flex-row items-center gap-1 rounded-md border border-border bg-surface-1 px-2 py-0.5"
              >
                <Icon name="folder" size="xs" tone="muted-foreground" />
                <Text class="min-w-0 truncate text-xs text-muted-foreground">{compact}</Text>
              </View>
            </View>
          );
        }}
      </View>

      <View class="flex-row flex-wrap items-center gap-1.5">
        {() =>
          props.activeTerminal ? (
            <Badge
              testID="terminal-size-owner-badge"
              variant={props.sizeClaimed ? "info" : "outline"}
              size="sm"
            >
              {props.sizeClaimed ? t("terminal.ownerClaimed") : t("terminal.ownerPassive")}
            </Badge>
          ) : null
        }
        <Badge
          testID="terminal-guard-badge"
          variant={props.focused ? "success" : "outline"}
          size="sm"
        >
          {props.focused ? t("terminal.guardActive") : t("terminal.guardInactive")}
        </Badge>
        {() => {
          const summary = extractTerminalProgramStatus(props.activeTerminal);
          if (!summary) return null;
          const blocked = summary.blockedKind ?? null;
          const blockedText = blocked ? formatBlockedKindLabel(blocked) : null;
          const progress = typeof summary.progress === "number" ? summary.progress : null;
          const tooltipText = formatProgramStatusTooltip(summary, blockedText);
          const barTransitionDuration = props.isReducedMotion
            ? motionReducedDuration.instant
            : motionDuration.fast;

          const wrapTooltip = (child: JSX.Element) =>
            tooltipText ? (
              <View
                tooltip={
                  <Tooltip placement="bottom" reducedMotion={props.isReducedMotion}>
                    {tooltipText}
                  </Tooltip>
                }
              >
                {child}
              </View>
            ) : (
              child
            );

          if (blocked || progress !== null) {
            return (
              <View class="flex-row items-center gap-1.5">
                {blocked && blockedText
                  ? wrapTooltip(
                      <StatusPill
                        testID="terminal-program-blocked-hint"
                        size="sm"
                        tone="warning"
                        icon={blockedKindIcon(blocked)}
                        accessibilityLabel={
                          tooltipText ??
                          t("terminal.programStatus.blockedA11y", { reason: blockedText })
                        }
                      >
                        {blockedText}
                      </StatusPill>,
                    )
                  : null}
                {progress !== null
                  ? wrapTooltip(
                      <View
                        testID="terminal-program-progress"
                        role="status"
                        accessibilityLabel={
                          tooltipText ??
                          t("terminal.programStatus.progressA11y", { progress })
                        }
                        class="flex-row items-center gap-1.5 rounded-full border border-border bg-surface-1 px-2 py-0.5"
                      >
                        <Icon
                          name="loader"
                          size="xs"
                          tone={blocked ? "warning" : "primary"}
                        />
                        <View class="h-1.5 w-10 overflow-hidden rounded-full bg-muted">
                          <View
                            testID="terminal-program-progress-bar"
                            class={
                              blocked
                                ? "h-full rounded-full bg-warning"
                                : "h-full rounded-full bg-primary"
                            }
                            style={{
                              width: `${progress}%`,
                              transitionDuration: barTransitionDuration,
                            }}
                          />
                        </View>
                        <Text class="text-xs font-medium tabular-nums text-foreground">
                          {t("terminal.programStatus.progressLabel", { progress })}
                        </Text>
                      </View>,
                    )
                  : null}
              </View>
            );
          }

          const compactLabel = summary.statusTitle ?? summary.programApp;
          if (!compactLabel) return null;
          const isWorking = summary.activityState === "working";
          return wrapTooltip(
            <View
              testID="terminal-program-status-chip"
              role="status"
              accessibilityLabel={tooltipText ?? compactLabel}
              class="max-w-44 flex-row items-center gap-1 rounded-full border border-border bg-surface-1 px-2 py-0.5"
            >
              <Icon
                name={isWorking ? "loader" : "check-circle"}
                size="xs"
                tone={isWorking ? "primary" : "muted-foreground"}
              />
              <Text class="min-w-0 truncate text-xs text-muted-foreground">{compactLabel}</Text>
            </View>,
          );
        }}
        {() => {
          const reason = props.attentionReason;
          if (!reason) return null;
          const summary = extractTerminalProgramStatus(props.activeTerminal);
          if (reason === "needs_input" && summary?.blockedKind) return null;
          return (
            <StatusPill
              testID="terminal-attention-pill"
              size="sm"
              dot
              tone={reason === "needs_input" ? "warning" : "info"}
            >
              {reason === "needs_input"
                ? t("terminal.attentionNeedsInput")
                : t("terminal.attentionFinished")}
            </StatusPill>
          );
        }}
        {() => {
          const exited = props.exitedInfo;
          if (!exited) return null;
          return (
            <Badge testID="terminal-exit-badge" variant="secondary" size="sm">
              {exited.code !== null
                ? t("terminal.exitedBadge", { code: exited.code })
                : t("terminal.exitedNoCode")}
            </Badge>
          );
        }}
        <IconButton
          testID="terminal-copy-last-output-btn"
          icon="file-text"
          size={props.isDesktop ? "sm" : "md"}
          variant="ghost"
          disabled={!props.activeTerminal}
          accessibilityLabel={t("terminal.copyLastCommandOutput")}
          onPress={() => props.onCopyLastCommandOutput()}
        />
        <IconButton
          testID="terminal-paste-path-btn"
          icon="copy"
          size={props.isDesktop ? "sm" : "md"}
          variant="ghost"
          disabled={!props.activeTerminal}
          accessibilityLabel={t("terminal.pastePathHint")}
          onPress={() => props.onPastePath()}
        />
        <IconButton
          testID="terminal-find-toggle-btn"
          icon="search"
          size={props.isDesktop ? "sm" : "md"}
          variant="ghost"
          selected={props.findOpen}
          accessibilityLabel={t("terminal.findToggle")}
          onPress={() => props.onToggleFind()}
        />
        <Menu
          testID="terminal-actions-menu"
          align="end"
          reducedMotion={props.isReducedMotion}
          trigger={
            <View
              testID="terminal-actions-menu-btn"
              role="button"
              focusable
              accessibilityLabel={t("workspaceHeader.moreActions")}
              class="size-7 items-center justify-center rounded-md hover:bg-surface-hover"
            >
              <Icon name="more-horizontal" size="sm" tone="muted-foreground" />
            </View>
          }
        >
          <MenuItem
            testID="terminal-toolbar-copy"
            icon="copy"
            reducedMotion={props.isReducedMotion}
            disabled={!props.activeTerminal}
            onSelect={() => props.onCopy()}
          >
            {t("terminal.accessory.copy")}
          </MenuItem>
          <MenuItem
            testID="terminal-toolbar-copy-last-command-output"
            icon="file-text"
            reducedMotion={props.isReducedMotion}
            disabled={!props.activeTerminal}
            onSelect={() => props.onCopyLastCommandOutput()}
          >
            {t("terminal.copyLastCommandOutput")}
          </MenuItem>
          <MenuItem
            testID="terminal-toolbar-paste"
            icon="clipboard-paste"
            reducedMotion={props.isReducedMotion}
            disabled={!props.activeTerminal}
            onSelect={() => props.onPaste()}
          >
            {t("terminal.accessory.paste")}
          </MenuItem>
          <MenuItem
            testID="terminal-toolbar-paste-path"
            icon="file"
            reducedMotion={props.isReducedMotion}
            disabled={!props.activeTerminal}
            onSelect={() => props.onPastePath()}
          >
            {t("terminal.pastePathHint")}
          </MenuItem>
          <MenuSeparator />
          <MenuItem
            testID="terminal-toolbar-clear"
            icon="rotate-ccw"
            reducedMotion={props.isReducedMotion}
            disabled={!props.activeTerminal}
            onSelect={() => props.onClearBuffer()}
          >
            {t("terminal.clearBuffer")}
          </MenuItem>
          <MenuItem
            testID="terminal-toolbar-find"
            icon="search"
            reducedMotion={props.isReducedMotion}
            onSelect={() => void commandBus.execute(COMMAND_IDS.terminalFind, "menu")}
          >
            {t("terminal.findToggle")}
          </MenuItem>
          {props.hasSplitHandler ? <MenuSeparator /> : null}
          {props.hasSplitHandler ? (
            <MenuItem
              testID="terminal-toolbar-split-right"
              icon="columns-2"
              reducedMotion={props.isReducedMotion}
              onSelect={() => props.onSplitTerminal("right")}
            >
              {t("terminal.splitVertical")}
            </MenuItem>
          ) : null}
          {props.hasSplitHandler ? (
            <MenuItem
              testID="terminal-toolbar-split-down"
              icon="rows-2"
              reducedMotion={props.isReducedMotion}
              onSelect={() => props.onSplitTerminal("down")}
            >
              {t("terminal.splitHorizontal")}
            </MenuItem>
          ) : null}
          <MenuSeparator />
          <MenuItem
            testID="terminal-toolbar-kill"
            icon="trash"
            destructive
            reducedMotion={props.isReducedMotion}
            disabled={!props.activeTerminal}
            onSelect={() => props.onKill()}
          >
            {t("terminal.killAction")}
          </MenuItem>
        </Menu>
        {() =>
          props.activeTerminal ? (
            <IconButton
              testID="terminal-kill-btn"
              icon="trash"
              size={props.isDesktop ? "sm" : "md"}
              variant="ghost"
              accessibilityLabel={t("terminal.killAction")}
              onPress={() => props.onKill()}
            />
          ) : null
        }
        {props.hasCloseHandler ? (
          <IconButton
            testID="terminal-close-pane-btn"
            icon="x"
            size={props.isDesktop ? "sm" : "md"}
            variant="ghost"
            accessibilityLabel={t("terminal.closePaneAction")}
            onPress={() => props.onClose()}
          />
        ) : null}
      </View>
    </View>
  );
}
