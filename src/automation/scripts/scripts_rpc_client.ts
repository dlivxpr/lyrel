import {
  HostRuntime,
  type ScriptActionResultDto,
  type ScriptOutputDto,
  type ScriptOutputUpdateDto,
  type ScriptStatusEntryDto,
  type ScriptStatusUpdateDto,
  type ScriptTunnelResultDto,
} from "lyrel-native";

/** Minimal `HostApi` boundary interface for **Workspace scripts** & **Services**. */
export interface ScriptsHostClient {
  listWorkspaceScripts(workspaceId: string): Promise<ScriptStatusEntryDto[]>;
  startWorkspaceScript(workspaceId: string, scriptName: string): Promise<ScriptActionResultDto>;
  stopWorkspaceScript(workspaceId: string, scriptName: string): Promise<ScriptActionResultDto>;
  openWorkspaceScriptTunnel(
    workspaceId: string,
    scriptName: string,
    providerId: string,
  ): Promise<ScriptTunnelResultDto>;
  closeWorkspaceScriptTunnel(
    workspaceId: string,
    scriptName: string,
  ): Promise<ScriptTunnelResultDto>;
  onScriptStatusUpdate(
    workspaceId: string,
    listener: (event: ScriptStatusUpdateDto) => void,
  ): () => void;
  /** Optional Daemon ring-buffer output RPC (`workspace.script.output.request`). */
  getWorkspaceScriptOutput?: (
    workspaceId: string,
    scriptName: string,
  ) => Promise<ScriptOutputDto>;
  /** Optional streaming output update subscription (`script_output_update`). */
  onScriptOutputUpdate?: (
    workspaceId: string,
    listener: (event: ScriptOutputUpdateDto) => void,
  ) => () => void;
  /** Optional disposal guard checked before async dispatch or state updates. */
  isDisposed?: () => boolean;
}

/** Wraps `HostRuntime.getApi(hostId)` into a disposable [`ScriptsHostClient`]. */
export function createScriptsHostClient(hostId: string): {
  client: ScriptsHostClient;
  dispose: () => void;
} {
  const api = HostRuntime.getApi(hostId);
  let disposed = false;

  const rejectDisposed = () => Promise.reject(new Error("ScriptsHostClient disposed"));

  return {
    client: {
      isDisposed: () => disposed,
      listWorkspaceScripts: (workspaceId) =>
        disposed ? rejectDisposed() : api.listWorkspaceScripts(workspaceId),
      startWorkspaceScript: (workspaceId, scriptName) =>
        disposed ? rejectDisposed() : api.startWorkspaceScript(workspaceId, scriptName),
      stopWorkspaceScript: (workspaceId, scriptName) =>
        disposed ? rejectDisposed() : api.stopWorkspaceScript(workspaceId, scriptName),
      openWorkspaceScriptTunnel: (workspaceId, scriptName, providerId) =>
        disposed
          ? rejectDisposed()
          : api.openWorkspaceScriptTunnel(workspaceId, scriptName, providerId),
      closeWorkspaceScriptTunnel: (workspaceId, scriptName) =>
        disposed ? rejectDisposed() : api.closeWorkspaceScriptTunnel(workspaceId, scriptName),
      onScriptStatusUpdate: (workspaceId, listener) => {
        if (disposed) return () => {};
        const stop = api.onScriptStatusUpdate(workspaceId, (event) => {
          if (!disposed) listener(event);
        });
        return () => {
          if (!disposed) {
            try {
              stop();
            } catch {
              // Ignore unsubscribe errors if HostApi was already torn down.
            }
          }
        };
      },
      getWorkspaceScriptOutput: (workspaceId, scriptName) =>
        disposed ? rejectDisposed() : api.getWorkspaceScriptOutput(workspaceId, scriptName),
      onScriptOutputUpdate: (workspaceId, listener) => {
        if (disposed) return () => {};
        const stop = api.onScriptOutputUpdate(workspaceId, (event) => {
          if (!disposed) listener(event);
        });
        return () => {
          if (!disposed) {
            try {
              stop();
            } catch {
              // Ignore unsubscribe errors if HostApi was already torn down.
            }
          }
        };
      },
    },
    dispose: () => {
      if (disposed) return;
      disposed = true;
      try {
        api.dispose();
      } catch {
        // Ignore double-dispose errors during rapid workspace teardown.
      }
    },
  };
}
