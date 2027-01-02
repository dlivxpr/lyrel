import { View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import {
  HostRuntime,
  type HostApi,
  type HubConnectInputDto,
  type HubDisconnectResultDto,
  type HubPermissionsUpdateInputDto,
  type HubStatusDto,
  type ProjectTriggersValidationDto,
} from "lyrel-native";
import { hostsMirror } from "../store/workspace_catalog_store";
import { HubEnrollmentPanel } from "./HubEnrollmentPanel";
import { ProjectTriggersValidatorPanel } from "./ProjectTriggersValidatorPanel";

/** Narrow dependency interface defaulting to `HostRuntime.getApi(hostId)`. */
export interface HubAndTriggersClient {
  getStatus(): Promise<HubStatusDto>;
  connect(input: HubConnectInputDto): Promise<HubStatusDto>;
  disconnect(force?: boolean): Promise<HubDisconnectResultDto>;
  updatePermissions(input: HubPermissionsUpdateInputDto): Promise<HubStatusDto>;
  validateTriggers(projectRoot: string): Promise<ProjectTriggersValidationDto>;
}

export interface HubAndTriggersPanelProps {
  /** Optional explicit Host ID override (defaults to the first connected Host). */
  hostId?: string | null;
  /** Optional injected client adapter (defaults to `HostRuntime.getApi`). */
  client?: HubAndTriggersClient;
  /** Optional initial project root path pre-filled for trigger validation. */
  defaultProjectRoot?: string;
}

function createDefaultClient(hostId: string): {
  client: HubAndTriggersClient;
  dispose: () => void;
} {
  const api: HostApi = HostRuntime.getApi(hostId);
  return {
    client: {
      getStatus: () => api.hubGetStatus(),
      connect: (input) => api.hubConnect(input),
      disconnect: (force) => api.hubDisconnect(force),
      updatePermissions: (input) => api.hubUpdatePermissions(input),
      validateTriggers: (root) => api.validateProjectTriggers(root),
    },
    dispose: () => api.dispose(),
  };
}

/**
 * Settings panel composing outbound Hub enrollment and Triggers-as-Code validation.
 */
export function HubAndTriggersPanel(props: HubAndTriggersPanelProps): JSX.Element {
  const resolvedHostId = () => {
    if (props.hostId !== undefined) return props.hostId;
    return hostsMirror().find((h) => h.state === "connected")?.hostId ?? null;
  };

  const hasClientSource = () => Boolean(props.client || resolvedHostId());

  const withClientForHost = async <T,>(
    targetHostId: string | null,
    fn: (client: HubAndTriggersClient) => Promise<T>,
  ): Promise<T> => {
    if (props.client) {
      return fn(props.client);
    }
    if (!targetHostId) {
      throw new Error(t("hub.noActiveHost"));
    }
    const handle = createDefaultClient(targetHostId);
    try {
      return await fn(handle.client);
    } finally {
      handle.dispose();
    }
  };

  return (
    <View testID="hub-and-triggers-panel" class="gap-6">
      <HubEnrollmentPanel
        hostId={resolvedHostId}
        hasClientSource={hasClientSource}
        withClientForHost={withClientForHost}
      />
      <ProjectTriggersValidatorPanel
        hostId={resolvedHostId}
        hasClientSource={hasClientSource}
        defaultProjectRoot={props.defaultProjectRoot}
        validateTriggers={(root) =>
          withClientForHost(resolvedHostId(), (c) => c.validateTriggers(root))
        }
      />
    </View>
  );
}
