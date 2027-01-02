import { Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import type {
  AccessAccountDto,
  AccessCredentialDto,
  AccessInvitationSummaryDto,
  DaemonSessionSummaryDto,
} from "lyrel-native";
import {
  Badge,
  Button,
  Icon,
  SettingsCard,
  SettingsCollapsibleRow,
  SettingsRow,
  SettingsSection,
} from "../ui";
import type { ActiveSessionEntry } from "./api";

export interface AccountsSessionsCardProps {
  readonly accounts: readonly AccessAccountDto[];
  readonly invitations: readonly AccessInvitationSummaryDto[];
  readonly liveClients: readonly DaemonSessionSummaryDto[];
  readonly activeSessions?: readonly ActiveSessionEntry[];
  readonly onRevokeAccount: (acc: AccessAccountDto) => void;
  readonly onRevokeCredential: (cred: AccessCredentialDto) => void;
  readonly onRevokeInvitation: (inv: AccessInvitationSummaryDto) => void;
  readonly onEvictSession: (sessionId: string) => void;
}

/** Authorized accounts, pending pairing invitations, and live connected client sessions. */
export function AccountsSessionsCard(props: AccountsSessionsCardProps): JSX.Element {
  return (
    <View class="gap-6">
      {/* Authorized Accounts & Enrolled Devices */}
      <SettingsSection title={t("devices.accounts.heading")}>
        {() => {
          const list = props.accounts;
          if (list.length === 0) {
            return (
              <SettingsCard>
                <View class="px-4 py-3.5">
                  <Text class="text-xs text-muted-foreground">
                    {t("devices.accounts.empty")}
                  </Text>
                </View>
              </SettingsCard>
            );
          }
          return (
            <SettingsCard>
              {list.map((acc) => (
                <SettingsCollapsibleRow
                  testID={`devices-account-row-${acc.id}`}
                  defaultExpanded
                  leading={
                    <Icon
                      name={acc.service ? "server" : "laptop"}
                      size="sm"
                      tone="muted-foreground"
                    />
                  }
                  label={acc.label}
                  hint={acc.id}
                  labelAccessory={
                    <Badge variant={acc.service ? "info" : "secondary"} size="sm">
                      {acc.service
                        ? t("devices.accounts.serviceBadge")
                        : t("devices.accounts.principalBadge")}
                    </Badge>
                  }
                  summary={acc.credentials?.length ? String(acc.credentials.length) : undefined}
                >
                  <View class="gap-3 px-4 py-3">
                    <View class="flex-row flex-wrap items-start justify-between gap-2">
                      <View
                        testID={`devices-account-permissions-${acc.id}`}
                        class="min-w-0 flex-1 flex-row flex-wrap gap-1"
                      >
                        {acc.permissions?.length ? (
                          acc.permissions.map((perm) => (
                            <Badge variant="outline" size="sm">
                              {perm}
                            </Badge>
                          ))
                        ) : (
                          <Text class="text-xs text-muted-foreground">
                            {t("devices.accounts.noPermissions")}
                          </Text>
                        )}
                      </View>
                      <Button
                        testID={`devices-revoke-account-${acc.id}`}
                        variant="destructive"
                        size="sm"
                        onPress={() => props.onRevokeAccount(acc)}
                      >
                        {t("devices.accounts.revokeAccount")}
                      </Button>
                    </View>

                    {acc.credentials?.length ? (
                      <View class="gap-1.5">
                        {acc.credentials.map((cred) => (
                          <View class="flex-row flex-wrap items-center justify-between gap-2 rounded-lg border border-border bg-surface-1 px-3 py-2">
                            <View class="min-w-0 flex-1 gap-0.5">
                              <View class="flex-row flex-wrap items-center gap-1.5">
                                <Icon name="lock" size="xs" tone="muted-foreground" />
                                <Text class="text-xs font-medium text-foreground">
                                  {cred.label}
                                </Text>
                                <Badge variant="secondary" size="sm">
                                  {cred.clientType || cred.alg}
                                </Badge>
                              </View>
                              <Text class="text-xs text-muted-foreground tabular-nums">
                                {t("devices.accounts.lastUsed", {
                                  time: cred.lastUsedAt || "—",
                                })}
                              </Text>
                            </View>
                            <Button
                              testID={`devices-revoke-credential-${cred.id}`}
                              variant="destructive"
                              size="sm"
                              onPress={() => props.onRevokeCredential(cred)}
                            >
                              {t("devices.accounts.revokeCredential")}
                            </Button>
                          </View>
                        ))}
                      </View>
                    ) : null}
                  </View>
                </SettingsCollapsibleRow>
              ))}
            </SettingsCard>
          );
        }}
      </SettingsSection>

      {/* Pending Invitations */}
      {() => {
        const list = props.invitations;
        if (list.length === 0) return null;
        return (
          <SettingsSection title={t("devices.invitations.heading")}>
            <SettingsCard>
              {list.map((inv) => (
                <SettingsRow
                  testID={`devices-invitation-row-${inv.id}`}
                  label={
                    inv.targetKind === "existing_account"
                      ? t("devices.invitations.targetExisting", {
                          id: inv.targetAccountId ?? inv.id,
                        })
                      : t("devices.invitations.targetNew", {
                          label: inv.targetLabel ?? inv.id,
                        })
                  }
                  hint={t("devices.invitations.expiresAt", { time: inv.expiresAt })}
                  control={
                    <Button
                      testID={`devices-revoke-invitation-${inv.id}`}
                      variant="destructive"
                      size="sm"
                      onPress={() => props.onRevokeInvitation(inv)}
                    >
                      {t("devices.invitations.revokeAction")}
                    </Button>
                  }
                />
              ))}
            </SettingsCard>
          </SettingsSection>
        );
      }}

      {/* Connected Clients (Live) */}
      <SettingsSection title={t("devices.sessions.heading")}>
        <SettingsCard testID="devices-connected-clients-card">
          {() => {
            const sessions: DaemonSessionSummaryDto[] =
              props.liveClients.length > 0
                ? [...props.liveClients]
                : (props.activeSessions ?? []).map((s) => ({
                    sessionId: s.sessionId,
                    clientId: s.sessionId,
                    clientType: s.clientType ?? "browser",
                    accountId: s.accountId,
                    name: s.label ?? null,
                    transport: "direct",
                    connectedAt: "",
                    permissions: [],
                    state: "online",
                  }));
            if (sessions.length === 0) {
              return (
                <View class="px-4 py-3.5">
                  <Text class="text-xs text-muted-foreground">
                    {t("devices.sessions.empty")}
                  </Text>
                </View>
              );
            }
            return sessions.map((sess) => (
              <SettingsCollapsibleRow
                testID={`devices-session-row-${sess.sessionId}`}
                leading={
                  <View class="size-2 rounded-full bg-status-dot-success" />
                }
                label={sess.name || sess.clientId || sess.sessionId}
                hint={`${sess.transport}${sess.platform ? ` · ${sess.platform}` : ""}`}
                summary={sess.authMethod ?? undefined}
              >
                <View class="gap-2 px-4 py-3">
                  <SettingsRow
                    label="Session ID"
                    control={
                      <Text class="font-mono text-xs text-muted-foreground">
                        {sess.sessionId}
                      </Text>
                    }
                  />
                  <SettingsRow
                    label="Account"
                    control={
                      <Text class="text-xs text-muted-foreground">{sess.accountId}</Text>
                    }
                  />
                  {sess.remoteIp ? (
                    <SettingsRow
                      label="IP"
                      control={
                        <Text class="font-mono text-xs text-muted-foreground">
                          {sess.remoteIp}
                        </Text>
                      }
                    />
                  ) : null}
                  <View class="flex-row justify-end pt-1">
                    <Button
                      testID={`devices-evict-session-${sess.sessionId}`}
                      variant="destructive"
                      size="sm"
                      onPress={() => props.onEvictSession(sess.sessionId)}
                    >
                      {t("devices.sessions.evictAction")}
                    </Button>
                  </View>
                </View>
              </SettingsCollapsibleRow>
            ));
          }}
        </SettingsCard>
      </SettingsSection>
    </View>
  );
}
