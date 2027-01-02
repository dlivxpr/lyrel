import { t } from "nsh/i18n";
import { AlertDialog } from "../../ui";

/** Mandatory explicit trusted-code confirmation before enabling global `pluginsEnabled`. */
export async function confirmEnablePluginsTrust(hostLabel: string): Promise<boolean> {
  const choice = await AlertDialog.show({
    title: t("plugins.settings.trustConfirmTitle"),
    description: `${t("plugins.settings.trustConfirmDesc")} (${hostLabel})`,
    closeOnEscape: true,
    closeOnBackdropPress: false,
    actions: [
      { id: "cancel", label: t("plugins.settings.trustConfirmCancel"), role: "cancel" },
      { id: "confirm", label: t("plugins.settings.trustConfirmAction"), role: "destructive" },
    ],
  });
  return choice.action === "confirm";
}

/** Explicit per-plugin trusted-code confirmation before enabling a single plugin. */
export async function confirmEnableSinglePlugin(
  pluginId: string,
  hostLabel: string,
): Promise<boolean> {
  const choice = await AlertDialog.show({
    title: t("plugins.settings.pluginEnableConfirmTitle", { pluginId }),
    description: `${t("plugins.settings.pluginEnableConfirmDesc")} (${hostLabel})`,
    closeOnEscape: true,
    closeOnBackdropPress: false,
    actions: [
      { id: "cancel", label: t("plugins.settings.trustConfirmCancel"), role: "cancel" },
      { id: "confirm", label: t("plugins.settings.pluginEnableConfirmAction"), role: "destructive" },
    ],
  });
  return choice.action === "confirm";
}

/** Confirmation before removing a plugin, stating that its data directory is preserved. */
export async function confirmRemovePlugin(
  pluginId: string,
  dataDir: string,
  hostLabel: string,
): Promise<boolean> {
  const choice = await AlertDialog.show({
    title: t("plugins.settings.removeConfirmTitle", { pluginId }),
    description: `${t("plugins.settings.removeConfirmDesc", { dataDir })} (${hostLabel})`,
    closeOnEscape: true,
    closeOnBackdropPress: false,
    actions: [
      { id: "cancel", label: t("plugins.settings.removeConfirmCancel"), role: "cancel" },
      { id: "remove", label: t("plugins.settings.removeConfirmAction"), role: "destructive" },
    ],
  });
  return choice.action === "remove";
}
