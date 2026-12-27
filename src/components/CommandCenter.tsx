import { effect, signal, Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import { commandBus, type CommandSearchItem } from "../actions";
import {
  commandCenterOpen,
  setCommandCenterOpen,
} from "../store";
import { Command, Dialog, type CommandItem } from "../ui";

export interface CommandCenterProps {
  /** Optional callback to restore keyboard focus after Escape or selection closes the dialog. */
  onRestoreFocus?: () => void;
}

/**
 * Global Command Center overlay (`Dialog` + `Command` with `filterable={false}`).
 * Aggregates registered commands and async providers (e.g. live Workspaces)
 * through the single domain command bus, registers the `"overlay"` context while
 * open so background shortcuts never misfire, and restores focus on close.
 */
export function CommandCenter(props: CommandCenterProps): JSX.Element {
  const query = signal("");
  const items = signal<CommandSearchItem[]>([]);
  const loading = signal(false);
  let requestSeq = 0;

  const closeAndRestore = () => {
    setCommandCenterOpen(false);
    props.onRestoreFocus?.();
  };

  const runSearch = (nextQuery: string) => {
    const seq = ++requestSeq;
    loading.set(true);
    void commandBus
      .search(nextQuery)
      .then((results) => {
        if (seq !== requestSeq) return;
        items.set(results);
      })
      .finally(() => {
        if (seq === requestSeq) loading.set(false);
      });
  };

  // Register overlay context & fetch initial items whenever Command Center opens.
  effect(() => {
    const open = commandCenterOpen();
    if (!open) return;
    let active = true;
    let popOverlay: (() => void) | null = null;
    queueMicrotask(() => {
      if (!active) return;
      query.set("");
      runSearch("");
      popOverlay = commandBus.pushOverlay({
        id: "command-center",
        dismiss: () => setCommandCenterOpen(false),
        restoreFocus: props.onRestoreFocus,
      });
    });
    return () => {
      active = false;
      popOverlay?.();
    };
  });

  const commandItems = (): CommandItem[] =>
    items().map((item) => ({
      id: item.id,
      label: item.label,
      group: item.group,
      shortcutLabel: item.shortcutLabel,
      disabled: item.disabled,
      checked: item.checked,
      keywords: item.keywords ? [...item.keywords] : undefined,
    }));

  const handleSelect = (event: { id: string }) => {
    const dynamic = items().find((i) => i.id === event.id)?.runDynamic;
    closeAndRestore();
    if (dynamic) {
      void dynamic();
      return;
    }
    void commandBus.execute(event.id, "palette");
  };

  return (
    <Dialog
      testID="command-center-dialog"
      open={commandCenterOpen()}
      closeOnEscape
      closeOnBackdropPress
      autoFocus
      accessibilityLabel={t("shell.commandCenter.title")}
      onOpenChange={(evt) => {
        if (!evt.open) closeAndRestore();
      }}
    >
      <Command
        testID="command-center-command"
        items={commandItems()}
        query={query()}
        filterable={false}
        loading={loading()}
        autoFocus
        placeholder={t("shell.commandCenter.placeholder")}
        accessibilityLabel={t("shell.commandCenter.title")}
        searchAccessibilityLabel={t("shell.commandCenter.placeholder")}
        empty={
          <View class="items-center justify-center px-3 py-6">
            <Text class="text-sm text-muted-foreground">
              {loading() ? t("shell.commandCenter.loading") : t("shell.commandCenter.empty")}
            </Text>
          </View>
        }
        footer={
          <View class="border-t border-border bg-muted/40 px-3 py-2">
            <Text class="text-xs text-muted-foreground">
              {t("shell.commandCenter.footer")}
            </Text>
          </View>
        }
        onQueryChange={({ query: next }) => {
          query.set(next);
          runSearch(next);
        }}
        onSelect={handleSelect}
        onCancel={closeAndRestore}
      />
    </Dialog>
  );
}
