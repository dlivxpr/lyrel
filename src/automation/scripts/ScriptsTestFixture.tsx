import { cleanup, mount, Scroll, signal, Storage, Text, View, type JSX } from "nsh";
import { setLocale } from "nsh/i18n";
import type {
  ScriptActionResultDto,
  ScriptStatusEntryDto,
  ScriptStatusUpdateDto,
  ScriptTunnelResultDto,
} from "lyrel-native";
import { WorkspaceServiceSlot } from "../../components/Sidebar";
import { Button, Surface } from "../../ui";
import { WorkspaceScriptsPanel } from "./WorkspaceScriptsPanel";
import {
  appendScriptOutput,
  applyScriptStatusUpdate,
  resetScriptsStore,
  type ScriptsHostClient,
} from "./store";

export const SCRIPTS_FIXTURE_MODE_KEY = "scripts-fixture-mode";

function buildInitialEntries(): ScriptStatusEntryDto[] {
  return [
    {
      name: "api",
      kind: "service",
      status: "running",
      command: "cargo run -p api",
      port: 8080,
      pid: 4210,
      health: "healthy",
      healthDetail: "TCP 127.0.0.1:8080 ready",
      exitCode: null,
      error: null,
      startedAt: "2026-12-27T10:00:00Z",
      updatedAt: "2026-12-27T10:00:05Z",
      tunnel: null,
    },
    {
      name: "worker",
      kind: "service",
      status: "stopped",
      command: "cargo run -p worker",
      port: 9090,
      pid: null,
      health: null,
      healthDetail: null,
      exitCode: null,
      error: null,
      startedAt: null,
      updatedAt: "2026-12-27T09:55:00Z",
      tunnel: null,
    },
    {
      name: "build",
      kind: "script",
      status: "stopped",
      command: "nsh build",
      port: null,
      pid: null,
      health: null,
      healthDetail: null,
      exitCode: 0,
      error: null,
      startedAt: null,
      updatedAt: "2026-12-27T09:50:00Z",
      tunnel: null,
    },
  ];
}

function makeFixtureClient(mode: string): {
  client: ScriptsHostClient;
  emit: (scripts: ScriptStatusEntryDto[]) => void;
  getEntries: () => ScriptStatusEntryDto[];
} {
  let current = mode === "empty" ? [] : buildInitialEntries();
  let tunnelAttempt = 0;
  let loadAttempt = 0;
  let listener: ((event: ScriptStatusUpdateDto) => void) | null = null;

  const emit = (scripts: ScriptStatusEntryDto[]) => {
    current = scripts;
    listener?.({
      hostId: "host-a",
      workspaceId: "ws-1",
      scripts,
    });
  };

  const client: ScriptsHostClient = {
    listWorkspaceScripts: async () => {
      loadAttempt += 1;
      if (mode === "error" && loadAttempt === 1) {
        throw new Error(
          'DAEMON_ERROR: {"code":"RPC_ERROR","message":"Daemon refused script listing","retryable":true}',
        );
      }
      if (mode === "loading") {
        return new Promise<ScriptStatusEntryDto[]>(() => {});
      }
      return current;
    },
    startWorkspaceScript: async (workspaceId, scriptName): Promise<ScriptActionResultDto> => {
      const next = current.map((entry) =>
        entry.name === scriptName
          ? {
              ...entry,
              status: "running",
              pid: 5120,
              health: entry.kind === "service" ? "pending" : null,
              healthDetail: entry.kind === "service" ? "Startup grace period (5s)" : null,
            }
          : entry,
      );
      current = next;
      const updated = next.find((e) => e.name === scriptName) ?? null;
      return {
        workspaceId,
        scriptName,
        ok: true,
        script: updated,
        terminalId: `term_${scriptName}`,
        error: null,
      };
    },
    stopWorkspaceScript: async (workspaceId, scriptName): Promise<ScriptActionResultDto> => {
      const next = current.map((entry) =>
        entry.name === scriptName
          ? {
              ...entry,
              status: "stopped",
              pid: null,
              health: null,
              healthDetail: null,
              tunnel: null,
            }
          : entry,
      );
      current = next;
      const updated = next.find((e) => e.name === scriptName) ?? null;
      return {
        workspaceId,
        scriptName,
        ok: true,
        script: updated,
        terminalId: null,
        error: null,
      };
    },
    openWorkspaceScriptTunnel: async (
      workspaceId,
      scriptName,
      providerId,
    ): Promise<ScriptTunnelResultDto> => {
      tunnelAttempt += 1;
      if (mode === "tunnel_permission") {
        throw new Error(
          'ERR_ACCESS_DENIED: {"code":"ERR_ACCESS_DENIED","message":"Missing tunnel.manage and workspace.write","retryable":false}',
        );
      }
      if (mode === "tunnel_retry" && tunnelAttempt === 1) {
        return {
          workspaceId,
          scriptName,
          ok: false,
          tunnel: null,
          error: 'TUNNEL_UNAVAILABLE: {"code":"TUNNEL_UNAVAILABLE","message":"Binary exited unexpectedly","retryable":true}',
        };
      }
      const tunnel = {
        exposureId: `exp_${scriptName}`,
        providerId,
        state: "ready",
        url:
          providerId === "tailscale-funnel"
            ? "https://lyrel-dev.ts.net"
            : "https://quick-demo.trycloudflare.com",
        stability: providerId === "tailscale-funnel" ? "stable" : "ephemeral",
        detail: "Tunnel connected",
        error: null,
      };
      current = current.map((entry) =>
        entry.name === scriptName ? { ...entry, tunnel } : entry,
      );
      return {
        workspaceId,
        scriptName,
        ok: true,
        tunnel,
        error: null,
      };
    },
    closeWorkspaceScriptTunnel: async (
      workspaceId,
      scriptName,
    ): Promise<ScriptTunnelResultDto> => {
      current = current.map((entry) =>
        entry.name === scriptName ? { ...entry, tunnel: null } : entry,
      );
      return {
        workspaceId,
        scriptName,
        ok: true,
        tunnel: null,
        error: null,
      };
    },
    onScriptStatusUpdate: (_wsId, cb) => {
      listener = cb;
      return () => {
        if (listener === cb) listener = null;
      };
    },
  };

  return { client, emit, getEntries: () => current };
}

function ScriptsTestFixture(): JSX.Element {
  resetScriptsStore();
  setLocale("en");

  const mode = signal("default");
  const ready = signal(false);
  const copiedUrls = signal<string[]>([]);
  let fixture = makeFixtureClient("default");

  void Storage.getItem(SCRIPTS_FIXTURE_MODE_KEY).then((val) => {
    const resolved = val || "default";
    mode.set(resolved);
    fixture = makeFixtureClient(resolved);
    if (resolved === "sidebar") {
      applyScriptStatusUpdate({
        hostId: "host-a",
        workspaceId: "ws-1",
        scripts: buildInitialEntries(),
      });
    }
    ready.set(true);
  });

  cleanup(() => {
    resetScriptsStore();
  });

  return (
    <Scroll class="flex-1 bg-background text-foreground">
      {() => {
        if (!ready()) {
          return <View />;
        }
        if (mode() === "sidebar") {
          return (
            <View class="gap-3 p-4">
              <View class="flex-row gap-2">
                <Button
                  testID="fixture-mark-unhealthy"
                  size="sm"
                  variant="destructive"
                  onPress={() => {
                    applyScriptStatusUpdate({
                      hostId: "host-a",
                      workspaceId: "ws-1",
                      scripts: [
                        {
                          ...buildInitialEntries()[0],
                          health: "unhealthy",
                          healthDetail: "2 consecutive TCP failures",
                        },
                        ...buildInitialEntries().slice(1),
                      ],
                    });
                  }}
                >
                  Mark unhealthy
                </Button>
                <Button
                  testID="fixture-mark-healthy"
                  size="sm"
                  variant="outline"
                  onPress={() => {
                    applyScriptStatusUpdate({
                      hostId: "host-a",
                      workspaceId: "ws-1",
                      scripts: buildInitialEntries(),
                    });
                  }}
                >
                  Mark healthy
                </Button>
              </View>
              <Surface bordered padded class="flex-row items-center gap-2">
                <WorkspaceServiceSlot
                  rowId="sidebar-ws-host-a-ws-1"
                  hostId="host-a"
                  workspaceId="ws-1"
                  fallbackHealth="idle"
                />
                <Text class="text-sm text-foreground">Lyrel App</Text>
              </Surface>
            </View>
          );
        }

        return (
          <View class="gap-3">
            <View class="flex-row flex-wrap items-center gap-2 px-4 pt-3">
              <Button
                testID="fixture-emit-unhealthy"
                size="sm"
                variant="outline"
                onPress={() => {
                  const next = fixture.getEntries().map((e) =>
                    e.name === "api"
                      ? {
                          ...e,
                          health: "unhealthy",
                          healthDetail: "Health probe timeout (500ms)",
                        }
                      : e,
                  );
                  fixture.emit(next);
                }}
              >
                Emit unhealthy
              </Button>
              <Button
                testID="fixture-append-output"
                size="sm"
                variant="outline"
                onPress={() => {
                  appendScriptOutput("ws-1", "api", "Listening on http://127.0.0.1:8080", {
                    hostId: "host-a",
                    terminalId: "term_api",
                  });
                }}
              >
                Append output
              </Button>
              <Text testID="fixture-copied-audit" class="text-xs text-muted-foreground">
                {`COPIED=${copiedUrls().join(",")}`}
              </Text>
            </View>
            <WorkspaceScriptsPanel
              hostId="host-a"
              workspaceId="ws-1"
              workspaceTitle="Lyrel App"
              client={fixture.client}
              onCopyUrl={(url) => {
                copiedUrls.update((prev) => [...prev, url]);
                return true;
              }}
            />
          </View>
        );
      }}
    </Scroll>
  );
}

mount(() => <ScriptsTestFixture />);
