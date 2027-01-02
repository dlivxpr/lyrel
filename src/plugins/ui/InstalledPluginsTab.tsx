import { Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import type { PluginSummaryDto } from "lyrel-native";
import type { ManagedExtensionStatus } from "../extensions_runtime";
import {
  DeclarativeSchemaForm,
  type DeclarativePluginSchema,
} from "../DeclarativeSchemaForm";
import {
  Alert,
  Badge,
  Button,
  Empty,
  Spinner,
  StatusPill,
  Surface,
  Switch,
  type StatusPillTone,
} from "../../ui";
import { resolvePluginDataDirDisplay, safePluginErrorText } from "./plugin_ui_client";

function clientExtensionStateMeta(state: ManagedExtensionStatus["state"]): {
  tone: StatusPillTone;
  label: string;
} {
  switch (state) {
    case "running":
      return { tone: "success", label: t("plugins.settings.stateRunning") };
    case "trial":
      return { tone: "info", label: t("plugins.clientExtensions.stateTrial") };
    case "incompatible":
      return { tone: "warning", label: t("plugins.settings.stateIncompatible") };
    case "failed":
      return { tone: "destructive", label: t("plugins.settings.stateFailed") };
  }
}

function pluginStateMeta(state: string): { tone: StatusPillTone; label: string } {
  switch (state.toLowerCase()) {
    case "running":
      return { tone: "success", label: t("plugins.settings.stateRunning") };
    case "starting":
      return { tone: "info", label: t("plugins.settings.stateStarting") };
    case "stopping":
      return { tone: "warning", label: t("plugins.settings.stateStopping") };
    case "failed":
      return { tone: "destructive", label: t("plugins.settings.stateFailed") };
    case "incompatible":
      return { tone: "warning", label: t("plugins.settings.stateIncompatible") };
    default:
      return { tone: "muted", label: t("plugins.settings.stateDisabled") };
  }
}

export interface ClientExtensionsListSectionProps {
  testBase: string;
  isWebPlatform: boolean;
  extensions: readonly ManagedExtensionStatus[];
}

export function ClientExtensionsListSection(
  props: ClientExtensionsListSectionProps,
): JSX.Element {
  return (
    <View testID={`${props.testBase}-client-extensions`} class="gap-2.5">
      <View class="flex-row flex-wrap items-center justify-between gap-2">
        <Text role="header" class="text-xs font-semibold text-foreground">
          {t("plugins.clientExtensions.heading")}
        </Text>
        {() =>
          props.isWebPlatform ? (
            <Badge
              testID={`${props.testBase}-client-extensions-readonly-badge`}
              variant="info"
              size="sm"
            >
              {t("plugins.clientExtensions.buildTimeManagedBadge")}
            </Badge>
          ) : null
        }
      </View>

      {() =>
        props.isWebPlatform ? (
          <Alert
            testID={`${props.testBase}-client-extensions-web-notice`}
            variant="info"
            title={t("plugins.clientExtensions.webNoticeTitle")}
          >
            {t("plugins.clientExtensions.webNoticeDesc")}
          </Alert>
        ) : null
      }

      {() =>
        props.extensions.length === 0 ? (
          <Text
            testID={`${props.testBase}-client-extensions-empty`}
            class="text-xs text-muted-foreground"
          >
            {t("plugins.clientExtensions.empty")}
          </Text>
        ) : null
      }

      <Each of={props.extensions} key={(ext) => ext.id}>
        {(ext) => {
          const meta = () => clientExtensionStateMeta(ext().state);
          return (
            <Surface
              testID={`${props.testBase}-client-extension-row-${ext().id}`}
              variant="card"
              bordered
              radius="md"
              class="gap-1.5 p-3"
            >
              <View class="flex-row flex-wrap items-center justify-between gap-2">
                <View class="min-w-0 flex-1 flex-row flex-wrap items-center gap-2">
                  <Text class="text-sm font-semibold text-foreground">{ext().id}</Text>
                  <Badge variant="outline" size="sm">{`v${ext().version}`}</Badge>
                  <Badge variant="outline" size="sm">{`API ${ext().api}`}</Badge>
                  <StatusPill size="sm" tone={meta().tone} dot>{meta().label}</StatusPill>
                  {() =>
                    props.isWebPlatform ? (
                      <Badge variant="secondary" size="sm">
                        {t("plugins.clientExtensions.readOnlyBadge")}
                      </Badge>
                    ) : null
                  }
                </View>
              </View>
              {() =>
                ext().errorMessage ? (
                  <StatusPill
                    size="sm"
                    tone={ext().state === "incompatible" ? "warning" : "destructive"}
                    dot
                  >
                    {ext().errorMessage}
                  </StatusPill>
                ) : null
              }
            </Surface>
          );
        }}
      </Each>
    </View>
  );
}

export interface InstalledPluginsTabProps {
  testBase: string;
  btnSize: "sm" | "md";
  loading: boolean;
  permissionDenied: boolean;
  plugins: readonly PluginSummaryDto[];
  rowBusyId: string | null;
  rowMessages: Readonly<Record<string, { tone: "success" | "warning" | "destructive"; text: string }>>;
  expandedSettingsId: string | null;
  resolvePluginSchema: (pluginId: string) => DeclarativePluginSchema | null;
  onToggleEnabled: (plugin: PluginSummaryDto) => void;
  onReload: (plugin: PluginSummaryDto) => void;
  onOpenLogs: (pluginId: string) => void;
  onInspect: (pluginId: string) => void;
  onToggleSettings: (pluginId: string) => void;
  onRemove: (plugin: PluginSummaryDto) => void;
  onToggleRequired: (plugin: PluginSummaryDto, required: boolean) => void;
  onSchemaAction?: (
    pluginId: string,
    actionId: string,
    values: Readonly<Record<string, string | number | boolean>>,
  ) => void | Promise<void>;
}

export function InstalledPluginsTab(props: InstalledPluginsTabProps): JSX.Element {
  return (
    <View class="gap-2">
      <Text role="header" class="text-xs font-semibold text-foreground">
        {t("plugins.settings.installedHeading")}
      </Text>
      {() => {
        if (props.loading && props.plugins.length === 0) {
          return (
            <View testID={`${props.testBase}-loading`} class="flex-row items-center justify-center gap-2 py-6">
              <Spinner size="sm" />
              <Text class="text-xs text-muted-foreground">{t("plugins.settings.loading")}</Text>
            </View>
          );
        }
        const list = props.plugins;
        if (list.length === 0) {
          return (
            <Empty
              testID={`${props.testBase}-installed-empty`}
              icon="sparkles"
              title={t("plugins.settings.installedEmptyTitle")}
              description={t("plugins.settings.installedEmptyDesc")}
            />
          );
        }
        return list.map((plugin) => {
          const meta = pluginStateMeta(plugin.state);
          const schema = () => props.resolvePluginSchema(plugin.id);
          const rowMsg = () => props.rowMessages[plugin.id] ?? null;
          const busy = () => props.rowBusyId === plugin.id;

          return (
            <Surface
              testID={`${props.testBase}-plugin-row-${plugin.id}`}
              variant="card"
              bordered
              radius="md"
              class="gap-2.5 p-3"
            >
              <View class="flex-row flex-wrap items-start justify-between gap-2">
                <View class="min-w-0 flex-1 gap-1">
                  <View class="flex-row flex-wrap items-center gap-2">
                    <Text class="text-sm font-semibold text-foreground">
                      {plugin.name?.trim() || plugin.id}
                    </Text>
                    <Badge variant="outline" size="sm">{`v${plugin.version}`}</Badge>
                    <StatusPill size="sm" tone={meta.tone} dot>{meta.label}</StatusPill>
                    {plugin.required ? (
                      <Badge variant="warning" size="sm">
                        {t("plugins.settings.requiredBadge")}
                      </Badge>
                    ) : null}
                  </View>
                  {plugin.description ? (
                    <Text class="text-xs text-muted-foreground">{plugin.description}</Text>
                  ) : null}
                  <Text class="font-mono text-xs text-muted-foreground">
                    {t("plugins.settings.dataDirLabel", {
                      path: resolvePluginDataDirDisplay(plugin.id, plugin.dataDir),
                    })}
                  </Text>
                </View>

                <View class="flex-row flex-wrap items-center gap-1.5">
                  <Button
                    testID={`${props.testBase}-toggle-btn-${plugin.id}`}
                    variant="outline"
                    size={props.btnSize}
                    disabled={busy() || props.permissionDenied}
                    onPress={() => props.onToggleEnabled(plugin)}
                  >
                    {plugin.enabled
                      ? t("plugins.settings.disableAction")
                      : t("plugins.settings.enableAction")}
                  </Button>
                  <Button
                    testID={`${props.testBase}-reload-btn-${plugin.id}`}
                    variant="outline"
                    size={props.btnSize}
                    loading={busy()}
                    disabled={busy() || props.permissionDenied}
                    onPress={() => props.onReload(plugin)}
                  >
                    {t("plugins.settings.reloadAction")}
                  </Button>
                  <Button
                    testID={`${props.testBase}-logs-btn-${plugin.id}`}
                    variant="outline"
                    size={props.btnSize}
                    onPress={() => props.onOpenLogs(plugin.id)}
                  >
                    {t("plugins.settings.logsAction")}
                  </Button>
                  <Button
                    testID={`${props.testBase}-inspect-btn-${plugin.id}`}
                    variant="outline"
                    size={props.btnSize}
                    onPress={() => props.onInspect(plugin.id)}
                  >
                    {t("settings.plugins.gallery.page.tabs.details")}
                  </Button>
                  {() =>
                    schema() ? (
                      <Button
                        testID={`${props.testBase}-settings-btn-${plugin.id}`}
                        variant={props.expandedSettingsId === plugin.id ? "primary" : "outline"}
                        size={props.btnSize}
                        onPress={() => props.onToggleSettings(plugin.id)}
                      >
                        {t("plugins.settings.settingsAction")}
                      </Button>
                    ) : null
                  }
                  <Button
                    testID={`${props.testBase}-remove-btn-${plugin.id}`}
                    variant="destructive"
                    size={props.btnSize}
                    disabled={busy() || props.permissionDenied}
                    onPress={() => props.onRemove(plugin)}
                  >
                    {t("plugins.settings.removeAction")}
                  </Button>
                </View>
              </View>

              <View class="flex-row flex-wrap items-center justify-between gap-2">
                <Switch
                  testID={`${props.testBase}-required-switch-${plugin.id}`}
                  size="sm"
                  checked={plugin.required}
                  disabled={busy() || props.permissionDenied}
                  accessibilityLabel={`${plugin.id} ${t("plugins.settings.requiredToggleLabel")}`}
                  onChange={({ checked }) => props.onToggleRequired(plugin, checked)}
                >
                  {t("plugins.settings.requiredToggleLabel")}
                </Switch>
                {plugin.source ? (
                  <Text class="font-mono text-xs text-muted-foreground">
                    {t("plugins.settings.sourceLabel", { source: plugin.source })}
                  </Text>
                ) : null}
              </View>

              {() =>
                rowMsg() ? (
                  <StatusPill
                    testID={`${props.testBase}-plugin-msg-${plugin.id}`}
                    size="sm"
                    tone={rowMsg()!.tone}
                    dot
                  >
                    {rowMsg()!.text}
                  </StatusPill>
                ) : plugin.error ? (
                  <StatusPill size="sm" tone="destructive" dot>
                    {safePluginErrorText(plugin.error)}
                  </StatusPill>
                ) : null
              }

              {() =>
                props.expandedSettingsId === plugin.id && schema() ? (
                  <DeclarativeSchemaForm
                    testID={`${props.testBase}-schema-form-${plugin.id}`}
                    schema={schema()!}
                    onAction={(actionId, values) =>
                      props.onSchemaAction?.(plugin.id, actionId, values)
                    }
                  />
                ) : null
              }
            </Surface>
          );
        });
      }}
    </View>
  );
}
