import { platform } from "nsh";
import { focusedWindow } from "nsh/desktop";
import { t } from "nsh/i18n";
import { COMMAND_IDS, commandBus } from "../actions";
import { isMultiWindowSupported } from "../router";

/** Builds the reactive native desktop / iPad application menu tree. */
export function buildAppMenu() {
  const macAppMenu =
    platform.os === "macos"
      ? [
          {
            label: "Lyrel",
            submenu: [
              { role: "about" as const },
              { type: "separator" as const },
              commandBus.menuItem(COMMAND_IDS.navSettings),
              { type: "separator" as const },
              { role: "hide" as const },
              { role: "hideOthers" as const },
              { role: "showAll" as const },
              { type: "separator" as const },
              { role: "quit" as const },
            ],
          },
        ]
      : [];
  const editMenu = {
    label: t("shell.menu.edit"),
    submenu: [
      { role: "undo" as const },
      { role: "redo" as const },
      { type: "separator" as const },
      { role: "cut" as const },
      { role: "copy" as const },
      { role: "paste" as const },
      { role: "selectAll" as const },
    ],
  };
  const windowMenu = [
    {
      label: t("shell.menu.window"),
      submenu: [
        { role: "minimize" as const },
        { role: "zoom" as const },
        { type: "separator" as const },
        platform.os === "macos"
          ? { role: "close" as const }
          : { label: t("shell.menu.closeWindow"), onSelect: () => focusedWindow()?.close() },
      ],
    },
  ];
  return [
    ...macAppMenu,
    {
      label: t("shell.menu.file"),
      submenu: [
        commandBus.menuItem(COMMAND_IDS.workspaceNew),
        isMultiWindowSupported() ? commandBus.menuItem(COMMAND_IDS.workspaceOpenFolder) : null,
        isMultiWindowSupported() ? commandBus.menuItem(COMMAND_IDS.windowNew) : null,
        { type: "separator" as const },
        commandBus.menuItem(COMMAND_IDS.navSettings),
      ],
    },
    editMenu,
    {
      label: t("shell.menu.view"),
      submenu: [
        commandBus.menuItem(COMMAND_IDS.commandCenterOpen),
        { label: t("shell.menu.toggleFullScreen"), role: "toggleFullScreen" as const },
        commandBus.menuItem(COMMAND_IDS.focusModeToggle),
        commandBus.menuItem(COMMAND_IDS.sidebarToggle),
        commandBus.menuItem(COMMAND_IDS.sidebarToggleHostBadges),
        { type: "separator" as const },
        commandBus.menuItem(COMMAND_IDS.sidebarSortLastPrompt),
        commandBus.menuItem(COMMAND_IDS.sidebarSortUpdated),
        { type: "separator" as const },
        commandBus.menuItem(COMMAND_IDS.dockSplitSide),
        commandBus.menuItem(COMMAND_IDS.dockToggleZoom),
        { type: "separator" as const },
        commandBus.menuItem(COMMAND_IDS.navSchedules),
        commandBus.menuItem(COMMAND_IDS.navGallery),
        commandBus.menuItem(COMMAND_IDS.themeToggle),
        commandBus.menuItem(COMMAND_IDS.localeToggle),
      ],
    },
    ...windowMenu,
    { label: t("shellShortcuts.helpMenu"), submenu: [commandBus.menuItem(COMMAND_IDS.keyboardShortcuts)] },
  ];
}

/** Builds the desktop Dock / taskbar quick-action menu items. */
export function buildDockMenu() {
  return [
    commandBus.menuItem(COMMAND_IDS.workspaceNew),
    commandBus.menuItem(COMMAND_IDS.navSettings),
  ];
}
