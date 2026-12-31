import { openUrl, signal, Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import type { TailscaleStatusDto } from "lyrel-native";
import {
  AlertDialog,
  Button,
  Icon,
  IconButton,
  SettingsRow,
  SettingsRowChildren,
  Switch,
} from "../ui";

const TAILSCALE_DOWNLOAD_URL = "https://tailscale.com/download";

export interface TailscaleRowProps {
  readonly status: TailscaleStatusDto | null;
  readonly busy?: boolean;
  readonly disabled?: boolean;
  readonly error?: string | null;
  readonly onRefresh?: () => void | Promise<void>;
  readonly onSetEnabled?: (enabled: boolean, confirmed: boolean) => void | Promise<void>;
  readonly onCopyAddress?: (address: string) => void | Promise<void>;
}

function describeTailscaleHint(status: TailscaleStatusDto | null): string {
  if (!status) return t("devices.tailscale.hint");
  switch (status.state) {
    case "unavailable":
      return t("devices.tailscale.unavailable");
    case "waiting":
      return t("devices.tailscale.waiting");
    case "on":
      return status.lockedBy === "main"
        ? t("devices.tailscale.alwaysOn")
        : t("devices.tailscale.hint");
    default:
      return t("devices.tailscale.hint");
  }
}

/**
 * Paseo-aligned Tailscale row inside `Ways to connect`:
 * - `unavailable`: shows hint, `"Get Tailscale"` external link, and Refresh button
 * - `off` / `on` / `waiting`: shows Switch (asks confirmation if disabling cuts current connection)
 * - When `address` is present: reveals nested copyable `<ip>:<port>` row
 */
export function TailscaleRow(props: TailscaleRowProps): JSX.Element {
  const copied = signal(false);

  const handleToggle = async (next: boolean) => {
    if (!props.onSetEnabled || props.disabled || props.busy) return;
    if (!next && props.status?.disconnectsCurrentConnection) {
      const choice = await AlertDialog.show({
        title: t("devices.tailscale.confirmTitle"),
        description: t("devices.tailscale.confirmMessage"),
        actions: [
          { id: "cancel", label: t("common.actions.cancel"), role: "cancel" },
          {
            id: "confirm",
            label: t("devices.tailscale.confirmAction"),
            role: "destructive",
          },
        ],
      });
      if (choice.action !== "confirm") return;
      await props.onSetEnabled(false, true);
      return;
    }
    await props.onSetEnabled(next, false);
  };

  const handleCopy = async (addr: string) => {
    if (!props.onCopyAddress) return;
    await props.onCopyAddress(addr);
    copied.set(true);
    setTimeout(() => copied.set(false), 1800);
  };

  return (
    <View testID="devices-tailscale-row">
      {() => {
        const st = props.status;
        const isUnavailable = !st || st.state === "unavailable";
        const isOn = st?.state === "on" || st?.state === "waiting";
        const locked = Boolean(st?.lockedBy);

        return (
          <>
            <SettingsRow
              leading={<Icon name="network" size="sm" tone="muted-foreground" />}
              label="Tailscale"
              hint={describeTailscaleHint(st)}
              error={props.error}
              control={
                <View class="flex-row items-center gap-2">
                  {isUnavailable && props.onRefresh ? (
                    <IconButton
                      testID="devices-tailscale-refresh"
                      icon="rotate-cw"
                      size="sm"
                      variant="ghost"
                      loading={Boolean(props.busy)}
                      disabled={Boolean(props.disabled) || Boolean(props.busy)}
                      accessibilityLabel={t("devices.refresh")}
                      onPress={() => void props.onRefresh?.()}
                    />
                  ) : null}
                  {isUnavailable ? (
                    <Button
                      testID="devices-tailscale-install-link"
                      variant="ghost"
                      size="sm"
                      onPress={() => {
                        void openUrl(TAILSCALE_DOWNLOAD_URL).catch(() => {});
                      }}
                    >
                      <View class="flex-row items-center gap-1">
                        <Text class="text-xs text-muted-foreground">
                          {t("devices.tailscale.install")}
                        </Text>
                        <Icon name="arrow-up-right" size="xs" tone="muted-foreground" />
                      </View>
                    </Button>
                  ) : (
                    <Switch
                      testID="devices-tailscale-switch"
                      size="sm"
                      checked={isOn}
                      disabled={Boolean(props.disabled) || Boolean(props.busy) || locked}
                      accessibilityLabel="Tailscale"
                      onChange={({ checked }) => void handleToggle(checked)}
                    />
                  )}
                </View>
              }
            />
            {st?.address ? (
              <SettingsRowChildren>
                <SettingsRow
                  testID="devices-tailscale-address"
                  label={st.address}
                  hint={t("devices.tailscale.address")}
                  control={
                    <Button
                      testID="devices-tailscale-copy-btn"
                      variant="outline"
                      size="sm"
                      onPress={() => void handleCopy(st.address!)}
                    >
                      <View class="flex-row items-center gap-1.5">
                        <Icon
                          name={copied() ? "check" : "copy"}
                          size="xs"
                          tone="muted-foreground"
                        />
                        <Text class="text-xs font-medium text-foreground">
                          {copied() ? t("devices.copied") : t("common.actions.copy")}
                        </Text>
                      </View>
                    </Button>
                  }
                />
              </SettingsRowChildren>
            ) : null}
          </>
        );
      }}
    </View>
  );
}
