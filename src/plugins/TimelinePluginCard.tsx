/**
 * Safe Timeline renderer for `type: "plugin"` cards.
 *
 * Strictly safe inside recycled `List` rows: allocates ZERO persistent `signal()`s.
 * Validates `kind`, `version`, JSON-serializability, hard `64 KiB` (`65536` bytes)
 * real UTF-8 byte budget, and renderer schema before invoking the plugin renderer.
 * Falls back gracefully on oversized, malformed, unmatched, or throwing cards.
 */
import { Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import { Badge, Icon, StatusPill, Surface } from "../ui";
import {
  TIMELINE_PLUGIN_DATA_MAX_BYTES,
  validatePluginTimelineCard,
  type PluginTimelineCardErrorCode,
} from "./slots/index";

export interface TimelinePluginCardProps {
  /** Stable timeline item ID. */
  itemId: string;
  /** Raw plugin card payload from `TimelineItemDto.item`. */
  payload: unknown;
  /** Optional stable test identifier. */
  testID?: string;
}

function fallbackTitleForCode(code: PluginTimelineCardErrorCode): string {
  switch (code) {
    case "oversized_data":
      return t("plugins.interactionSlots.cardOversizedTitle");
    case "missing_renderer":
      return t("plugins.interactionSlots.cardMissingRendererTitle");
    case "version_mismatch":
      return t("plugins.interactionSlots.cardVersionMismatchTitle");
    case "schema_invalid":
      return t("plugins.interactionSlots.cardSchemaInvalidTitle");
    case "non_serializable_data":
    case "malformed_payload":
    case "missing_kind":
    case "missing_version":
    default:
      return t("plugins.interactionSlots.cardMalformedTitle");
  }
}

function fallbackDescriptionForCode(
  code: PluginTimelineCardErrorCode,
  byteLength?: number,
  kind?: string,
  version?: string,
): string {
  switch (code) {
    case "oversized_data":
      return t("plugins.interactionSlots.cardOversizedDesc", {
        bytes: byteLength ?? 0,
        limit: TIMELINE_PLUGIN_DATA_MAX_BYTES,
      });
    case "missing_renderer":
      return t("plugins.interactionSlots.cardMissingRendererDesc", {
        kind: kind ?? "unknown",
      });
    case "version_mismatch":
      return t("plugins.interactionSlots.cardVersionMismatchDesc", {
        kind: kind ?? "unknown",
        version: version ?? "unknown",
      });
    case "schema_invalid":
      return t("plugins.interactionSlots.cardSchemaInvalidDesc", {
        kind: kind ?? "unknown",
        version: version ?? "unknown",
      });
    default:
      return t("plugins.interactionSlots.cardMalformedDesc");
  }
}

/**
 * Renders a validated `type: "plugin"` timeline card or a safe semantic fallback card.
 * Allocates zero persistent signals so it is safe inside virtualized `List` rows.
 */
export function TimelinePluginCard(props: TimelinePluginCardProps): JSX.Element {
  const testBase = () => props.testID ?? `timeline-plugin-card-${props.itemId}`;
  const validation = validatePluginTimelineCard(props.payload);

  if (!validation.ok) {
    const tone =
      validation.code === "missing_renderer" || validation.code === "version_mismatch"
        ? "warning"
        : "destructive";
    return (
      <Surface
        testID={`${testBase()}-fallback`}
        variant="card"
        bordered
        radius="md"
        class="gap-1.5 border border-border bg-muted/40 px-3 py-2"
      >
        <View class="flex-row flex-wrap items-center justify-between gap-2">
          <View class="flex-row items-center gap-1.5">
            <Icon name="alert-triangle" size="sm" tone={tone} />
            <Text role="header" class="text-xs font-semibold text-foreground">
              {fallbackTitleForCode(validation.code)}
            </Text>
          </View>
          <StatusPill testID={`${testBase()}-error-code`} size="sm" tone={tone} dot>
            {validation.code}
          </StatusPill>
        </View>
        <Text class="text-xs text-muted-foreground">
          {fallbackDescriptionForCode(
            validation.code,
            validation.byteLength,
            validation.kind,
            validation.version,
          )}
        </Text>
        <View class="flex-row flex-wrap items-center gap-1.5">
          {validation.kind ? (
            <Badge variant="outline" size="sm">
              {validation.kind}
            </Badge>
          ) : null}
          {validation.version ? (
            <Badge variant="secondary" size="sm">
              {`v${validation.version}`}
            </Badge>
          ) : null}
        </View>
      </Surface>
    );
  }

  let rendered: JSX.Element;
  try {
    rendered = validation.renderer.render({
      itemId: props.itemId,
      kind: validation.kind,
      version: validation.version,
      data: validation.data,
      byteLength: validation.byteLength,
      title: validation.title,
    });
  } catch (err) {
    return (
      <Surface
        testID={`${testBase()}-render-error`}
        variant="card"
        bordered
        radius="md"
        class="gap-1.5 border border-destructive/40 bg-card px-3 py-2"
      >
        <View class="flex-row items-center justify-between gap-2">
          <View class="flex-row items-center gap-1.5">
            <Icon name="alert-circle" size="sm" tone="destructive" />
            <Text role="header" class="text-xs font-semibold text-foreground">
              {t("plugins.interactionSlots.cardRenderErrorTitle")}
            </Text>
          </View>
          <StatusPill size="sm" tone="destructive" dot>
            render_error
          </StatusPill>
        </View>
        <Text class="text-xs text-muted-foreground">
          {err instanceof Error ? err.message : String(err)}
        </Text>
      </Surface>
    );
  }

  return (
    <View testID={testBase()} class="w-full">
      {rendered}
    </View>
  );
}
