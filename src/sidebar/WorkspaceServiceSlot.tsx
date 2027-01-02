import { View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import { workspaceServiceHealthSummary } from "../automation/scripts";
import { resolveSidebarWorkspaceLeadingState } from "../store/sidebar_view_store";
import { workspaceAttentionSignal } from "../store/workspace_attention_store";
import type { DirectoryWorkspaceView } from "../store/workspace_catalog_store";
import { Icon, StatusRing } from "../ui";

/** Single-slot leading indicator rendered on each Sidebar **Workspace** row. */
export function WorkspaceServiceSlot(props: {
  rowId: string;
  hostId: string;
  workspaceId: string;
  fallbackHealth: DirectoryWorkspaceView["serviceHealth"];
  workspace?: DirectoryWorkspaceView;
}): JSX.Element {
  const attention = workspaceAttentionSignal(props.hostId, props.workspaceId);
  return (
    <>
      {() => {
        const liveHealth = workspaceServiceHealthSummary(
          props.workspaceId,
          props.hostId,
        );
        const fallback = props.fallbackHealth;
        const effective =
          liveHealth !== "idle"
            ? liveHealth
            : fallback === "error"
              ? "unhealthy"
              : fallback === "warning"
                ? "pending"
                : fallback;
        const att = attention();
        const leadingState = props.workspace
          ? resolveSidebarWorkspaceLeadingState(props.workspace, att)
          : att.attentionReason === "permission_request"
            ? "needs_input"
            : att.attentionReason === "error"
              ? "failed"
              : att.unread || att.attentionReason === "finished"
                ? "unread"
                : "idle";

        const ariaLabel =
          effective === "unhealthy"
            ? t("scripts.sidebar.unhealthyAlert")
            : leadingState === "needs_input"
              ? t("sidebar.statusBucket.needsInput")
              : leadingState === "failed"
                ? t("sidebar.statusBucket.failed")
                : leadingState === "running"
                  ? t("sidebar.statusBucket.working")
                  : leadingState === "waiting"
                    ? t("sidebar.statusBucket.waiting")
                    : leadingState === "unread"
                      ? t("notifications.markUnread")
                      : effective === "pending"
                        ? t("scripts.sidebar.pendingStatus")
                        : effective === "healthy"
                          ? t("shell.sidebar.serviceHealthy")
                          : t("shell.sidebar.serviceIdle");

        return (
          <View
            testID={`${props.rowId}-service-slot`}
            accessibilityLabel={ariaLabel}
            class="size-4 shrink-0 items-center justify-center"
          >
            {effective === "unhealthy" ? (
              <Icon
                testID={`${props.rowId}-service-alert`}
                name="alert-triangle"
                size="sm"
                tone="destructive"
                accessibilityLabel={ariaLabel}
              />
            ) : leadingState === "needs_input" ? (
              <Icon
                testID={`${props.rowId}-status-needs-input`}
                name="circle-alert"
                size="sm"
                tone="warning"
                accessibilityLabel={ariaLabel}
              />
            ) : leadingState === "failed" ? (
              <Icon
                testID={`${props.rowId}-status-failed`}
                name="circle-x"
                size="sm"
                tone="destructive"
                accessibilityLabel={ariaLabel}
              />
            ) : leadingState === "running" ? (
              <View
                testID={`${props.rowId}-status-running`}
                accessibilityLabel={ariaLabel}
                class="items-center justify-center"
              >
                <StatusRing size="sm" />
              </View>
            ) : leadingState === "waiting" ? (
              <Icon
                testID={`${props.rowId}-status-waiting`}
                name="clock"
                size="sm"
                tone="warning"
                accessibilityLabel={ariaLabel}
              />
            ) : leadingState === "unread" ? (
              <View
                testID={`${props.rowId}-status-unread`}
                accessibilityLabel={ariaLabel}
                class="size-2 rounded-full bg-primary"
              />
            ) : (
              <View
                class={
                  effective === "healthy"
                    ? "size-1.5 rounded-full bg-status-dot-success"
                    : effective === "pending"
                      ? "size-1.5 rounded-full bg-status-dot-warning"
                      : "size-1.5 rounded-full bg-muted-foreground/45"
                }
              />
            )}
          </View>
        );
      }}
    </>
  );
}
