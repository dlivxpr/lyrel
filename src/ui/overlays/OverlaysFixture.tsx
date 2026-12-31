import { mount, Scroll, signal, Text, View } from "nsh";
import { Window } from "nsh/desktop";
import { Button } from "../controls/Button";
import { AdaptiveModalSheet } from "../AdaptiveModalSheet";
import {
  Accordion,
  AccordionHeader,
  AccordionItem,
  AccordionPanel,
  AccordionTrigger,
} from "./Accordion";
import { AlertDialog } from "./AlertDialog";
import { Collapsible } from "./Collapsible";
import { Command, type CommandItem } from "./Command";
import { ContextMenu } from "./ContextMenu";
import { Dialog } from "./Dialog";
import { HoverCard } from "./HoverCard";
import { Menu, MenuItem, MenuSeparator } from "./Menu";
import { Popover } from "./Popover";
import { Sheet } from "./Sheet";
import { Submenu } from "./Submenu";
import { Tab, Tabs } from "./Tabs";
import { Tooltip } from "./Tooltip";

const COMMAND_ITEMS: CommandItem[] = [
  { id: "new-session", label: "New Session", keywords: ["agent"], group: "Actions", shortcut: "mod+n" },
  { id: "open-terminal", label: "Open Terminal", keywords: ["shell"], group: "Actions", shortcut: "mod+j" },
  { id: "disabled-cmd", label: "Locked Command", group: "Actions", disabled: true },
  { id: "go-settings", label: "Go to Settings", keywords: ["prefs"], group: "Navigation", checked: true },
];

function OverlaysFixture() {
  const activeTab = signal("overview");
  const pinned = signal(false);
  const menuLog = signal("none");
  const popoverOpen = signal(false);
  const popoverEvents = signal<string[]>([]);
  const hoverCardOpen = signal<boolean | null>(null);
  const tooltipOpen = signal(false);
  const dialogOpen = signal(false);
  const dialogEvents = signal<string[]>([]);
  const alertResult = signal("none");
  const sheetOpen = signal(false);
  const sheetDetent = signal<"medium" | "large">("medium");
  const sideSheetOpen = signal(false);
  const sideSheetSide = signal<"left" | "right" | "top">("left");
  const sideSheetOverrideTop = signal(false);
  const collapsibleOpen = signal(false);
  const accordionValue = signal<string[]>(["first"]);
  const adaptiveOpen = signal(false);
  const adaptiveStep = signal<1 | 2>(1);
  const commandQuery = signal("");
  const commandResult = signal("none");
  const commandCancelled = signal(0);
  const paletteOpen = signal(false);

  const runAlert = async () => {
    const res = await AlertDialog.show({
      title: "Delete worktree?",
      description: "This removes local files.",
      actions: [
        { id: "cancel", label: "Cancel", role: "cancel" },
        { id: "delete", label: "Delete", role: "destructive" },
      ],
    });
    alertResult.set(res.action ?? "dismissed");
  };

  return (
    <Scroll testID="overlays-scroll" class="flex-1 bg-background" fadingEdgeLength={12}>
      <View class="gap-4 p-4">
        <View class="gap-2">
          <Tabs
            testID="tabs-underline"
            variant="underline"
            value={activeTab()}
            accessibilityLabel="Sections"
            onChange={({ value }) => activeTab.set(value)}
          >
            <Tab testID="tab-overview" value="overview">Overview</Tab>
            <Tab testID="tab-changes" value="changes">Changes</Tab>
            <Tab testID="tab-disabled" value="disabled" disabled>Disabled Tab</Tab>
            <Tab testID="tab-checks" value="checks">Checks</Tab>
          </Tabs>

          <Tabs
            testID="tabs-pill"
            variant="pill"
            value={activeTab()}
            accessibilityLabel="Sections pill"
            onChange={({ value }) => activeTab.set(value)}
          >
            <Tab value="overview">Overview pill</Tab>
            <Tab value="changes">Changes pill</Tab>
          </Tabs>

          <Text testID="tab-status" class="text-sm text-foreground">
            {`Tab: ${activeTab()}`}
          </Text>
        </View>

        <View class="flex-row flex-wrap items-center gap-3">
          <Menu
            testID="menu-actions"
            header={
              <View testID="menu-header" class="border-b border-border px-2.5 py-1.5">
                <Text class="text-xs font-medium text-muted-foreground">Workspace Actions</Text>
              </View>
            }
            trigger={
              <Button testID="menu-trigger" variant="outline" hasPopup>
                Open Menu
              </Button>
            }
          >
            <MenuItem
              testID="menu-item-new"
              icon="plus"
              shortcut="Ctrl+N"
              onSelect={() => menuLog.set("new-session")}
            >
              New Agent
            </MenuItem>
            <MenuItem
              testID="menu-item-pin"
              checked={pinned()}
              closeOnSelect={false}
              onSelect={() => {
                pinned.update((v) => !v);
                menuLog.set("toggle-pin");
              }}
            >
              Pin item
            </MenuItem>
            <Submenu testID="submenu-more" trigger="More options" backLabel="Back to menu">
              <MenuItem
                testID="submenu-item-duplicate"
                icon="copy"
                onSelect={() => menuLog.set("duplicate")}
              >
                Duplicate item
              </MenuItem>
            </Submenu>
            <MenuSeparator />
            <MenuItem
              testID="menu-item-delete"
              icon="trash"
              destructive
              onSelect={() => menuLog.set("delete")}
            >
              Delete item
            </MenuItem>
          </Menu>

          <ContextMenu
            testID="context-menu"
            header={
              <View testID="context-menu-header" class="border-b border-border px-2.5 py-1.5">
                <Text class="text-xs font-medium text-muted-foreground">Item Actions</Text>
              </View>
            }
            trigger={
              <View testID="context-trigger" class="rounded-(--radius) border border-border bg-muted px-3 py-2">
                <Text class="text-xs text-foreground">Context Target</Text>
              </View>
            }
          >
            <MenuItem
              testID="context-item-copy"
              icon="copy"
              onSelect={() => menuLog.set("context-copy")}
            >
              Copy path
            </MenuItem>
            <MenuItem
              testID="context-item-delete"
              icon="trash"
              destructive
              onSelect={() => menuLog.set("context-delete")}
            >
              Remove path
            </MenuItem>
          </ContextMenu>

          <Text testID="menu-status" class="text-sm text-foreground">
            {`Menu: ${menuLog()} | Pinned: ${pinned()}`}
          </Text>
        </View>

        <View class="flex-row flex-wrap items-center gap-3">
          <Popover
            testID="popover-demo"
            open={popoverOpen()}
            onOpenChange={({ open, reason }) => {
              popoverOpen.set(open);
              popoverEvents.update((prev) => [...prev, `${open ? "open" : "close"}:${reason}`]);
            }}
            trigger={
              <Button testID="popover-trigger" variant="outline" hasPopup expanded={popoverOpen()}>
                Open Popover
              </Button>
            }
          >
            <View testID="popover-body" class="gap-1">
              <Text class="text-sm font-semibold text-popover-foreground">Popover Details</Text>
              <Text class="text-xs text-muted-foreground">Press Escape to close.</Text>
            </View>
          </Popover>

          <HoverCard
            testID="hovercard-demo"
            open={hoverCardOpen()}
            openDelay={10}
            closeDelay={10}
            onOpenChange={({ open }) => hoverCardOpen.set(open)}
            trigger={
              <View testID="hovercard-trigger" class="rounded-(--radius) border border-border bg-secondary px-3 py-2">
                <Text class="text-xs text-secondary-foreground">Hover Preview</Text>
              </View>
            }
          >
            <View testID="hovercard-body" class="gap-1">
              <Text class="text-sm font-semibold text-popover-foreground">Preview Card</Text>
              <Text class="text-xs text-muted-foreground">Local host connected.</Text>
            </View>
          </HoverCard>

          <View
            testID="tooltip-anchor"
            tooltip={
              <Tooltip testID="tooltip-bubble" open={tooltipOpen()} delay={10}>
                Helpful Tooltip
              </Tooltip>
            }
            class="rounded-(--radius) border border-border bg-muted px-3 py-2"
          >
            <Text class="text-xs text-foreground">Tooltip Host</Text>
          </View>
          <Button
            testID="tooltip-toggle"
            variant="ghost"
            size="sm"
            onPress={() => tooltipOpen.update((v) => !v)}
          >
            Toggle Tooltip
          </Button>
        </View>

        <Text testID="popover-status" class="text-sm text-foreground">
          {`Popover: ${popoverOpen()} | Events: ${popoverEvents().join(",")}`}
        </Text>

        <View class="flex-row flex-wrap items-center gap-2">
          <Button
            testID="dialog-trigger"
            variant="secondary"
            hasPopup
            onPress={() => dialogOpen.set(true)}
          >
            Open Dialog
          </Button>
          <Button
            testID="alert-trigger"
            variant="destructive"
            hasPopup
            onPress={() => void runAlert()}
          >
            Open Alert
          </Button>
          <Button
            testID="sheet-trigger"
            variant="outline"
            hasPopup
            onPress={() => sheetOpen.set(true)}
          >
            Open Sheet
          </Button>
          <Button
            testID="palette-trigger"
            variant="outline"
            hasPopup
            onPress={() => paletteOpen.set(true)}
          >
            Open Palette
          </Button>
          <Button
            testID="adaptive-trigger"
            variant="secondary"
            hasPopup
            onPress={() => {
              adaptiveStep.set(1);
              adaptiveOpen.set(true);
            }}
          >
            Open Adaptive
          </Button>
        </View>

        <Text testID="modal-status" class="text-sm text-foreground">
          {`Dialog: ${dialogOpen()} | Events: ${dialogEvents().join(",")} | Alert: ${alertResult()} | Sheet: ${sheetOpen()} | Detent: ${sheetDetent()}`}
        </Text>

        <Dialog
          testID="dialog-demo"
          open={dialogOpen()}
          accessibilityLabel="Edit Workspace"
          onOpenChange={({ open, reason }) => {
            dialogOpen.set(open);
            dialogEvents.update((prev) => [...prev, `${open ? "open" : "close"}:${reason}`]);
          }}
        >
          <View class="gap-3 p-4">
            <Text role="header" class="text-base font-semibold text-popover-foreground">
              Edit Workspace
            </Text>
            <Button
              testID="dialog-close-btn"
              variant="primary"
              onPress={() => dialogOpen.set(false)}
            >
              Confirm Dialog
            </Button>
          </View>
        </Dialog>

        <Sheet
          testID="sheet-demo"
          open={sheetOpen()}
          side="bottom"
          detents={["medium", "large"]}
          detent={sheetDetent()}
          accessibilityLabel="Details Sheet"
          onDetentChange={({ detent }) => {
            if (detent === "medium" || detent === "large") {
              sheetDetent.set(detent);
            }
          }}
          onOpenChange={({ open }) => sheetOpen.set(open)}
          footer={
            <Button testID="sheet-close-btn" variant="primary" size="sm" onPress={() => sheetOpen.set(false)}>
              Close Sheet
            </Button>
          }
        >
          <View class="gap-2 p-4">
            <Text role="header" class="text-base font-semibold text-popover-foreground">
              Details Sheet
            </Text>
            <Text class="text-sm text-muted-foreground">Bottom sheet content.</Text>
          </View>
        </Sheet>

        <Collapsible
          testID="collapsible-demo"
          triggerTestID="collapsible-trigger"
          open={collapsibleOpen()}
          triggerLabel="Advanced details"
          onOpenChange={({ open }) => collapsibleOpen.set(open)}
          content={
            <Text testID="collapsible-content" class="text-sm text-muted-foreground">
              Hidden details revealed.
            </Text>
          }
        />

        <Accordion
          testID="accordion-demo"
          value={accordionValue()}
          onChange={({ value }) => accordionValue.set(value)}
        >
          <AccordionItem value="first">
            <AccordionHeader>
              <AccordionTrigger testID="acc-trigger-first">First section</AccordionTrigger>
            </AccordionHeader>
            <AccordionPanel>
              <Text testID="acc-panel-first" class="text-sm text-muted-foreground">
                First body content
              </Text>
            </AccordionPanel>
          </AccordionItem>
          <AccordionItem value="second">
            <AccordionHeader>
              <AccordionTrigger testID="acc-trigger-second">Second section</AccordionTrigger>
            </AccordionHeader>
            <AccordionPanel>
              <Text testID="acc-panel-second" class="text-sm text-muted-foreground">
                Second body content
              </Text>
            </AccordionPanel>
          </AccordionItem>
        </Accordion>

        <Command
          testID="command-inline"
          items={COMMAND_ITEMS}
          query={commandQuery()}
          placeholder="Search commands"
          accessibilityLabel="Command list"
          searchAccessibilityLabel="Filter commands"
          empty={<Text class="p-4 text-sm text-muted-foreground">No commands found</Text>}
          footer={<Text class="border-t border-border px-3 py-1 text-xs text-muted-foreground">Enter to run</Text>}
          onQueryChange={({ query }) => commandQuery.set(query)}
          onSelect={({ id }) => commandResult.set(id)}
          onCancel={() => commandCancelled.update((c) => c + 1)}
        />

        <Text testID="command-status" class="text-sm text-foreground">
          {`Command: ${commandResult()} | Query: ${commandQuery()} | Cancels: ${commandCancelled()}`}
        </Text>

        <Dialog
          testID="palette-dialog"
          open={paletteOpen()}
          accessibilityLabel="Command palette"
          backdropClass="bg-foreground/30"
          onOpenChange={({ open }) => paletteOpen.set(open)}
        >
          <Command
            testID="command-palette"
            items={COMMAND_ITEMS}
            autoFocus
            placeholder="Type a command"
            accessibilityLabel="Palette list"
            onSelect={({ id }) => {
              commandResult.set(`palette:${id}`);
              paletteOpen.set(false);
            }}
            onCancel={() => paletteOpen.set(false)}
          />
        </Dialog>
        <AdaptiveModalSheet
          testID="adaptive-demo"
          open={adaptiveOpen()}
          title={adaptiveStep() === 1 ? "Step 1: Choose" : "Step 2: Configure"}
          subtitle={adaptiveStep() === 1 ? "Pick an entry" : "Review details"}
          back={
            adaptiveStep() === 2 ? (
              <Button
                testID="adaptive-back-btn"
                variant="ghost"
                size="sm"
                onPress={() => adaptiveStep.set(1)}
              >
                Back
              </Button>
            ) : undefined
          }
          headerActions={
            adaptiveStep() === 2 ? (
              <Text testID="adaptive-step-badge" class="text-xs text-muted-foreground">
                2/2
              </Text>
            ) : undefined
          }
          footer={
            adaptiveStep() === 2 ? (
              <View class="flex-row justify-end gap-2">
                <Button
                  testID="adaptive-footer-save"
                  variant="primary"
                  size="sm"
                  onPress={() => adaptiveOpen.set(false)}
                >
                  Save step
                </Button>
              </View>
            ) : undefined
          }
          onOpenChange={({ open }) => adaptiveOpen.set(open)}
        >
          {() =>
            adaptiveStep() === 1 ? (
              <View testID="adaptive-step-1" class="gap-3">
                <Text class="text-sm text-foreground">Step 1 body content</Text>
                <Button
                  testID="adaptive-next-btn"
                  variant="primary"
                  size="sm"
                  onPress={() => adaptiveStep.set(2)}
                >
                  Next step
                </Button>
              </View>
            ) : (
              <View testID="adaptive-step-2" class="gap-3">
                <Text class="text-sm text-foreground">Step 2 body content</Text>
              </View>
            )
          }
        </AdaptiveModalSheet>

        <View class="flex-row flex-wrap items-center gap-2">
          <Button
            testID="sheet-left-trigger"
            variant="outline"
            size="sm"
            onPress={() => {
              sideSheetSide.set("left");
              sideSheetOverrideTop.set(false);
              sideSheetOpen.set(true);
            }}
          >
            Open Left Sheet
          </Button>
          <Button
            testID="sheet-right-trigger"
            variant="outline"
            size="sm"
            onPress={() => {
              sideSheetSide.set("right");
              sideSheetOverrideTop.set(false);
              sideSheetOpen.set(true);
            }}
          >
            Open Right Sheet
          </Button>
          <Button
            testID="sheet-top-trigger"
            variant="outline"
            size="sm"
            onPress={() => {
              sideSheetSide.set("top");
              sideSheetOverrideTop.set(false);
              sideSheetOpen.set(true);
            }}
          >
            Open Top Sheet
          </Button>
          <Button
            testID="sheet-left-override-trigger"
            variant="outline"
            size="sm"
            onPress={() => {
              sideSheetSide.set("left");
              sideSheetOverrideTop.set(true);
              sideSheetOpen.set(true);
            }}
          >
            Open Left Override Sheet
          </Button>
        </View>

        <Sheet
          testID="side-sheet-demo"
          open={sideSheetOpen()}
          side={sideSheetSide()}
          accessibilityLabel="Side Sheet"
          popupStyle={sideSheetOverrideTop() ? { top: 0 } : undefined}
          onOpenChange={({ open }) => sideSheetOpen.set(open)}
        >
          <View testID="side-sheet-body" class="p-4">
            <Text class="text-sm text-popover-foreground">Side sheet body</Text>
          </View>
        </Sheet>
      </View>
    </Scroll>
  );
}

mount(() => <Window id="overlays-fixture">{OverlaysFixture}</Window>);
