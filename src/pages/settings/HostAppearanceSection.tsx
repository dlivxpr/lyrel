import { signal, Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import { HostRuntime, type HostSummaryDto } from "lyrel-native";
import { refreshDirectoryMirror } from "../../store/workspace_catalog_store";
import { getHostBadgeMode, setHostBadgeMode, type HostBadgeMode } from "../../store";
import {
  AdaptiveModalSheet,
  Badge,
  Button,
  Field,
  Icon,
  IconButton,
  identityColor,
  Input,
  Select,
  SettingsCard,
  SettingsRow,
  SettingsSection,
} from "../../ui";
import {
  getHostAppearance,
  HOST_APPEARANCE_COLORS,
  HOST_APPEARANCE_ICONS,
  hostAppearanceIconToLucide,
  hydrateHostAppearance,
  setHostAppearance,
  type HostAppearanceColor,
  type HostAppearanceIcon,
} from "./settings_preferences";

export interface HostAppearanceSectionProps {
  readonly host: HostSummaryDto;
  readonly onHostRenamed?: () => void;
}

const BADGE_MODES: readonly HostBadgeMode[] = ["name", "icon", "hidden"];

/**
 * Per-host Appearance card matching `paseo/packages/app/src/screens/settings/host-appearance-section.tsx`:
 * Name (with inline rename modal), Icon, Color, Sidebar badge mode, and live BadgePreview.
 */
export function HostAppearanceSection(props: HostAppearanceSectionProps): JSX.Element {
  void hydrateHostAppearance();

  const renameOpen = signal(false);
  const renameDraft = signal(props.host.label);
  const renameBusy = signal(false);
  const renameError = signal<string | null>(null);

  const appearance = () => getHostAppearance(props.host.hostId);
  const badgeMode = () => getHostBadgeMode(props.host.hostId);

  const openRename = () => {
    renameDraft.set(props.host.label);
    renameError.set(null);
    renameOpen.set(true);
  };

  const submitRename = async () => {
    const nextLabel = renameDraft().trim();
    if (!nextLabel || renameBusy()) return;
    if (nextLabel === props.host.label.trim()) {
      renameOpen.set(false);
      return;
    }
    renameBusy.set(true);
    renameError.set(null);
    try {
      await HostRuntime.updateHost(props.host.hostId, { label: nextLabel });
      await refreshDirectoryMirror();
      renameOpen.set(false);
      props.onHostRenamed?.();
    } catch (err) {
      renameError.set(err instanceof Error ? err.message : String(err));
    } finally {
      renameBusy.set(false);
    }
  };

  const iconOptions = () => [
    { value: "auto", title: t("settings.host.appearance.icon.auto") },
    ...HOST_APPEARANCE_ICONS.map((icon) => ({
      value: icon,
      title: t(`settings.host.appearance.icon.options.${icon}` as Parameters<typeof t>[0]),
    })),
  ];

  const colorOptions = () =>
    HOST_APPEARANCE_COLORS.map((color) => ({
      value: color,
      title: t(`settings.host.appearance.color.options.${color}` as Parameters<typeof t>[0]),
    }));

  const badgeOptions = () =>
    BADGE_MODES.map((mode) => ({
      value: mode,
      title: t(`settings.host.appearance.badge.options.${mode}` as Parameters<typeof t>[0]),
    }));

  const resolvedIconName = () => hostAppearanceIconToLucide(appearance().icon);

  return (
    <SettingsSection
      testID="host-appearance-section"
      title={t("settings.host.appearance.title")}
    >
      <SettingsCard>
        <SettingsRow
          label={t("settings.host.appearance.name.label")}
          control={
            <View class="flex-row items-center gap-2">
              <Text class="text-sm text-muted-foreground">{props.host.label}</Text>
              <IconButton
                testID="host-page-label-edit-button"
                icon="pencil"
                size="sm"
                variant="ghost"
                accessibilityLabel={t("settings.host.daemon.rename.editLabel")}
                onPress={openRename}
              />
            </View>
          }
        />

        <SettingsRow
          label={t("settings.host.appearance.icon.label")}
          control={
            <Select
              testID="host-appearance-icon"
              size="sm"
              presentation="auto"
              value={appearance().icon ?? "auto"}
              leadingIcon={<Icon name={resolvedIconName()} size="sm" tone="muted-foreground" />}
              accessibilityLabel={t("settings.host.appearance.icon.label")}
              items={iconOptions()}
              onChange={({ value }) => {
                setHostAppearance(props.host.hostId, {
                  icon:
                    value && value !== "auto" && HOST_APPEARANCE_ICONS.includes(value as HostAppearanceIcon)
                      ? (value as HostAppearanceIcon)
                      : null,
                });
              }}
            />
          }
        />

        <SettingsRow
          label={t("settings.host.appearance.color.label")}
          control={
            <Select
              testID="host-appearance-color"
              size="sm"
              presentation="auto"
              value={appearance().color}
              leadingIcon={
                <View
                  class="size-3.5 rounded-full border border-border"
                  style={
                    appearance().color !== "none"
                      ? { backgroundColor: identityColor(appearance().color as Exclude<HostAppearanceColor, "none">) }
                      : undefined
                  }
                />
              }
              accessibilityLabel={t("settings.host.appearance.color.label")}
              items={colorOptions()}
              onChange={({ value }) => {
                if (value && HOST_APPEARANCE_COLORS.includes(value as HostAppearanceColor)) {
                  setHostAppearance(props.host.hostId, {
                    color: value as HostAppearanceColor,
                  });
                }
              }}
            />
          }
        />

        <SettingsRow
          label={t("settings.host.appearance.badge.label")}
          control={
            <Select
              testID="host-appearance-badge-display"
              size="sm"
              presentation="auto"
              value={badgeMode()}
              accessibilityLabel={t("settings.host.appearance.badge.label")}
              items={badgeOptions()}
              onChange={({ value }) => {
                if (value === "name" || value === "icon" || value === "hidden") {
                  setHostBadgeMode(props.host.hostId, value);
                }
              }}
            />
          }
        />

        {/* Live Sidebar Badge Preview */}
        <View
          testID="host-appearance-preview"
          class="gap-1.5 border-t border-border bg-sidebar px-4 py-3"
        >
          <Text class="text-sm font-medium text-sidebar-foreground">
            {t("settings.host.appearance.preview.workspaceName")}
          </Text>
          {() => {
            const mode = badgeMode();
            if (mode === "hidden") {
              return (
                <Text class="text-xs text-muted-foreground">
                  {t("settings.host.appearance.badge.options.hidden")}
                </Text>
              );
            }
            const col = appearance().color;
            return (
              <View class="flex-row items-center gap-1.5">
                <Badge variant="outline" size="sm">
                  <View class="flex-row items-center gap-1">
                    {col !== "none" ? (
                      <View
                        class="size-2 rounded-full"
                        style={{ backgroundColor: identityColor(col) }}
                      />
                    ) : null}
                    <Icon name={resolvedIconName()} size="xs" tone="muted-foreground" />
                    {mode === "name" ? (
                      <Text class="text-xs text-muted-foreground">{props.host.label}</Text>
                    ) : null}
                  </View>
                </Badge>
              </View>
            );
          }}
        </View>
      </SettingsCard>

      <AdaptiveModalSheet
        testID="host-page-rename-modal"
        open={renameOpen()}
        title={t("settings.host.daemon.rename.title")}
        maxWidth={440}
        onOpenChange={({ open }) => {
          if (!open && !renameBusy()) renameOpen.set(false);
        }}
        footer={
          <View class="flex-row justify-end gap-2">
            <Button
              variant="ghost"
              size="sm"
              disabled={renameBusy()}
              onPress={() => renameOpen.set(false)}
            >
              {t("common.actions.cancel")}
            </Button>
            <Button
              testID="host-page-rename-submit"
              variant="primary"
              size="sm"
              loading={renameBusy()}
              disabled={!renameDraft().trim() || renameBusy()}
              onPress={() => void submitRename()}
            >
              {t("settings.host.daemon.rename.submit")}
            </Button>
          </View>
        }
      >
        <Field label={t("settings.host.appearance.name.label")} error={renameError() ?? undefined}>
          <Input
            testID="host-page-rename-input"
            autoFocus
            value={renameDraft()}
            placeholder={t("settings.host.daemon.rename.placeholder")}
            accessibilityLabel={t("settings.host.appearance.name.label")}
            onChange={({ value }) => {
              renameDraft.set(value);
              if (renameError()) renameError.set(null);
            }}
            onSubmit={() => void submitRename()}
          />
        </Field>
      </AdaptiveModalSheet>
    </SettingsSection>
  );
}
