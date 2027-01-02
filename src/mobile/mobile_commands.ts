import { t } from "nsh/i18n";
import { COMMAND_IDS, commandBus } from "../actions";
import {
  pushMobileSheet,
  pushMobileSheetTab,
  setMobilePanel,
} from "../store";

/** Registers mobile panel-switching and **Sheet** commands on the shared command bus. */
export function registerMobileCommands(): () => void {
  const stops: Array<() => void> = [];

  stops.push(
    commandBus.registerCommand({
      id: COMMAND_IDS.mobilePanelSidebar,
      label: () => t("mobile.actions.openSidebar"),
      group: () => t("shell.commandCenter.groupNavigation"),
      run: () => setMobilePanel("sidebar"),
    }),
  );

  stops.push(
    commandBus.registerCommand({
      id: COMMAND_IDS.mobilePanelWorkspace,
      label: () => t("mobile.actions.openWorkspace"),
      group: () => t("shell.commandCenter.groupNavigation"),
      run: () => setMobilePanel("workspace"),
    }),
  );

  stops.push(
    commandBus.registerCommand({
      id: COMMAND_IDS.mobilePanelInfo,
      label: () => t("mobile.actions.openInfo"),
      group: () => t("shell.commandCenter.groupNavigation"),
      run: () => setMobilePanel("info"),
    }),
  );

  stops.push(
    commandBus.registerCommand({
      id: COMMAND_IDS.mobileSheetOpen,
      label: () => t("mobile.actions.openSheet"),
      group: () => t("shell.commandCenter.groupLayout"),
      run: () => {
        pushMobileSheet({
          title: t("mobile.sheet.detailsTitle"),
          description: t("mobile.sheet.detailsDesc"),
        });
      },
    }),
  );

  stops.push(
    commandBus.registerCommand({
      id: COMMAND_IDS.mobileSheetOpenTab,
      label: () => t("mobile.actions.openSheetTab"),
      group: () => t("shell.commandCenter.groupLayout"),
      run: () => {
        pushMobileSheetTab({
          target: {
            kind: "subagent",
            subagentId: "sub_preview_01",
            title: t("mobile.sheet.subagentTitle"),
            summary: t("mobile.sheet.subagentDesc"),
          },
        });
      },
    }),
  );

  return () => {
    for (const stop of stops) stop();
  };
}
