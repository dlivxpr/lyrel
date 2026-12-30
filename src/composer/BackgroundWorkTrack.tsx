import { Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import { Badge, Button, Icon, Surface } from "../ui";
import { summarizeBackgroundWork, type BackgroundWorkItem } from "./background_work";

export interface BackgroundWorkTrackProps {
  /** Protocol capability gate; current HostApi does not expose this capability. */
  supported: boolean;
  /** Validated snapshot supplied by a future HostApi capability. */
  items?: readonly BackgroundWorkItem[];
  /** Stop callback supplied only by a real daemon capability. */
  onStop?: (id: string) => Promise<void>;
  /** Dismiss callback supplied only by a real daemon capability. */
  onDismiss?: (id: string) => Promise<void>;
  /** Optional explanation when the connected Host lacks the protocol extension. */
  unsupportedReason?: string;
}

/**
 * Composer-above track seam for background shell/monitor work.
 *
 * It intentionally renders no fake task and never starts, stops, dismisses, or
 * opens anything by itself. Until HostApi negotiates this capability, callers
 * may render the explicit unsupported state to explain the missing backend.
 */
export function BackgroundWorkTrack(props: BackgroundWorkTrackProps): JSX.Element {
  const items = props.items ?? [];
  const counts = summarizeBackgroundWork(items);
  const hasActions = Boolean(props.onStop || props.onDismiss);

  if (!props.supported) {
    return (
      <Surface testID="background-work-track-unsupported" variant="muted" class="gap-1 border border-warning/50 bg-warning/10 px-3 py-2">
        <View class="flex-row items-center gap-2">
          <Icon name="info" size="sm" tone="warning" />
          <Text class="text-xs font-medium text-foreground">
            {t("composerTracks.backgroundUnsupportedTitle")}
          </Text>
        </View>
        <Text class="text-xs text-muted-foreground">
          {props.unsupportedReason || t("composerTracks.backgroundUnsupportedBody")}
        </Text>
      </Surface>
    );
  }

  if (items.length === 0) return null;

  return (
    <Surface testID="background-work-track" variant="muted" class="gap-2 border border-border bg-muted/60 px-3 py-2">
      <View class="flex-row flex-wrap items-center gap-2">
        <Icon name="loader" size="sm" tone="muted-foreground" />
        <Text class="text-xs font-semibold text-foreground">
          {t("composerTracks.backgroundTitle", { count: counts.total })}
        </Text>
        <Badge variant={counts.active > 0 ? "info" : "outline"} size="sm">
          {counts.active > 0
            ? t("composerTracks.backgroundRunning", { count: counts.active })
            : t("composerTracks.backgroundFinished", { count: counts.finished })}
        </Badge>
      </View>
      {items.map((item) => (
        <View testID={`background-work-row-${item.id}`} class="flex-row flex-wrap items-center gap-2 border-t border-border/60 pt-1.5">
          <View class="min-w-0 flex-1 gap-0.5">
            <Text class="text-xs text-foreground">{item.summary}</Text>
            <Text class="font-mono text-[11px] text-muted-foreground">
              {item.status}{item.startedAt ? ` · ${item.startedAt}` : ""}{item.exitCode === null ? "" : ` · exit ${item.exitCode}`}
            </Text>
          </View>
          {props.onStop && (item.status === "running" || item.status === "waiting") ? (
            <Button
              testID={`background-work-stop-${item.id}`}
              variant="outline"
              size="sm"
              onPress={() => void props.onStop?.(item.id)}
            >
              {t("composerTracks.backgroundStop")}
            </Button>
          ) : null}
          {props.onDismiss && item.status !== "running" && item.status !== "waiting" ? (
            <Button
              testID={`background-work-dismiss-${item.id}`}
              variant="ghost"
              size="sm"
              onPress={() => void props.onDismiss?.(item.id)}
            >
              {t("composerTracks.backgroundDismiss")}
            </Button>
          ) : null}
          {!hasActions ? <Text class="text-[11px] text-muted-foreground">{t("composerTracks.backgroundReadOnly")}</Text> : null}
        </View>
      ))}
    </Surface>
  );
}
