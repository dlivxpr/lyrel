import {
  HostRuntime,
  type DaemonUsageSettingDto,
  type HostServerFeaturesDto,
  type UsageListReportsInputDto,
  type UsageListReportsResultDto,
  type UsageReportEntryDto,
} from "lyrel-native";

/** Parsed payload inside `RuntimeEventDto.detail` for streaming usage updates. */
export interface UsageStreamEventPayload {
  readonly requestId: string;
  readonly hostId: string;
  readonly report: UsageReportEntryDto;
}

/** Narrow, typed adapter over `HostApi` for cross-platform Usage surfaces. */
export interface UsageClient {
  /** Advertised host capabilities (`null` when host info is not yet available). */
  getServerFeatures(): HostServerFeaturesDto | null;
  /** Streams **Usage reports** for the host, optionally scoped by `agentId` or `reportIds`. */
  usageListReports(input?: UsageListReportsInputDto | null): Promise<UsageListReportsResultDto>;
  /** Subscribes or unsubscribes live `status.usage_report_changed` push updates. */
  usageSubscribeReports(enabled: boolean): Promise<boolean>;
  /** Fetches effective host-wide **Check usage** setting (`COMPAT(usageSetting)`). */
  usageGetEnabled(): Promise<DaemonUsageSettingDto>;
  /** Updates host-wide **Check usage** setting on the connected host. */
  usageSetEnabled(enabled: boolean): Promise<DaemonUsageSettingDto>;
}

/**
 * Resolves effective **Check usage** state with `COMPAT(usageSetting)`:
 * hosts that do not advertise `usageSetting` default to enabled (`supported: false`)
 * rather than hiding Usage surfaces.
 */
export function resolveEffectiveUsageSetting(
  features: HostServerFeaturesDto | null | undefined,
  setting?: DaemonUsageSettingDto | null,
): DaemonUsageSettingDto {
  if (!features || !features.usageSetting) {
    return { enabled: true, supported: false };
  }
  if (setting) {
    return {
      enabled: setting.enabled,
      supported: setting.supported,
    };
  }
  return { enabled: true, supported: true };
}

/** Parses `RuntimeEventDto.detail` JSON for `usageListReportsUpdate` / `usageReportChanged`. */
export function parseUsageStreamEvent(detail: string): UsageStreamEventPayload | null {
  try {
    const parsed = JSON.parse(detail) as Partial<UsageStreamEventPayload>;
    if (!parsed || typeof parsed !== "object") return null;
    if (!parsed.report || typeof parsed.report !== "object") return null;
    if (typeof parsed.report.id !== "string" || !parsed.report.id) return null;
    return {
      requestId: typeof parsed.requestId === "string" ? parsed.requestId : "",
      hostId: typeof parsed.hostId === "string" ? parsed.hostId : "",
      report: parsed.report,
    };
  } catch {
    return null;
  }
}

/** Creates a live [`UsageClient`] bound to `hostId` with explicit handle disposal. */
export function createHostUsageClient(hostId: string): {
  client: UsageClient;
  dispose: () => void;
} {
  const api = HostRuntime.getApi(hostId);
  return {
    client: {
      getServerFeatures: () => api.serverFeatures ?? null,
      usageListReports: (input) => api.usageListReports(input),
      usageSubscribeReports: (enabled) => api.usageSubscribeReports(enabled),
      usageGetEnabled: () => api.usageGetEnabled(),
      usageSetEnabled: (enabled) => api.usageSetEnabled(enabled),
    },
    dispose: () => api.dispose(),
  };
}
