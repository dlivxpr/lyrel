import { effect, signal, Text, View, windowSize, type JSX } from "nsh";
import { t } from "nsh/i18n";
import { currentWindow } from "nsh/desktop";
import { COMMAND_IDS, commandBus, formatShortcutLabel } from "../actions";
import { listPluginCommands } from "../plugins";
import { normalizeShortcutOverride, resetShortcutOverrides, setShortcutOverride, shortcutConflicts, shortcutOverride, shortcutStrokes } from "../store/shortcuts_store";
import { AdaptiveModalSheet, Button, Input, ShortcutInput } from "../ui";
import { shortcutsDialogWindow } from "./command_center_state";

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
    return { id, label: def?.label() ?? t(`shortcutsV23.${name}`), group: t("shortcutsV23.groupGit"), binding: def ? commandBus.effectiveShortcut(def) : shortcutOverride(id), defaultBinding: def?.shortcut, editable: true };
  });
  const groups = [
    t("shortcutsV23.groupGeneral"), t("shortcutsV23.groupWorkspaces"), t("shortcutsV23.groupGit"),
    t("shortcutsV23.groupTabs"), t("shortcutsV23.groupLayout"), t("shortcutsV23.groupPlugins"),
  ];
  for (const def of commandBus.listCommands()) {
    if (gitIds.has(def.id) || (!def.shortcut && !plugins.has(def.id))) continue;
    const area = def.id.split(".", 1)[0];
    const group = plugins.has(def.id) ? 5 : area === "workspace" || def.id === COMMAND_IDS.commandCenterArchived || def.id === COMMAND_IDS.commandCenterFiles ? 1
      : ["tab", "terminal", "browser", "file", "diff", "dock", "agent"].includes(area) ? 3
      : area === "sidebar" || area === "shell" ? 4 : 0;
    rows.push({ id: def.id, label: def.label(), group: groups[group], binding: commandBus.effectiveShortcut(def), defaultBinding: def.shortcut, editable: def.shortcut !== "escape" });
  }
  const words = query.trim().toLowerCase().split(/\s+/).filter(Boolean);
  return rows.filter((row) => {
    const text = `${row.label} ${row.group} ${row.binding ?? ""} ${formatShortcutLabel(row.binding) ?? t("shortcutsV23.unset")}`.toLowerCase();
    return words.every((word) => text.includes(word));
  }).sort((a, b) => groups.indexOf(a.group) - groups.indexOf(b.group));
}

export function ShortcutList(props: { editable?: boolean }): JSX.Element {
  const query = signal("");
  const editing = signal<string | null>(null);
  const strokes = signal<string[]>([]);
  const error = signal("");
  const saving = signal(false);
  const save = async (row: ShortcutRow, value: string | null) => {
    if (saving()) return;
    const binding = value === null ? row.defaultBinding ?? "" : normalizeShortcutOverride(value);
    if (binding === null) {
      error.set(t("shortcutsV23.invalid"));
      return;
    }
    const conflict = shortcutRows("").find((other) => other.id !== row.id && other.binding && shortcutConflicts(other.binding, binding));
    if (conflict) {
      error.set(t("shortcutsV23.conflict", { name: conflict.label }));
      return;
    }
    saving.set(true);
    try {
      await setShortcutOverride(row.id, value === null ? null : binding);
      editing.set(null);
      error.set("");
    } catch {
      error.set(t("shortcutsV23.saveError"));
    } finally {
      saving.set(false);
    }
  };
  return (
    <View class="gap-3">
      <Input
        testID={props.editable ? "shortcut-settings-search" : "keyboard-shortcuts-search"}
        autoFocus={!props.editable}
        value={query()}
        placeholder={t("shortcutsV23.searchShortcuts")}
        accessibilityLabel={t("shortcutsV23.searchShortcuts")}
        onChange={({ value }) => query.set(value)}
      />
      {props.editable ? (
        <Button
          testID="shortcut-settings-reset-all"
          variant="ghost"
          size="sm"
          onPress={() => void resetShortcutOverrides()}
        >
          {t("shortcutsV23.resetAll")}
        </Button>
      ) : null}
      {() => {
        const rows = shortcutRows(query());
        if (!rows.length) return <Text class="py-4 text-sm text-muted-foreground">{t("shell.commandCenter.empty")}</Text>;
        return rows.map((row, index) => (
          <View class="gap-1">
            {rows[index - 1]?.group !== row.group ? <Text role="header" class="pt-2 text-sm font-semibold text-foreground">{row.group}</Text> : null}
            <View class="min-h-8 flex-row items-center justify-between gap-2">
              <Text class="min-w-0 flex-1 text-sm text-foreground">{row.label}</Text>
              {props.editable && row.editable ? (
                <Button
                  variant="ghost" size="sm" testID={`shortcut-edit-${row.id}`}
                  accessibilityLabel={`${t("shortcutsV23.edit")}: ${row.label}`}
                  onPress={() => {
                    strokes.set(shortcutStrokes(row.binding ?? ""));
                    error.set("");
                    editing.set(row.id);
                  }}
                >{formatShortcutLabel(row.binding) ?? t("shortcutsV23.unset")}</Button>
              ) : <Text class="rounded border border-border bg-muted px-1.5 py-0.5 font-mono text-xs text-muted-foreground">{formatShortcutLabel(row.binding) ?? t("shortcutsV23.unset")}</Text>}
            </View>
            {() => props.editable && editing() === row.id ? (
              <View class="gap-2 rounded-md border border-border p-2">
                <View class="flex-row flex-wrap items-center gap-2">
                  {strokes().slice(0, -1).map((stroke) => <Text class="font-mono text-sm text-foreground">{formatShortcutLabel(stroke)}</Text>)}
                  <ShortcutInput
                    testID="shortcut-settings-recorder"
                    value={strokes().at(-1) ?? ""}
                    placeholder={t("shortcutsV23.record")}
                    accessibilityLabel={row.label}
                    invalid={Boolean(error())}
                    disabled={saving()}
                    onChange={({ value }) => {
                      error.set("");
                      strokes.update((previous) => value ? [...previous.slice(0, -1), value] : previous.slice(0, -1));
                    }}
                  />
                  <Button variant="ghost" size="sm" disabled={strokes().length === 0 || !strokes().at(-1) || strokes().length >= 3} onPress={() => strokes.update((prev) => [...prev, ""])}>{t("shortcutsV23.addStroke")}</Button>
                </View>
                {error() ? <Text class="text-xs text-destructive">{error()}</Text> : null}
                <View class="flex-row flex-wrap items-center gap-2">
                  <Button size="sm" loading={saving()} disabled={!strokes().at(-1)} onPress={() => void save(row, strokes().join(" "))}>{t("shortcutsV23.save")}</Button>
                  <Button size="sm" variant="ghost" disabled={saving()} onPress={() => void save(row, "")}>{t("shortcutsV23.clear")}</Button>
                  <Button size="sm" variant="ghost" disabled={saving() || shortcutOverride(row.id) === undefined} onPress={() => void save(row, null)}>{t("shortcutsV23.reset")}</Button>
                  <Button size="sm" variant="ghost" onPress={() => editing.set(null)}>{t("shortcutsV23.cancel")}</Button>
                </View>
              </View>
            ) : null}
          </View>
        ));
      }}
    </View>
  );
}

export function KeyboardShortcutsDialog(): JSX.Element {
  const window = currentWindow();
  const open = () => shortcutsDialogWindow() === window.id;
  const close = () => { if (open()) shortcutsDialogWindow.set(null); };
  effect(() => {
    if (!open()) return;
    let active = true;
    let remove: (() => void) | undefined;
    queueMicrotask(() => { if (active) remove = commandBus.pushOverlay({ id: "keyboard-shortcuts", dismiss: close }); });
    return () => { active = false; remove?.(); };
  });
  return (
    <AdaptiveModalSheet
      testID="keyboard-shortcuts-dialog"
      open={open()}
      title={t("shortcutsV23.keyboardShortcuts")}
      maxWidth={520}
      height={Math.min(560, windowSize().height * 0.85)}
      onOpenChange={({ open: next }) => { if (!next) close(); }}
    >
      {() => open() ? <ShortcutList /> : null}
    </AdaptiveModalSheet>
  );
}
