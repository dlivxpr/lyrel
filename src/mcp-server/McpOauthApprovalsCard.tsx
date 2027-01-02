import { Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import type {
  McpServerApprovalCodeCreateResultDto,
  McpServerApprovalDto,
} from "lyrel-native";
import { Badge, Button, SettingsCard, SettingsSection } from "../ui";
import { renderMcpPermissionMatrix } from "./McpTokenCreateDialog";
import type { DaemonPermission } from "./permissions";

export interface McpOauthApprovalsCardProps {
  approvals: readonly McpServerApprovalDto[];
  approvalBusyId: string | null;
  getApprovalPermissions: (approvalId: string) => DaemonPermission[];
  setApprovalPermissions: (approvalId: string, next: DaemonPermission[]) => void;
  onDecideApproval: (approval: McpServerApprovalDto, decision: "approve" | "deny") => void;
  // Pre-authorized approval code generator
  approvalCodePermissions: DaemonPermission[];
  approvalCodeError: string | null;
  approvalCodeCreating: boolean;
  generatedApprovalCode: McpServerApprovalCodeCreateResultDto | null;
  copiedKey: string | null;
  onApprovalCodePermissionsChange: (next: DaemonPermission[]) => void;
  onCreateApprovalCode: () => void;
  onCopy: (key: string, value: string) => void;
  onDismissApprovalCode: () => void;
}

export function McpOauthApprovalsCard(props: McpOauthApprovalsCardProps): JSX.Element {
  return (
    <View class="gap-6">
      {/* Live OAuth Approval Queue */}
      <SettingsSection
        title={t("mcpServer.approvals.heading")}
        info={t("mcpServer.approvals.desc")}
      >
        <SettingsCard>
          {() => {
            const approvals = props.approvals;
            if (approvals.length === 0) {
              return (
                <View class="px-4 py-3.5">
                  <Text testID="mcp-approvals-empty" class="text-xs text-muted-foreground">
                    {t("mcpServer.approvals.empty")}
                  </Text>
                </View>
              );
            }
            return approvals.map((approval) => (
              <View
                testID={`mcp-approval-row-${approval.id}`}
                class="gap-2.5 border-b border-border px-4 py-3.5 last:border-b-0"
              >
                <View class="flex-row flex-wrap items-center justify-between gap-2">
                  <View class="min-w-0 flex-1 gap-0.5">
                    <Text class="text-xs font-semibold text-foreground">
                      {t("mcpServer.approvals.clientLabel", { name: approval.clientName })}
                    </Text>
                    <Text class="text-xs text-muted-foreground">
                      {t("mcpServer.approvals.redirectLabel", {
                        host: approval.redirectHost,
                      })}
                    </Text>
                    <Text class="text-xs text-muted-foreground tabular-nums">
                      {t("mcpServer.approvals.expiresAt", { time: approval.expiresAt })}
                    </Text>
                  </View>
                  <Badge testID={`mcp-approval-code-${approval.id}`} variant="info" size="md">
                    {approval.verificationCode}
                  </Badge>
                </View>

                {renderMcpPermissionMatrix(
                  `mcp-approval-${approval.id}`,
                  () => props.getApprovalPermissions(approval.id),
                  (next) => props.setApprovalPermissions(approval.id, next),
                )}

                <View class="flex-row flex-wrap justify-end gap-2">
                  <Button
                    testID={`mcp-approval-deny-${approval.id}`}
                    variant="outline"
                    size="sm"
                    disabled={props.approvalBusyId === approval.id}
                    onPress={() => props.onDecideApproval(approval, "deny")}
                  >
                    {t("mcpServer.approvals.denyAction")}
                  </Button>
                  <Button
                    testID={`mcp-approval-approve-${approval.id}`}
                    variant="primary"
                    size="sm"
                    loading={props.approvalBusyId === approval.id}
                    disabled={props.approvalBusyId === approval.id}
                    onPress={() => props.onDecideApproval(approval, "approve")}
                  >
                    {t("mcpServer.approvals.approveAction")}
                  </Button>
                </View>
              </View>
            ));
          }}
        </SettingsCard>
      </SettingsSection>

      {/* Pre-authorized Approval Code (XXXXX-XXXXX) */}
      <SettingsSection
        title={t("mcpServer.approvalCodes.heading")}
        info={t("mcpServer.approvalCodes.desc")}
      >
        <SettingsCard>
          <View class="gap-3 px-4 py-3.5">
            {renderMcpPermissionMatrix(
              "mcp-code",
              () => props.approvalCodePermissions,
              (next) => props.onApprovalCodePermissionsChange(next),
            )}

            {() =>
              props.approvalCodeError ? (
                <Text role="alert" class="text-xs text-destructive">
                  {props.approvalCodeError}
                </Text>
              ) : null
            }

            <View class="flex-row justify-end">
              <Button
                testID="mcp-approval-code-generate-btn"
                variant="outline"
                size="sm"
                loading={props.approvalCodeCreating}
                disabled={props.approvalCodeCreating}
                onPress={() => props.onCreateApprovalCode()}
              >
                {props.approvalCodeCreating
                  ? t("mcpServer.approvalCodes.generating")
                  : t("mcpServer.approvalCodes.generateAction")}
              </Button>
            </View>

            {() => {
              const created = props.generatedApprovalCode;
              if (!created) return null;
              return (
                <View
                  testID="mcp-approval-code-display"
                  class="gap-2 rounded-(--radius) border border-info/50 bg-info/10 p-3"
                >
                  <View class="flex-row flex-wrap items-center justify-between gap-2">
                    <View class="gap-0.5">
                      <Text class="text-xs font-medium text-foreground">
                        {t("mcpServer.approvalCodes.codeLabel")}
                      </Text>
                      <Text
                        testID="mcp-approval-code-value"
                        class="text-base font-mono font-semibold text-foreground tabular-nums"
                      >
                        {created.code}
                      </Text>
                      <Text class="text-xs text-muted-foreground tabular-nums">
                        {t("mcpServer.approvalCodes.expiresAt", { time: created.expiresAt })}
                      </Text>
                    </View>
                    <View class="flex-row items-center gap-1.5">
                      <Button
                        testID="mcp-approval-code-copy-btn"
                        variant="outline"
                        size="sm"
                        onPress={() => props.onCopy("approval-code", created.code)}
                      >
                        {() =>
                          props.copiedKey === "approval-code"
                            ? t("mcpServer.copied")
                            : props.copiedKey === "fail:approval-code"
                              ? t("mcpServer.copyFailed")
                              : t("mcpServer.copy")
                        }
                      </Button>
                      <Button
                        testID="mcp-approval-code-dismiss-btn"
                        variant="ghost"
                        size="sm"
                        onPress={() => props.onDismissApprovalCode()}
                      >
                        {t("mcpServer.dismiss")}
                      </Button>
                    </View>
                  </View>
                  <Text class="text-xs text-muted-foreground">
                    {t("mcpServer.approvalCodes.warning")}
                  </Text>
                </View>
              );
            }}
          </View>
        </SettingsCard>
      </SettingsSection>
    </View>
  );
}
