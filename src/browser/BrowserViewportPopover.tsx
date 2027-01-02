import { Scroll, Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import { Badge, Button, Icon, Input, Popover, Separator } from "../ui";
import {
  BROWSER_VIEWPORT_PRESETS,
  BROWSER_ZOOM_LEVELS,
  resolveBrowserViewportIcon,
  type BrowserViewportMode,
  type BrowserViewportPreset,
  type BrowserViewportPresetId,
  type BrowserZoomLevel,
} from "./viewport";

export interface BrowserViewportPopoverProps {
  open: boolean;
  activeViewportMode: BrowserViewportMode;
  activeViewportPreset: BrowserViewportPreset;
  activeViewportLabel: string;
  activeZoom: BrowserZoomLevel;
  customWidthDraft: string;
  customHeightDraft: string;
  customViewportError: string | null;
  onOpenChange: (open: boolean) => void;
  onSelectPreset: (presetId: BrowserViewportPresetId) => void;
  onCustomWidthChange: (value: string) => void;
  onCustomHeightChange: (value: string) => void;
  onApplyCustomViewport: () => void;
  onSelectZoom: (level: BrowserZoomLevel) => void;
}

export function BrowserViewportPopover(props: BrowserViewportPopoverProps): JSX.Element {
  return (
    <Popover
      open={props.open}
      placement="bottom"
      align="end"
      offset={4}
      onOpenChange={({ open }) => props.onOpenChange(open)}
      trigger={
        <Button
          testID="browser-viewport-trigger"
          variant="outline"
          size="sm"
          hasPopup
          expanded={props.open}
          accessibilityLabel={t("browser.viewport.switcherLabel", {
            name: props.activeViewportLabel,
          })}
        >
          <View class="flex-row items-center gap-1.5">
            <Icon
              name={resolveBrowserViewportIcon(props.activeViewportMode)}
              size="sm"
              tone="muted-foreground"
            />
            <Text class="max-w-28 truncate text-xs font-medium text-foreground">
              {props.activeViewportLabel}
            </Text>
            {() =>
              props.activeZoom !== 1 ? (
                <Badge size="sm" variant="secondary">
                  <Text class="text-[11px] tabular-nums">
                    {`${Math.round(props.activeZoom * 100)}%`}
                  </Text>
                </Badge>
              ) : null
            }
            <Icon name="chevron-down" size="xs" tone="muted-foreground" />
          </View>
        </Button>
      }
    >
      <View testID="browser-viewport-popover-content" class="w-80 gap-2">
        <View class="flex-row items-center justify-between gap-2 px-1">
          <Text role="header" class="text-xs font-semibold text-foreground">
            {t("browser.viewport.heading")}
          </Text>
          <Text class="text-xs tabular-nums text-muted-foreground">
            {() => `${Math.round(props.activeZoom * 100)}%`}
          </Text>
        </View>

        <Scroll fadingEdgeLength={12} style={{ maxHeight: 240 }}>
          <View class="gap-0.5 pr-1">
            {() =>
              BROWSER_VIEWPORT_PRESETS.map((preset) => {
                const selected =
                  props.activeViewportMode !== "custom" && preset.id === props.activeViewportPreset.id;
                const dimensions =
                  preset.width && preset.height
                    ? `${preset.width} × ${preset.height}`
                    : t("browser.viewport.responsiveDimensions");
                return (
                  <Button
                    testID={`browser-viewport-option-${preset.id}`}
                    variant="ghost"
                    size="sm"
                    selected={selected}
                    onPress={() => props.onSelectPreset(preset.id)}
                    class="w-full justify-between rounded-md px-2"
                  >
                    <View class="min-w-0 flex-1 flex-row items-center justify-between gap-2">
                      <View class="min-w-0 flex-1 flex-row items-center gap-2">
                        <Icon
                          name={resolveBrowserViewportIcon(preset.id)}
                          size="sm"
                          tone={selected ? "primary" : "muted-foreground"}
                        />
                        <Text class="truncate text-xs text-foreground">
                          {t(preset.labelKey as Parameters<typeof t>[0])}
                        </Text>
                      </View>
                      <View class="shrink-0 flex-row items-center gap-1.5">
                        <Text class="text-xs tabular-nums text-muted-foreground">
                          {dimensions}
                        </Text>
                        {selected ? <Icon name="check" size="xs" tone="primary" /> : null}
                      </View>
                    </View>
                  </Button>
                );
              })
            }
          </View>
        </Scroll>

        <Separator />

        {/* Custom dimensions */}
        <View class="gap-1.5 px-1">
          <Text class="text-xs font-medium text-muted-foreground">
            {t("browser.viewport.custom")}
          </Text>
          <View class="flex-row items-center gap-1.5">
            <View class="flex-1">
              <Input
                testID="browser-viewport-custom-width"
                size="sm"
                value={props.customWidthDraft}
                placeholder={t("browser.viewport.widthPlaceholder")}
                accessibilityLabel={t("browser.viewport.customWidthLabel")}
                onChange={({ value }) => props.onCustomWidthChange(value)}
                onSubmit={() => props.onApplyCustomViewport()}
              />
            </View>
            <Text class="text-xs text-muted-foreground">×</Text>
            <View class="flex-1">
              <Input
                testID="browser-viewport-custom-height"
                size="sm"
                value={props.customHeightDraft}
                placeholder={t("browser.viewport.heightPlaceholder")}
                accessibilityLabel={t("browser.viewport.customHeightLabel")}
                onChange={({ value }) => props.onCustomHeightChange(value)}
                onSubmit={() => props.onApplyCustomViewport()}
              />
            </View>
            <Button
              testID="browser-viewport-custom-apply"
              variant="outline"
              size="sm"
              onPress={() => props.onApplyCustomViewport()}
            >
              {t("browser.viewport.applyCustom")}
            </Button>
          </View>
          {() =>
            props.customViewportError ? (
              <Text testID="browser-viewport-custom-error" class="text-xs text-destructive">
                {props.customViewportError}
              </Text>
            ) : null
          }
        </View>

        <Separator />

        {/* Zoom selector */}
        <View class="gap-1.5 px-1">
          <Text class="text-xs font-medium text-muted-foreground">
            {t("browser.viewport.zoomLabel")}
          </Text>
          <View class="flex-row flex-wrap items-center gap-1">
            {BROWSER_ZOOM_LEVELS.map((level) => {
              const pct = Math.round(level * 100);
              const active = () => props.activeZoom === level;
              return (
                <Button
                  testID={`browser-viewport-zoom-${pct}`}
                  variant={active() ? "secondary" : "ghost"}
                  selected={active()}
                  size="sm"
                  onPress={() => props.onSelectZoom(level)}
                >
                  <Text class="text-xs tabular-nums">
                    {t("browser.viewport.zoomOption", { zoom: pct })}
                  </Text>
                </Button>
              );
            })}
          </View>
        </View>
      </View>
    </Popover>
  );
}
