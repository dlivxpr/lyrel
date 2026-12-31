import { Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import type { TunnelProviderInfoDto } from "lyrel-native";
import {
  Icon,
  Menu,
  MenuItem,
  SettingsInfoTip,
  Spinner,
} from "../ui";

/** Loading state for the host's built-in tunnel providers (`paseo/packages/app/src/tunnels/provider-picker.tsx`). */
export type TunnelProvidersLoad =
  | { readonly status: "loading" }
  | { readonly status: "error"; readonly message: string | null }
  | { readonly status: "ready"; readonly providers: readonly TunnelProviderInfoDto[] };

export interface TunnelProviderMenuItemsProps {
  readonly load: TunnelProvidersLoad;
  readonly onRetry: () => void;
  readonly onSelect: (providerId: string) => void;
  /** Holds every provider while a tunnel is opening. */
  readonly disabled?: boolean;
  /** Whether choosing a provider closes the menu (default `true`). */
  readonly closeOnSelect?: boolean;
  /** Prefix for items: `-loading`, `-retry`, and `-provider-<id>`. */
  readonly testID: string;
}

function providerDetail(provider: TunnelProviderInfoDto): string | null {
  const { availability } = provider;
  if (availability.status === "available") {
    return provider.description ?? availability.detail ?? null;
  }
  if (availability.reason && availability.fixHint) {
    return `${availability.reason}\n${availability.fixHint}`;
  }
  return availability.reason ?? availability.fixHint ?? null;
}

/**
 * Tunnel provider menu items matching `paseo/packages/app/src/tunnels/provider-picker.tsx`.
 * Unavailable providers remain listed and disabled with their reason and fix hint behind an info tip.
 */
export function TunnelProviderMenuItems(props: TunnelProviderMenuItemsProps): JSX.Element {
  return (
    <>
      {() => {
        const load = props.load;
        if (load.status === "loading") {
          return (
            <MenuItem
              testID={`${props.testID}-loading`}
              disabled
              closeOnSelect={false}
            >
              <View class="flex-row items-center gap-2">
                <Spinner size="sm" />
                <Text class="text-xs text-muted-foreground">
                  {t("tunnels.loadingProviders")}
                </Text>
              </View>
            </MenuItem>
          );
        }

        if (load.status === "error") {
          return (
            <MenuItem
              testID={`${props.testID}-retry`}
              icon="rotate-cw"
              closeOnSelect={false}
              onSelect={props.onRetry}
            >
              <View class="gap-0.5">
                <Text class="text-sm text-popover-foreground">{t("tunnels.retry")}</Text>
                {load.message ? (
                  <Text class="text-xs text-muted-foreground">{load.message}</Text>
                ) : null}
              </View>
            </MenuItem>
          );
        }

        if (load.providers.length === 0) {
          return (
            <View class="px-3 py-2">
              <Text class="text-xs text-muted-foreground">{t("tunnels.noProviders")}</Text>
            </View>
          );
        }

        return load.providers.map((provider) => {
          const available = provider.availability.status === "available";
          const detail = providerDetail(provider);
          const itemTestId = `${props.testID}-provider-${provider.id}`;
          return (
            <MenuItem
              testID={itemTestId}
              disabled={!available || Boolean(props.disabled)}
              closeOnSelect={props.closeOnSelect ?? true}
              onSelect={() => props.onSelect(provider.id)}
            >
              <View class="min-w-0 flex-1 flex-row items-center justify-between gap-2">
                <Text class="min-w-0 flex-1 truncate text-sm text-popover-foreground">
                  {provider.label}
                </Text>
                {!available || detail ? (
                  <View class="shrink-0 flex-row items-center gap-1.5">
                    {!available ? (
                      <Text class="text-xs text-muted-foreground">
                        {t("tunnels.unavailable")}
                      </Text>
                    ) : null}
                    {detail ? (
                      <SettingsInfoTip
                        title={provider.label}
                        info={detail}
                        testID={`${itemTestId}-info`}
                      />
                    ) : null}
                  </View>
                ) : null}
              </View>
            </MenuItem>
          );
        });
      }}
    </>
  );
}

export interface TunnelsProviderPickerProps {
  readonly load: TunnelProvidersLoad;
  readonly onRetry: () => void;
  readonly onSelect: (providerId: string) => void;
  readonly disabled?: boolean;
  readonly closeOnSelect?: boolean;
  readonly label?: string;
  readonly testID?: string;
}

/**
 * Anchored menu picker for selecting a built-in tunnel provider (`Add tunnel`).
 * Uses a styled `<View>` trigger directly inside `<Menu>` (never nesting `<Button>`).
 */
export function TunnelsProviderPicker(props: TunnelsProviderPickerProps): JSX.Element {
  const testBase = () => props.testID ?? "tunnel-provider-picker";
  const triggerLabel = () => props.label ?? t("mcpServer.urls.tunnelAdd");

  return (
    <Menu
      testID={`${testBase()}-menu`}
      presentation="auto"
      placement="bottom"
      align="end"
      popupClass="min-w-64"
      trigger={
        <View
          testID={testBase()}
          role="button"
          focusable={!props.disabled}
          accessibilityLabel={triggerLabel()}
          accessibilityState={{ disabled: Boolean(props.disabled) }}
          class={`h-8 flex-row items-center gap-1.5 rounded-full border border-border bg-surface-1 px-3 ${
            props.disabled
              ? "opacity-50"
              : "hover:bg-surface-hover active:bg-surface-selected focus-visible:ring-2 focus-visible:ring-ring"
          }`}
        >
          <Text class="text-xs font-medium text-foreground">{triggerLabel()}</Text>
          <Icon name="chevron-down" size="xs" tone="muted-foreground" />
        </View>
      }
    >
      <TunnelProviderMenuItems
        load={props.load}
        disabled={props.disabled}
        closeOnSelect={props.closeOnSelect}
        onRetry={props.onRetry}
        onSelect={props.onSelect}
        testID={testBase()}
      />
    </Menu>
  );
}
