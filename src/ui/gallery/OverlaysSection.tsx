import { signal, Text, View, type JSX, type SheetDetent } from "nsh";
import { t } from "nsh/i18n";
import { Button } from "../controls";
import { Icon } from "../icons";
import {
  Accordion,
  AccordionHeader,
  AccordionItem,
  AccordionPanel,
  AccordionTrigger,
  AlertDialog,
  Collapsible,
  Command,
  ContextMenu,
  Dialog,
  HoverCard,
  Menu,
  MenuItem,
  MenuSeparator,
  Popover,
  Sheet,
  Submenu,
  Tab,
  Tabs,
  Tooltip,
  type CommandItem,
} from "../overlays";

function formatDetent(detent: SheetDetent): string {
  if (typeof detent === "string") return detent;
  if ("height" in detent) return `${detent.height}pt`;
  return `${Math.round(detent.fraction * 100)}%`;
}

/**
 * Interactive showcase of all 13 Slice 0 navigation, menu, disclosure,
 * overlay, and command-palette controls. Automatically responds to Gallery's
 * appearance, locale, and Normal / Reduced Motion toggles.
 */
export function OverlaysSection(): JSX.Element {
  const activeTab = signal("overview");
  const pinnedWorkspace = signal(true);
  const lastAction = signal("—");
  const popoverOpen = signal(false);
  const dialogOpen = signal(false);
  const alertResult = signal("—");
  const sheetOpen = signal(false);
  const sheetDetent = signal<SheetDetent>("medium");
  const collapsibleOpen = signal(false);
  const accordionValue = signal<string[]>(["keyboard"]);
  const commandDialogOpen = signal(false);
  const lastCommand = signal("—");

  const commandItems = (): CommandItem[] => [
    {
      id: "new-session",
      label: t("gallery.overlaysGallery.menuNewSession"),
      keywords: ["agent", "chat", "session"],
      group: t("gallery.overlaysGallery.commandGroupActions"),
      shortcut: "mod+n",
    },
    {
      id: "open-terminal",
      label: t("gallery.overlaysGallery.contextOpenTerminal"),
      keywords: ["shell", "cli"],
      group: t("gallery.overlaysGallery.commandGroupActions"),
      shortcut: "mod+j",
    },
    {
      id: "duplicate-workspace",
      label: t("gallery.overlaysGallery.menuDuplicate"),
      keywords: ["copy", "clone"],
      group: t("gallery.overlaysGallery.commandGroupActions"),
    },
    {
      id: "tab-changes",
      label: t("gallery.overlaysGallery.tabChanges"),
      keywords: ["diff", "git"],
      group: t("gallery.overlaysGallery.commandGroupNavigation"),
      checked: activeTab() === "changes",
    },
    {
      id: "tab-checks",
      label: t("gallery.overlaysGallery.tabChecks"),
      keywords: ["ci", "test"],
      group: t("gallery.overlaysGallery.commandGroupNavigation"),
      checked: activeTab() === "checks",
    },
  ];

  const handleAlert = async () => {
    const res = await AlertDialog.show({
      title: t("gallery.overlaysGallery.alertTitle"),
      description: t("gallery.overlaysGallery.alertDescription"),
      actions: [
        { id: "cancel", label: t("gallery.overlaysGallery.alertCancel"), role: "cancel" },
        { id: "delete", label: t("gallery.overlaysGallery.alertDelete"), role: "destructive" },
      ],
    });
    alertResult.set(res.action ?? "dismissed");
  };

  return (
    <View testID="gallery-overlays-section" class="gap-3">
      <Text role="header" class="text-sm font-semibold text-foreground">
        {t("gallery.sections.overlays")}
      </Text>

      <View class="gap-3 rounded-(--radius) border border-border bg-card p-3">
        <Text class="text-xs font-medium text-muted-foreground">
          {t("gallery.overlaysGallery.tabsHeading")}
        </Text>
        <View class="gap-2">
          <Tabs
            testID="gallery-tabs-underline"
            variant="underline"
            value={activeTab()}
            accessibilityLabel={t("gallery.overlaysGallery.tabsHeading")}
            onChange={({ value }) => activeTab.set(value)}
          >
            <Tab value="overview">{t("gallery.overlaysGallery.tabOverview")}</Tab>
            <Tab value="changes">{t("gallery.overlaysGallery.tabChanges")}</Tab>
            <Tab value="checks">{t("gallery.overlaysGallery.tabChecks")}</Tab>
          </Tabs>

          <Tabs
            testID="gallery-tabs-pill"
            variant="pill"
            value={activeTab()}
            accessibilityLabel={t("gallery.overlaysGallery.tabsHeading")}
            onChange={({ value }) => activeTab.set(value)}
          >
            <Tab value="overview">{t("gallery.overlaysGallery.tabOverview")}</Tab>
            <Tab value="changes">{t("gallery.overlaysGallery.tabChanges")}</Tab>
            <Tab value="checks">{t("gallery.overlaysGallery.tabChecks")}</Tab>
          </Tabs>

          <Text testID="gallery-tabs-panel" class="text-xs text-muted-foreground">
            {t("gallery.overlaysGallery.tabPanelText", { tab: activeTab() })}
          </Text>
        </View>
      </View>

      <View class="gap-3 rounded-(--radius) border border-border bg-card p-3">
        <Text class="text-xs font-medium text-muted-foreground">
          {t("gallery.overlaysGallery.menusHeading")}
        </Text>
        <View class="flex-row flex-wrap items-center gap-3">
          <Menu
            testID="gallery-menu"
            trigger={
              <Button variant="outline" hasPopup>
                <Icon name="more-horizontal" size="sm" tone="foreground" />
                <Text class="text-sm font-medium text-foreground">
                  {t("gallery.overlaysGallery.menuTrigger")}
                </Text>
              </Button>
            }
          >
            <MenuItem
              icon="plus"
              shortcut="Ctrl+N"
              onSelect={() => lastAction.set("new-session")}
            >
              {t("gallery.overlaysGallery.menuNewSession")}
            </MenuItem>
            <MenuItem
              checked={pinnedWorkspace()}
              closeOnSelect={false}
              onSelect={() => {
                pinnedWorkspace.update((p) => !p);
                lastAction.set("toggle-pin");
              }}
            >
              {t("gallery.overlaysGallery.menuPinWorkspace")}
            </MenuItem>
            <Submenu
              trigger={t("gallery.overlaysGallery.menuMore")}
              backLabel={t("gallery.overlaysGallery.menuBack")}
            >
              <MenuItem icon="copy" onSelect={() => lastAction.set("duplicate")}>
                {t("gallery.overlaysGallery.menuDuplicate")}
              </MenuItem>
              <MenuItem icon="folder" onSelect={() => lastAction.set("archive")}>
                {t("gallery.overlaysGallery.menuArchive")}
              </MenuItem>
            </Submenu>
            <MenuSeparator />
            <MenuItem
              icon="trash"
              destructive
              onSelect={() => lastAction.set("delete")}
            >
              {t("gallery.overlaysGallery.menuDelete")}
            </MenuItem>
          </Menu>

          <ContextMenu
            testID="gallery-context-menu"
            trigger={
              <View class="rounded-(--radius) border border-border bg-muted px-3 py-2">
                <Text class="text-xs text-foreground">
                  {t("gallery.overlaysGallery.contextTarget")}
                </Text>
              </View>
            }
          >
            <MenuItem icon="copy" onSelect={() => lastAction.set("context-copy")}>
              {t("gallery.overlaysGallery.contextCopy")}
            </MenuItem>
            <MenuItem icon="terminal" onSelect={() => lastAction.set("context-terminal")}>
              {t("gallery.overlaysGallery.contextOpenTerminal")}
            </MenuItem>
            <MenuSeparator />
            <MenuItem icon="trash" destructive onSelect={() => lastAction.set("context-delete")}>
              {t("gallery.overlaysGallery.contextDelete")}
            </MenuItem>
          </ContextMenu>
        </View>
        <Text testID="gallery-menu-last-action" class="text-xs text-muted-foreground">
          {t("gallery.overlaysGallery.lastAction", { action: lastAction() })}
        </Text>
      </View>

      <View class="gap-3 rounded-(--radius) border border-border bg-card p-3">
        <Text class="text-xs font-medium text-muted-foreground">
          {t("gallery.overlaysGallery.floatingHeading")}
        </Text>
        <View class="flex-row flex-wrap items-center gap-3">
          <Popover
            testID="gallery-popover"
            open={popoverOpen()}
            onOpenChange={({ open }) => popoverOpen.set(open)}
            trigger={
              <Button variant="outline" hasPopup expanded={popoverOpen()}>
                {t("gallery.overlaysGallery.popoverTrigger")}
              </Button>
            }
          >
            <View class="w-56 gap-1.5">
              <Text class="text-sm font-semibold text-popover-foreground">
                {t("gallery.overlaysGallery.popoverTitle")}
              </Text>
              <Text class="text-xs text-muted-foreground">
                {t("gallery.overlaysGallery.popoverBody")}
              </Text>
            </View>
          </Popover>

          <HoverCard
            testID="gallery-hovercard"
            trigger={
              <View class="flex-row items-center gap-1.5 rounded-(--radius) border border-border bg-secondary px-3 py-1.5">
                <Icon name="info" size="sm" tone="muted-foreground" />
                <Text class="text-xs font-medium text-secondary-foreground">
                  {t("gallery.overlaysGallery.hoverCardTrigger")}
                </Text>
              </View>
            }
          >
            <View class="w-56 gap-1">
              <Text class="text-sm font-semibold text-popover-foreground">
                {t("gallery.overlaysGallery.hoverCardTitle")}
              </Text>
              <Text class="text-xs text-muted-foreground">
                {t("gallery.overlaysGallery.hoverCardBody")}
              </Text>
            </View>
          </HoverCard>

          <View
            tooltip={
              <Tooltip testID="gallery-tooltip">
                {t("gallery.overlaysGallery.tooltipText")}
              </Tooltip>
            }
            class="flex-row items-center gap-1.5 rounded-(--radius) border border-border bg-muted px-2.5 py-1.5"
          >
            <Icon name="sparkles" size="sm" tone="primary" />
            <Text class="text-xs text-foreground">
              {t("gallery.overlaysGallery.tooltipAnchor")}
            </Text>
          </View>
        </View>
      </View>

      <View class="gap-3 rounded-(--radius) border border-border bg-card p-3">
        <Text class="text-xs font-medium text-muted-foreground">
          {t("gallery.overlaysGallery.modalsHeading")}
        </Text>
        <View class="flex-row flex-wrap items-center gap-2">
          <Button
            testID="gallery-dialog-trigger"
            variant="secondary"
            hasPopup
            onPress={() => dialogOpen.set(true)}
          >
            {t("gallery.overlaysGallery.dialogTrigger")}
          </Button>
          <Button
            testID="gallery-alert-trigger"
            variant="destructive"
            hasPopup
            onPress={() => void handleAlert()}
          >
            {t("gallery.overlaysGallery.alertTrigger")}
          </Button>
          <Button
            testID="gallery-sheet-trigger"
            variant="outline"
            hasPopup
            onPress={() => sheetOpen.set(true)}
          >
            {t("gallery.overlaysGallery.sheetTrigger")}
          </Button>
        </View>

        <Text testID="gallery-alert-result" class="text-xs text-muted-foreground">
          {t("gallery.overlaysGallery.alertResult", { result: alertResult() })}
        </Text>

        <Dialog
          testID="gallery-dialog"
          open={dialogOpen()}
          accessibilityLabel={t("gallery.overlaysGallery.dialogTitle")}
          accessibilityDescription={t("gallery.overlaysGallery.dialogBody")}
          onOpenChange={({ open }) => dialogOpen.set(open)}
        >
          <View class="gap-4 p-4">
            <View class="gap-1">
              <Text role="header" class="text-base font-semibold text-popover-foreground">
                {t("gallery.overlaysGallery.dialogTitle")}
              </Text>
              <Text class="text-sm text-muted-foreground">
                {t("gallery.overlaysGallery.dialogBody")}
              </Text>
            </View>
            <View class="flex-row justify-end gap-2">
              <Button variant="ghost" onPress={() => dialogOpen.set(false)}>
                {t("gallery.overlaysGallery.dialogClose")}
              </Button>
              <Button
                variant="primary"
                onPress={() => {
                  lastAction.set("dialog-apply");
                  dialogOpen.set(false);
                }}
              >
                {t("gallery.overlaysGallery.dialogConfirm")}
              </Button>
            </View>
          </View>
        </Dialog>

        <Sheet
          testID="gallery-sheet"
          open={sheetOpen()}
          side="bottom"
          detents={["medium", "large"]}
          detent={sheetDetent()}
          accessibilityLabel={t("gallery.overlaysGallery.sheetTitle")}
          onDetentChange={({ detent }) => sheetDetent.set(detent)}
          onOpenChange={({ open }) => sheetOpen.set(open)}
          footer={
            <View class="flex-row items-center justify-between gap-2">
              <Text class="text-xs text-muted-foreground">
                {t("gallery.overlaysGallery.sheetDetentLabel", {
                  detent: formatDetent(sheetDetent()),
                })}
              </Text>
              <Button variant="primary" size="sm" onPress={() => sheetOpen.set(false)}>
                {t("gallery.overlaysGallery.sheetClose")}
              </Button>
            </View>
          }
        >
          <View class="gap-2 p-4">
            <Text role="header" class="text-base font-semibold text-popover-foreground">
              {t("gallery.overlaysGallery.sheetTitle")}
            </Text>
            <Text class="text-sm text-muted-foreground">
              {t("gallery.overlaysGallery.sheetBody")}
            </Text>
          </View>
        </Sheet>
      </View>

      <View class="gap-3 rounded-(--radius) border border-border bg-card p-3">
        <Text class="text-xs font-medium text-muted-foreground">
          {t("gallery.overlaysGallery.disclosureHeading")}
        </Text>
        <Collapsible
          testID="gallery-collapsible"
          triggerTestID="gallery-collapsible-trigger"
          open={collapsibleOpen()}
          triggerLabel={t("gallery.overlaysGallery.collapsibleTrigger")}
          onOpenChange={({ open }) => collapsibleOpen.set(open)}
          content={
            <Text class="text-sm text-muted-foreground">
              {t("gallery.overlaysGallery.collapsibleBody")}
            </Text>
          }
        />

        <Accordion
          testID="gallery-accordion"
          value={accordionValue()}
          onChange={({ value }) => accordionValue.set(value)}
        >
          <AccordionItem value="keyboard">
            <AccordionHeader>
              <AccordionTrigger>
                {t("gallery.overlaysGallery.accordionFirstTitle")}
              </AccordionTrigger>
            </AccordionHeader>
            <AccordionPanel>
              <Text class="text-sm text-muted-foreground">
                {t("gallery.overlaysGallery.accordionFirstBody")}
              </Text>
            </AccordionPanel>
          </AccordionItem>
          <AccordionItem value="touch">
            <AccordionHeader>
              <AccordionTrigger>
                {t("gallery.overlaysGallery.accordionSecondTitle")}
              </AccordionTrigger>
            </AccordionHeader>
            <AccordionPanel>
              <Text class="text-sm text-muted-foreground">
                {t("gallery.overlaysGallery.accordionSecondBody")}
              </Text>
            </AccordionPanel>
          </AccordionItem>
        </Accordion>
      </View>

      <View class="gap-3 rounded-(--radius) border border-border bg-card p-3">
        <View class="flex-row items-center justify-between gap-2">
          <Text class="text-xs font-medium text-muted-foreground">
            {t("gallery.overlaysGallery.commandHeading")}
          </Text>
          <Button
            testID="gallery-command-dialog-trigger"
            variant="outline"
            size="sm"
            hasPopup
            onPress={() => commandDialogOpen.set(true)}
          >
            <Icon name="command" size="sm" tone="foreground" />
            <Text class="text-xs font-medium text-foreground">
              {t("gallery.overlaysGallery.commandOpenDialog")}
            </Text>
          </Button>
        </View>

        <Command
          testID="gallery-command-inline"
          items={commandItems()}
          placeholder={t("gallery.overlaysGallery.commandPlaceholder")}
          accessibilityLabel={t("gallery.overlaysGallery.commandHeading")}
          empty={
            <View class="items-center justify-center px-3 py-6">
              <Text class="text-sm text-muted-foreground">
                {t("gallery.overlaysGallery.commandEmpty")}
              </Text>
            </View>
          }
          footer={
            <View class="border-t border-border px-3 py-1.5">
              <Text class="text-xs text-muted-foreground">
                {t("gallery.overlaysGallery.commandFooter")}
              </Text>
            </View>
          }
          onSelect={({ id }) => lastCommand.set(id)}
        />

        <Text testID="gallery-command-selected" class="text-xs text-muted-foreground">
          {t("gallery.overlaysGallery.commandSelected", { id: lastCommand() })}
        </Text>

        <Dialog
          testID="gallery-command-dialog"
          open={commandDialogOpen()}
          accessibilityLabel={t("gallery.overlaysGallery.commandHeading")}
          backdropClass="bg-foreground/30"
          onOpenChange={({ open }) => commandDialogOpen.set(open)}
        >
          <Command
            items={commandItems()}
            autoFocus
            placeholder={t("gallery.overlaysGallery.commandPlaceholder")}
            accessibilityLabel={t("gallery.overlaysGallery.commandHeading")}
            empty={
              <View class="items-center justify-center px-3 py-6">
                <Text class="text-sm text-muted-foreground">
                  {t("gallery.overlaysGallery.commandEmpty")}
                </Text>
              </View>
            }
            footer={
              <View class="border-t border-border px-3 py-1.5">
                <Text class="text-xs text-muted-foreground">
                  {t("gallery.overlaysGallery.commandFooter")}
                </Text>
              </View>
            }
            onSelect={({ id }) => {
              lastCommand.set(id);
              commandDialogOpen.set(false);
            }}
            onCancel={() => commandDialogOpen.set(false)}
          />
        </Dialog>
      </View>
    </View>
  );
}
