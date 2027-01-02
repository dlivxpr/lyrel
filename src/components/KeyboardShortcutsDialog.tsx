import { effect, signal, Text, View, windowSize, type JSX } from "nsh";
import { t } from "nsh/i18n";
import { currentWindow } from "nsh/desktop";
import { COMMAND_IDS, commandBus, formatShortcutLabel } from "../actions";
import { listPluginCommands } from "../plugins";
import { normalizeShortcutOverride, resetShortcutOverrides, setShortcutOverride, shortcutConflicts, shortcutOverride, shortcutStrokes } from "../store/shortcuts_store";
import { AdaptiveModalSheet, Button, Input, ShortcutInput } from "../ui";
import { Shortcut } from "../ui/data";
import { closeKeyboardShortcuts, shortcutsDialogWindow, takeOverlayFocusRestore } from "./command_center_state";

const GIT_ACTIONS = [
  "gitFetch", "gitPull", "gitPullRebase", "gitPush", "gitForcePush", "gitSync", "gitCommit",
  "gitCommitPush", "gitCommitPushCreatePr", "gitCreatePr", "gitViewPr", "gitMergePr", "gitMergeBranch", "gitUpdateFromBase",
] as const;

export interface ShortcutRow {
  id: string;
  label: string;
  group: string;
  binding?: string;
  defaultBinding?: string;
  editable: boolean;
}

export function shortcutRows(query: string): ShortcutRow[] {
  commandBus.revision();
  const plugins = new Set(listPluginCommands().map((entry) => entry.canonicalId));
  const gitIds = new Set<string>(GIT_ACTIONS.map((name) => COMMAND_IDS[name]));
  const rows: ShortcutRow[] = GIT_ACTIONS.map((name) => {
    const id = COMMAND_IDS[name];
    const def = commandBus.getCommand(id);
    return { id, label: def?.label() ?? t(`shellShortcuts.${name}`), group: t("shellShortcuts.groupGit"), binding: def ? commandBus.effectiveShortcut(def) : shortcutOverride(id), defaultBinding: def?.shortcut, editable: true };
  });
  const groups = [
    t("shellShortcuts.groupGeneral"), t("shellShortcuts.groupWorkspaces"), t("shellShortcuts.groupGit"),
    t("shellShortcuts.groupTabs"), t("shellShortcuts.groupLayout"), t("shellShortcuts.groupPlugins"),
  ];
  for (const def of commandBus.listCommands()) {
    if (gitIds.has(def.id) || (!def.shortcut && !plugins.has(def.id))) continue;
    const area = def.id.split(".", 1)[0];
    const group = plugins.has(def.id) ? 5 : area === "workspace" || def.id === COMMAND_IDS.commandCenterArchived || def.id === COMMAND_IDS.commandCenterFiles ? 1
      : ["tab", "terminal", "browser", "file", "editor", "diff", "dock", "agent"].includes(area) ? 3
      : area === "sidebar" || area === "shell" ? 4 : 0;
    rows.push({ id: def.id, label: def.label(), group: groups[group], binding: commandBus.effectiveShortcut(def), defaultBinding: def.shortcut, editable: def.shortcut !== "escape" });
  }
  const words = query.trim().toLowerCase().split(/\s+/).filter(Boolean);
  return rows.filter((row) => {
    const text = `${row.label} ${row.group} ${row.binding ?? ""} ${formatShortcutLabel(row.binding) ?? t("shellShortcuts.unset")}`.toLowerCase();
    return words.every((word) => text.includes(word));
  }).sort((a, b) => groups.indexOf(a.group) - groups.indexOf(b.group));
}

function ShortcutRowsBody(props: {
  editable?: boolean;
  hideResetAll?: boolean;
  query: () => string;
}): JSX.Element {
  const editing = signal<string | null>(null);
  const strokes = signal<string[]>([]);
  const error = signal("");
  const saving = signal(false);

  const save = async (row: ShortcutRow, value: string | null) => {
    if (saving()) return;
    const binding = value === null ? row.defaultBinding ?? "" : normalizeShortcutOverride(value);
    if (binding === null) {
      error.set(t("shellShortcuts.invalid"));
      return;
    }
    const conflict = shortcutRows("").find((other) => other.id !== row.id && other.binding && shortcutConflicts(other.binding, binding));
    if (conflict) {
      error.set(t("shellShortcuts.conflict", { name: conflict.label }));
      return;
    }
    saving.set(true);
    try {
      await setShortcutOverride(row.id, value === null ? null : binding);
      editing.set(null);
      error.set("");
    } catch {
      error.set(t("shellShortcuts.saveError"));
    } finally {
      saving.set(false);
    }
  };

  return (
    <View class="gap-4">
      {props.editable && !props.hideResetAll ? (
        <Button
          testID="shortcut-settings-reset-all"
          variant="ghost"
          size="sm"
          onPress={() => void resetShortcutOverrides()}
        >
          {t("shellShortcuts.resetAll")}
        </Button>
      ) : null}
      {() => {
        const rows = shortcutRows(props.query());
        if (!rows.length) {
          return (
            <Text class="py-6 text-center text-sm text-muted-foreground">
              {t("shell.commandCenter.empty")}
            </Text>
          );
        }
        const sections: Array<{ group: string; items: ShortcutRow[] }> = [];
        for (const row of rows) {
          const prev = sections.at(-1);
          if (prev && prev.group === row.group) {
            prev.items.push(row);
          } else {
            sections.push({ group: row.group, items: [row] });
          }
        }
        return sections.map((section) => (
          <View class="gap-2">
            <Text role="header" class="text-xs font-medium text-muted-foreground">
              {section.group}
            </Text>
            <View class="overflow-hidden rounded-lg border border-border">
              {section.items.map((row, idx) => {
                const isHelpShortcut =
                  row.id === COMMAND_IDS.keyboardShortcuts || row.binding === "shift+/";
                const formatted = isHelpShortcut ? "?" : formatShortcutLabel(row.binding);
                const note = isHelpShortcut
                  ? t("settings.shortcuts.helpNotes.showKeyboardShortcuts")
                  : null;
                const isLast = idx === section.items.length - 1;
                return (
                  <View class={isLast ? "" : "border-b border-border"}>
                    <View
                      testID={`shortcut-help-row-${row.id}`}
                      class="flex-row items-center justify-between gap-3 px-4 py-3"
                    >
                      <View class="min-w-0 flex-1 gap-0.5">
                        <Text class="text-sm text-foreground">{row.label}</Text>
                        {note ? (
                          <Text class="text-xs text-muted-foreground">{note}</Text>
                        ) : null}
                      </View>
                      {props.editable && row.editable ? (
                        <Button
                          variant="ghost"
                          size="sm"
                          testID={`shortcut-edit-${row.id}`}
                          accessibilityLabel={`${t("shellShortcuts.edit")}: ${row.label}`}
                          onPress={() => {
                            strokes.set(shortcutStrokes(row.binding ?? ""));
                            error.set("");
                            editing.set(row.id);
                          }}
                        >
                          {formatted ?? t("shellShortcuts.unset")}
                        </Button>
                      ) : formatted ? (
                        <Shortcut chord={formatted} />
                      ) : (
                        <Text class="text-sm text-muted-foreground">{t("shellShortcuts.unset")}</Text>
                      )}
                    </View>
                    {() =>
                      props.editable && editing() === row.id ? (
                        <View class="gap-2 border-t border-border bg-surface-1 px-4 py-2.5">
                          <View class="flex-row flex-wrap items-center gap-2">
                            {strokes().slice(0, -1).map((stroke) => (
                              <Shortcut chord={formatShortcutLabel(stroke) ?? stroke} />
                            ))}
                            <ShortcutInput
                              testID="shortcut-settings-recorder"
                              value={strokes().at(-1) ?? ""}
                              placeholder={t("shellShortcuts.record")}
                              accessibilityLabel={row.label}
                              invalid={Boolean(error())}
                              disabled={saving()}
                              onChange={({ value }) => {
                                error.set("");
                                strokes.update((previous) =>
                                  value ? [...previous.slice(0, -1), value] : previous.slice(0, -1),
                                );
                              }}
                            />
                            <Button
                              variant="ghost"
                              size="sm"
                              disabled={strokes().length === 0 || !strokes().at(-1) || strokes().length >= 3}
                              onPress={() => strokes.update((prev) => [...prev, ""])}
                            >
                              {t("shellShortcuts.addStroke")}
                            </Button>
                          </View>
                          {error() ? <Text class="text-xs text-destructive">{error()}</Text> : null}
                          <View class="flex-row flex-wrap items-center gap-2">
                            <Button size="sm" loading={saving()} disabled={!strokes().at(-1)} onPress={() => void save(row, strokes().join(" "))}>{t("shellShortcuts.save")}</Button>
                            <Button size="sm" variant="ghost" disabled={saving()} onPress={() => void save(row, "")}>{t("shellShortcuts.clear")}</Button>
                            <Button size="sm" variant="ghost" disabled={saving() || shortcutOverride(row.id) === undefined} onPress={() => void save(row, null)}>{t("shellShortcuts.reset")}</Button>
                            <Button size="sm" variant="ghost" onPress={() => editing.set(null)}>{t("shellShortcuts.cancel")}</Button>
                          </View>
                        </View>
                      ) : null
                    }
                  </View>
                );
              })}
            </View>
          </View>
        ));
      }}
    </View>
  );
}

export function ShortcutList(props: { editable?: boolean; hideResetAll?: boolean }): JSX.Element {
  const query = signal("");
  return (
    <View class="gap-3">
      <Input
        testID={props.editable ? "shortcut-settings-search" : "keyboard-shortcuts-search"}
        autoFocus={!props.editable}
        value={query()}
        placeholder={t("shellShortcuts.searchShortcuts")}
        accessibilityLabel={t("shellShortcuts.searchShortcuts")}
        onChange={({ value }) => query.set(value)}
      />
      <ShortcutRowsBody editable={props.editable} hideResetAll={props.hideResetAll} query={query} />
    </View>
  );
}

export function KeyboardShortcutsDialog(): JSX.Element {
  const window = currentWindow();
  const query = signal("");
  const open = () => shortcutsDialogWindow() === window.id;
  const close = () => {
    if (open()) {
      query.set("");
      closeKeyboardShortcuts(true);
    }
  };
  effect(() => {
    if (!open()) return;
    let active = true;
    let remove: (() => void) | undefined;
    queueMicrotask(() => {
      if (active) {
        remove = commandBus.pushOverlay({
          id: "keyboard-shortcuts",
          dismiss: close,
          restoreFocus: () => {
            const restore = takeOverlayFocusRestore();
            if (restore) queueMicrotask(restore);
          },
        });
      }
    });
    return () => {
      active = false;
      remove?.();
    };
  });
  return (
    <AdaptiveModalSheet
      testID="keyboard-shortcuts-dialog"
      open={open()}
      title={t("shellShortcuts.keyboardShortcuts")}
      maxWidth={520}
      height={Math.min(560, windowSize().height * 0.85)}
      search={
        <Input
          testID="keyboard-shortcuts-search"
          autoFocus
          size="sm"
          value={query()}
          placeholder={t("shellShortcuts.searchShortcuts")}
          accessibilityLabel={t("shellShortcuts.searchShortcuts")}
          onChange={({ value }) => query.set(value)}
        />
      }
      onOpenChange={({ open: next }) => {
        if (!next) close();
      }}
    >
      {() => (open() ? <ShortcutRowsBody query={query} /> : null)}
    </AdaptiveModalSheet>
  );
}
