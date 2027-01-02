import { mount, Scroll, signal, Storage, Text, View, type JSX } from "nsh";
import type {
  ConnectedHostDirectoryDto,
  ConnectedHostSummaryDto,
  ConnectedHostUpdateInputDto,
  HubStatusDto,
} from "lyrel-native";
import { ClientHostDetailPage, ClientHostsSection } from "../pages/settings/ClientHostsPage";
import { refreshDirectoryMirror } from "../store/workspace_catalog_store";
import { Button } from "../ui";
import {
  AddConnectionModal,
  ConnectedHostsPanel,
  HubAndTriggersPanel,
  type ConnectedHostsClient,
  type HubAndTriggersClient,
} from "./index";

export const FIXTURE_STORAGE_KEY = "lyrel.fixture.hosts_hub";

export interface HostsAndHubFixtureConfig {
  scenario: "real" | "conflict" | "hub_mismatch" | "hub_revoked" | "add_modal" | "client_hosts";
  hostId?: string;
  defaultProjectRoot?: string;
  sshSupported?: boolean;
  activeHostId?: string | null;
}

function ConflictScenarioView(): JSX.Element {
  const conflictHosts = signal<ConnectedHostSummaryDto[]>([
    {
      registrationId: "reg_conflict",
      serverId: "srv_old_pinned",
      label: "Lab Peer",
      sourceId: "owner",
      sourceKey: "lab-peer",
      enabled: true,
      status: "error",
      targetDescription: "ws://127.0.0.1:19899/ws",
      lastOnlineAt: "2026-12-27T08:00:00Z",
      nextRetryAt: null,
      errorCode: "server_id_mismatch",
      errorMessage: "Remote daemon identity changed; explicit replaceIdentity is required",
      metadataJson: "{}",
    },
    {
      registrationId: "reg_offline",
      serverId: "srv_off_1",
      label: "Standby Box",
      sourceId: "route:acct%201:srv_parent:owner",
      sourceKey: "standby",
      enabled: true,
      status: "offline",
      targetDescription: "relay://relay.example.com:443/srv_off_1?security=protected",
      lastOnlineAt: "2026-12-27T07:30:00Z",
      nextRetryAt: new Date(Date.now() + 30_000).toISOString(),
      errorCode: "host_offline",
      errorMessage: null,
      metadataJson: "{}",
    },
  ]);

  const conflictClient: ConnectedHostsClient = {
    async list(): Promise<ConnectedHostDirectoryDto> {
      return {
        selfInfo: { serverId: "srv_local", label: "Local" },
        hosts: conflictHosts(),
        subscriptionId: null,
      };
    },
    async add(input) {
      const added: ConnectedHostSummaryDto = {
        registrationId: `reg_${Date.now()}`,
        serverId: null,
        label: input.label ?? null,
        sourceId: "owner",
        sourceKey: input.sourceKey ?? "added",
        enabled: true,
        status: "connecting",
        targetDescription: input.connection,
        lastOnlineAt: null,
        nextRetryAt: null,
        errorCode: null,
        errorMessage: null,
        metadataJson: "{}",
      };
      conflictHosts.update((prev) => [...prev, added]);
      return added;
    },
    async update(input: ConnectedHostUpdateInputDto) {
      let updated!: ConnectedHostSummaryDto;
      conflictHosts.update((prev) =>
        prev.map((row) => {
          if (row.registrationId !== input.registrationId) return row;
          updated = {
            ...row,
            label: input.clearLabel ? null : (input.label ?? row.label),
            enabled: input.enabled ?? row.enabled,
            targetDescription: input.connection ?? row.targetDescription,
            serverId: input.replaceIdentity ? "srv_new_verified" : row.serverId,
            status: input.replaceIdentity ? "online" : row.status,
            errorCode: input.replaceIdentity ? null : row.errorCode,
            errorMessage: input.replaceIdentity ? null : row.errorMessage,
          };
          return updated;
        }),
      );
      return updated;
    },
    async remove(registrationId) {
      conflictHosts.update((prev) =>
        prev.filter((r) => r.registrationId !== registrationId),
      );
      return { registrationId, removed: true };
    },
  };

  return <ConnectedHostsPanel client={conflictClient} />;
}

function HubScenarioView(props: { mode: "hub_mismatch" | "hub_revoked" }): JSX.Element {
  const hubState = signal<HubStatusDto>(
    props.mode === "hub_revoked"
      ? {
          state: "revoked",
          daemonId: "dm_revoked_1",
          hubOrigin: "https://hub.example.com",
          permissions: [],
          connectedAt: null,
          lastError: "Hub revoked this relationship",
        }
      : {
          state: "reconnecting",
          daemonId: "dm_mismatch_1",
          hubOrigin: "https://hub.example.com",
          permissions: [],
          connectedAt: null,
          lastError: "daemon session permissions do not match enrollment",
        },
  );

  const hubClient: HubAndTriggersClient = {
    async getStatus() {
      return hubState();
    },
    async connect(input) {
      const next: HubStatusDto = {
        state: "connected",
        daemonId: "dm_new_1",
        hubOrigin: input.hubUrl,
        permissions: input.permissions ?? [],
        connectedAt: "2026-12-27T10:00:00Z",
        lastError: null,
      };
      hubState.set(next);
      return next;
    },
    async disconnect(force) {
      const next: HubStatusDto = {
        ...hubState(),
        state: "not_connected",
        lastError: null,
      };
      hubState.set(next);
      return {
        status: next,
        warning: force ? "Force disconnected." : null,
      };
    },
    async updatePermissions(input) {
      const current = new Set(hubState().permissions);
      for (const g of input.grant) current.add(g);
      for (const r of input.revoke) current.delete(r);
      const next: HubStatusDto = {
        ...hubState(),
        permissions: Array.from(current),
        state: props.mode === "hub_mismatch" ? "connected" : hubState().state,
        lastError: props.mode === "hub_mismatch" ? null : hubState().lastError,
      };
      hubState.set(next);
      return next;
    },
    async validateTriggers() {
      return { sourceDir: null, allValid: true, triggers: [] };
    },
  };

  return <HubAndTriggersPanel client={hubClient} />;
}

/**
 * Isolated test harness mounting `ConnectedHostsPanel` and `HubAndTriggersPanel`
 * across real `lyrel-daemon` and deterministic conflict/`4403` scenarios.
 */
export function HostsAndHubFixture(): JSX.Element {
  const cfg = signal<HostsAndHubFixtureConfig | null>(null);

  queueMicrotask(() => {
    void Storage.getItem(FIXTURE_STORAGE_KEY).then((raw) => {
      if (!raw) return;
      try {
        cfg.set(JSON.parse(raw) as HostsAndHubFixtureConfig);
      } catch {
        // Invalid fixture config ignored.
      }
    });
  });

  return (
    <Scroll class="flex-1 bg-background">
      <View class="gap-4 p-4">
        {() => {
          const c = cfg();
          if (!c) return null;
          if (c.scenario === "real") {
            return (
              <>
                <ConnectedHostsPanel hostId={c.hostId} />
                <HubAndTriggersPanel
                  hostId={c.hostId}
                  defaultProjectRoot={c.defaultProjectRoot}
                />
              </>
            );
          }
          if (c.scenario === "client_hosts") {
            queueMicrotask(() => {
              void refreshDirectoryMirror({ subscribe: false });
            });
            const selectedHostId = signal<string | null>(null);
            const activeId = signal<string | null>(c.activeHostId ?? c.hostId ?? null);
            return (
              <View class="gap-3">
                <Text testID="fixture-active-host">{() => `ACTIVE=${activeId() ?? "none"}`}</Text>
                {() => {
                  const sel = selectedHostId();
                  if (sel) {
                    return (
                      <ClientHostDetailPage
                        hostId={sel}
                        isActive={activeId() === sel}
                        onSwitchHost={(id) => activeId.set(id)}
                        onBack={() => selectedHostId.set(null)}
                        onHostRemoved={() => selectedHostId.set(null)}
                      />
                    );
                  }
                  return (
                    <ClientHostsSection
                      activeHostId={activeId()}
                      onSelectHost={(id) => selectedHostId.set(id)}
                      onSwitchHost={(id) => activeId.set(id)}
                    />
                  );
                }}
              </View>
            );
          }
          if (c.scenario === "add_modal") {
            const modalOpen = signal(false);
            const lastAdded = signal("none");
            return (
              <View class="gap-3">
                <Button
                  testID="fixture-open-add-connection-btn"
                  variant="primary"
                  size="sm"
                  onPress={() => modalOpen.set(true)}
                >
                  Open Add Connection
                </Button>
                <Text testID="fixture-add-modal-result">{() => lastAdded()}</Text>
                <AddConnectionModal
                  open={modalOpen()}
                  sshSupported={c.sshSupported}
                  onOpenChange={(open) => modalOpen.set(open)}
                  onAdded={(res) => lastAdded.set(`${res.hostId}:${res.label}`)}
                />
              </View>
            );
          }
          if (c.scenario === "conflict") {
            return <ConflictScenarioView />;
          }
          return <HubScenarioView mode={c.scenario} />;
        }}
      </View>
    </Scroll>
  );
}

mount(() => <HostsAndHubFixture />);
