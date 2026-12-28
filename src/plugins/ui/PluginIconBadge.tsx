/**
 * Safe icon renderer for untrusted Plugin SVG icons backed by
 * `PluginSvgCache.validateCached` (SHA-256 cached XML whitelist sanitizer).
 * Falls back cleanly to a generic Lucide icon whenever an SVG is missing,
 * invalid, scripted, references external hosts, or exceeds 64 KiB.
 */
import { computed, effect, Image, token, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import { Icon, currentDensity, type IconSize } from "../../ui";
import { sanitizePluginSvgIcon } from "./plugin_ui_client";

export interface PluginIconBadgeProps {
  /** Plugin identifier used for accessible labeling. */
  pluginId: string;
  /** Optional raw untrusted inline SVG markup. */
  svg?: string | null;
  /** Slot size (`"sm"` | `"md"` | `"lg"`). Defaults to `"md"`. */
  size?: IconSize;
  /** Optional stable test identifier. */
  testID?: string;
  /** Notified whenever an invalid/oversized SVG fell back to the safe placeholder icon. */
  onFallback?: (event: { reason: string }) => void;
}

/**
 * Renders a sanitized Plugin SVG icon inside a semantic container, or falls
 * back to a safe Lucide placeholder icon if validation fails.
 */
export function PluginIconBadge(props: PluginIconBadgeProps): JSX.Element {
  const px = () => currentDensity().icons[props.size ?? "md"];
  const boxPx = () => px() + 14;
  const result = computed(() => sanitizePluginSvgIcon(props.svg));
  const usesCurrentColor = computed(() => Boolean(props.svg && /\bcurrentColor\b/i.test(props.svg)));

  effect(() => {
    const res = result();
    if (res.usedFallback && res.reason) {
      props.onFallback?.({ reason: res.reason });
    }
  });

  return (
    <View
      testID={props.testID}
      role="image"
      accessibilityLabel={
        result().usedFallback
          ? t("plugins.settings.iconFallbackLabel", { pluginId: props.pluginId })
          : props.pluginId
      }
      accessibilityDescription={
        result().usedFallback
          ? `fallback:${result().reason ?? "invalid_svg"}`
          : result().uri
            ? `cached-svg:${result().sha256 ?? ""}`
            : "generic-icon"
      }
      class="shrink-0 items-center justify-center rounded-(--radius) border border-border bg-muted"
      style={{ width: boxPx(), height: boxPx() }}
    >
      {() => {
        const res = result();
        if (res.uri) {
          return (
            <Image
              src={res.uri}
              style={{
                width: px(),
                height: px(),
                objectFit: "contain",
                tintColor: usesCurrentColor() ? token("foreground") : undefined,
              }}
            />
          );
        }
        return (
          <Icon
            name="sparkles"
            size={props.size ?? "md"}
            tone={res.usedFallback ? "warning" : "muted-foreground"}
          />
        );
      }}
    </View>
  );
}
