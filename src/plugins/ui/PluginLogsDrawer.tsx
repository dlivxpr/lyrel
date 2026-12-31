/**
 * Bounded live redacted log viewer for a single **Plugin**.
 * Renders inside a centered `Dialog` on desktop and a bottom `Sheet` on mobile,
 * with Escape / backdrop dismissal restoring focus to the opener natively.
 */
import { cleanup, effect, List, platform, signal, Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import type { PluginLogEntryDto } from "lyrel-native";
import {
  Badge,
  Button,
  currentDensity,
  Dialog,
  Empty,
  Icon,
  Separator,
  Sheet,
  Spinner,
  StatusPill,
  type StatusPillTone,
} from "../../ui";
import {
  isPluginPermissionDeniedError,
  safePluginErrorText,
  type PluginsUiClient,
} from "./plugin_ui_client";

export interface PluginLogsDrawerProps {
  /** Controls visibility. */
  open: boolean;
  /** Target plugin identifier whose logs are displayed. */
  pluginId: string | null;
  /** Client adapter providing `getPluginLogs`. */
  client: PluginsUiClient;
  /** Optional stable test identifier prefix. */
  testID?: string;
  /** Invoked when dismissed (Escape, backdrop press, or Close button). */
  onOpenChange: (open: boolean) => void;
}

function logLevelTone(level: string): StatusPillTone {
  switch (level.toLowerCase()) {
    case "error":
      return "destructive";
    case "warn":
    case "warning":
      return "warning";
    case "info":
      return "info";
    default:
      return "muted";
  }
}

/**
 * Bounded redacted log viewer drawer (`Dialog` on desktop, bottom `Sheet` on mobile).
 */
export function PluginLogsDrawer(props: PluginLogsDrawerProps): JSX.Element {
  const loading = signal(false);
  const error = signal<string | null>(null);
  const permissionDenied = signal(false);
  const entries = signal<PluginLogEntryDto[]>([]);
  const truncated = signal(false);

  let reqSeq = 0;
  let disposed = false;

  cleanup(() => {
    disposed = true;
    reqSeq += 1;
  });

  const loadLogs = async (pluginId: string) => {
    const seq = ++reqSeq;
    loading.set(true);
    error.set(null);
    permissionDenied.set(false);
    try {
      const res = await props.client.getPluginLogs(pluginId);
      if (disposed || seq !== reqSeq) return;
      if (res.error) {
        if (isPluginPermissionDeniedError(res.error)) {
          permissionDenied.set(true);
        }
        error.set(safePluginErrorText(res.error));
        entries.set([]);
        truncated.set(false);
        return;
      }
      entries.set(res.entries);
      truncated.set(Boolean(res.truncated));
    } catch (err) {
      if (disposed || seq !== reqSeq) return;
      if (isPluginPermissionDeniedError(err)) {
        permissionDenied.set(true);
      }
      error.set(safePluginErrorText(err));
      entries.set([]);
      truncated.set(false);
    } finally {
      if (!disposed && seq === reqSeq) {
        loading.set(false);
      }
    }
  };

  effect(() => {
    const isOpen = props.open;
    const pid = props.pluginId;
    if (isOpen && pid) {
      queueMicrotask(() => {
        if (!disposed) void loadLogs(pid);
      });
    } else if (!isOpen) {
      reqSeq += 1;
    }
  });

  const testBase = () => props.testID ?? "plugin-logs-drawer";
  const close = () => props.onOpenChange(false);
  const isMobile = () => !platform.desktop;
  const minRow = () => (isMobile() ? currentDensity().minTouchTarget : undefined);

  const renderBody = (): JSX.Element => (
    <View testID={`${testBase()}-body`} class="gap-3 p-4">
      <View
        class="flex-row flex-wrap items-center justify-between gap-2"
        style={minRow() ? { minHeight: minRow() } : undefined}
      >
        <View class="min-w-0 flex-1 flex-row flex-wrap items-center gap-2">
          <Icon name="terminal" size="sm" tone="muted-foreground" />
          <Text role="header" class="text-sm font-semibold text-foreground">
            {t("plugins.settings.logsTitle", { pluginId: props.pluginId ?? "" })}
          </Text>
          <Badge testID={`${testBase()}-redacted-badge`} variant="outline" size="sm">
            {t("plugins.settings.logsRedactedBadge")}
          </Badge>
        </View>
        <View class="flex-row items-center gap-2">
          <Button
            testID={`${testBase()}-refresh-btn`}
            variant="outline"
            size={isMobile() ? "md" : "sm"}
            disabled={loading() || !props.pluginId}
            onPress={() => {
              if (props.pluginId) void loadLogs(props.pluginId);
            }}
          >
            {t("plugins.settings.logsRefresh")}
          </Button>
          <Button
            testID={`${testBase()}-close-btn`}
            variant="secondary"
            size={isMobile() ? "md" : "sm"}
            onPress={close}
          >
            {t("plugins.settings.logsClose")}
          </Button>
        </View>
      </View>

      <Separator />

      {() =>
        truncated() ? (
          <View
            testID={`${testBase()}-truncated`}
            class="flex-row items-center gap-2 rounded-(--radius) border border-warning/40 bg-warning/10 px-3 py-2"
          >
            <Icon name="alert-triangle" size="sm" tone="warning" />
            <Text class="flex-1 text-xs text-foreground">
              {t("plugins.settings.logsTruncatedNotice")}
            </Text>
          </View>
        ) : null
      }

      {() => {
        if (loading()) {
          return (
            <View testID={`${testBase()}-loading`} class="flex-row items-center justify-center gap-2 py-8">
              <Spinner size="sm" />
              <Text class="text-xs text-muted-foreground">{t("plugins.settings.logsLoading")}</Text>
            </View>
          );
        }
        if (error()) {
          return (
            <View
              testID={`${testBase()}-error`}
              class="gap-2 rounded-(--radius) border border-destructive/40 bg-destructive/10 p-3"
            >
              <StatusPill size="sm" tone="destructive" dot>
                {permissionDenied()
                  ? t("plugins.settings.logsPermissionDenied")
                  : t("plugins.settings.logsLoadFailed", { error: error()! })}
              </StatusPill>
              <View class="flex-row">
                <Button
                  testID={`${testBase()}-retry-btn`}
                  variant="outline"
                  size={isMobile() ? "md" : "sm"}
                  onPress={() => {
                    if (props.pluginId) void loadLogs(props.pluginId);
                  }}
                >
                  {t("plugins.settings.retry")}
                </Button>
              </View>
            </View>
          );
        }
        const list = entries();
        if (list.length === 0) {
          return (
            <Empty
              testID={`${testBase()}-empty`}
              icon="file"
              title={t("plugins.settings.logsEmptyTitle")}
              description={t("plugins.settings.logsEmptyDesc")}
            />
          );
        }
        const keyedEntries = list.map((entry, idx) => ({
          id: `${entry.timestamp}:${entry.level}:${idx}`,
          idx,
          entry,
        }));
        return (
          <List
            testID={`${testBase()}-list`}
            each={keyedEntries}
            keyExtractor={(item) => item.id}
            class="h-80 rounded-(--radius) border border-border bg-muted/30 p-2"
          >
            {(item) => (
              <View
                testID={`${testBase()}-entry-${item().idx}`}
                class="mb-1.5 gap-1 rounded-(--radius) border border-border bg-card px-2.5 py-2"
              >
                <View class="flex-row flex-wrap items-center gap-2">
                  <StatusPill size="sm" tone={logLevelTone(item().entry.level)}>
                    {item().entry.level.toUpperCase()}
                  </StatusPill>
                  <Text class="text-xs text-muted-foreground tabular-nums">
                    {item().entry.timestamp}
                  </Text>
                </View>
                <Text class="font-mono text-xs text-foreground">
                  {safePluginErrorText(item().entry.message)}
                </Text>
                {item().entry.fieldsJson ? (
                  <Text class="font-mono text-xs text-muted-foreground">
                    {safePluginErrorText(item().entry.fieldsJson!)}
                  </Text>
                ) : null}
              </View>
            )}
          </List>
        );
      }}
    </View>
  );

  return isMobile() ? (
    <Sheet
      testID={testBase()}
      open={props.open}
      side="bottom"
      detents={["medium", "large"]}
      grabber
      closeOnEscape
      closeOnBackdropPress
      closeOnSwipe
      autoFocus
      class="rounded-t-xl border border-border-accent bg-surface-0"
      backdropClass="bg-overlay-backdrop"
      accessibilityLabel={t("plugins.settings.logsTitle", { pluginId: props.pluginId ?? "" })}
      onOpenChange={({ open }) => {
        if (!open) close();
      }}
    >
      {renderBody()}
    </Sheet>
  ) : (
    <Dialog
      testID={testBase()}
      open={props.open}
      closeOnEscape
      closeOnBackdropPress
      autoFocus
      class="max-w-2xl rounded-xl border border-border-accent bg-surface-0 shadow-lg"
      backdropClass="bg-overlay-backdrop"
      accessibilityLabel={t("plugins.settings.logsTitle", { pluginId: props.pluginId ?? "" })}
      onOpenChange={({ open }) => {
        if (!open) close();
      }}
    >
      {renderBody()}
    </Dialog>
  );
}
