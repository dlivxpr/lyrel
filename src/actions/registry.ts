import { effect, keymap as appKeymap, platform, signal, type KeyBindingOptions } from "nsh";
import { shortcutIdentity, shortcutOverride, shortcutStrokes } from "../store/shortcuts_store";
import type { MenuItem as NativeMenuItem } from "nsh/desktop";
import { evaluateWhen, OverlayStack, type ContextMap, type OverlayEntry } from "./context";

export type CommandSource = "button" | "menu" | "contextMenu" | "palette" | "shortcut" | "programmatic";

export interface CommandDefinition {
  /** Stable domain command ID (single source of truth across all triggers). */
  readonly id: string;
  /** Display label resolver (supports reactive i18n locale switching). */
  readonly label: () => string;
  /** Optional Command Center group heading resolver. */
  readonly group?: () => string;
  /** Optional search keywords beyond label/id. */
  readonly keywords?: () => readonly string[];
  /** Cross-platform shortcut using `mod` as primary modifier (e.g. `"mod+k"`). */
  readonly shortcut?: string;
  /** A native focus rule in addition to the application context predicate. */
  readonly keyOptions?: Pick<KeyBindingOptions, "when" | "repeat" | "overFocused" | "forFocus">;
  /** Optional context predicate evaluated for shortcut activation (e.g. `"!overlay && !terminal && !browser_guest"`). */
  readonly when?: string;
  /** Optional disabled predicate checked on every trigger source. */
  readonly disabled?: () => boolean;
  /** Optional checked state for checkable menu items. */
  readonly checked?: () => boolean;
  /** Whether the command appears in the Command Center list (defaults to `true`). */
  readonly showInPalette?: boolean;
  /** Execution handler. */
  readonly run: (payload?: unknown, source?: CommandSource) => void | Promise<void>;
}

export interface CommandSearchItem {
  readonly id: string;
  readonly label: string;
  readonly group?: string;
  readonly shortcutLabel?: string;
  readonly disabled: boolean;
  readonly checked?: boolean;
  readonly keywords?: readonly string[];
  /** Optional payload forwarded to `executeCommand` or custom `onSelect`. */
  readonly runDynamic?: () => void | Promise<void>;
}

export type AsyncCommandProvider = (query: string) => Promise<CommandSearchItem[]>;

export interface CommandExecutionRecord {
  readonly id: string;
  readonly source: CommandSource;
  readonly blocked: boolean;
  readonly reason?: "unknown" | "disabled" | "context";
  readonly at: number;
}

/**
 * Formats a `mod+...` shortcut using NSH's platform-aware `keymap.label`
 * with a clean fallback in tests/environments where a keystroke label fails.
 */
export function formatShortcutLabel(shortcut?: string): string | undefined {
  if (!shortcut) return undefined;
  const strokes = shortcutStrokes(shortcut);
  if (strokes.length > 1) return strokes.map(formatShortcutLabel).join("  ");
  try {
    return appKeymap.label(shortcut);
  } catch {
    const isApple = platform.os === "macos" || platform.os === "ios";
    return shortcut
      .split("+")
      .map((part) => {
        const lower = part.toLowerCase();
        if (lower === "mod") return isApple ? "⌘" : "Ctrl";
        if (lower === "shift") return isApple ? "⇧" : "Shift";
        if (lower === "alt" || lower === "option") return isApple ? "⌥" : "Alt";
        if (lower === "ctrl") return isApple ? "⌃" : "Ctrl";
        return part.toUpperCase();
      })
      .join(isApple ? "" : "+");
  }
}

/**
 * Single domain command bus routing buttons, native application `Menu`,
 * `ContextMenu`, `Command` Center (`filterable={false}`), and `keymap`
 * shortcuts to the exact same command IDs.
 */
export class CommandBus {
  private readonly commands = new Map<string, CommandDefinition>();
  private readonly asyncProviders = new Map<string, AsyncCommandProvider>();
  private readonly contextSignal = signal<ContextMap>({
    overlay: false,
    terminal: false,
    browser_guest: false,
    input: false,
  });
  private readonly revisionSignal = signal(0);
  private revisionScheduled = false;
  private readonly overlayStack = new OverlayStack();
  private readonly history: CommandExecutionRecord[] = [];
  private keymapRefCount = 0;
  private keymapUpdate = 0;
  private readonly boundShortcuts = new Map<string, { signature: string; stop: () => void }>();
  private readonly chordPrefix = signal("");
  private chordTimeout: ReturnType<typeof setTimeout> | undefined;
  private onBlocked?: (record: CommandExecutionRecord, when?: string) => void;

  constructor(
    private readonly keymapImpl: {
      readonly bind: (
        keystroke: string,
        handler: () => void,
        options?: KeyBindingOptions,
      ) => () => void;
    } = appKeymap,
  ) {}

  /** Reactive revision counter bumped on command register/unregister. */
  revision(): number {
    return this.revisionSignal();
  }

  /** Reactive snapshot of current context flags (merges live overlay stack state). */
  context(): ContextMap {
    const base = this.contextSignal();
    return {
      ...base,
      overlay: Boolean(base.overlay) || this.overlayStack.hasOverlay,
    };
  }

  setBlockedListener(listener: ((record: CommandExecutionRecord, when?: string) => void) | undefined): void {
    this.onBlocked = listener;
  }

  setContextFlag(flag: string, active: boolean): void {
    this.contextSignal.update((prev) => Boolean(prev[flag]) === active ? prev : { ...prev, [flag]: active });
  }

  /** Pushes an overlay onto the Escape-priority stack and marks `overlay: true`. */
  pushOverlay(entry: OverlayEntry): () => void {
    const remove = this.overlayStack.push(entry);
    this.contextSignal.update((prev) => ({ ...prev, overlay: true }));
    return () => {
      remove();
      this.contextSignal.update((prev) => ({ ...prev, overlay: this.overlayStack.hasOverlay }));
    };
  }

  /** Closes the top overlay and restores focus; returns `true` if one was dismissed. */
  handleEscape(): boolean {
    const onEscape = this.overlayStack.top()?.onEscape;
    if (onEscape) {
      onEscape();
      return true;
    }
    const dismissed = this.overlayStack.dismissTop();
    if (dismissed) {
      this.contextSignal.update((prev) => ({ ...prev, overlay: this.overlayStack.hasOverlay }));
    }
    return dismissed;
  }

  overlayCount(): number {
    return this.overlayStack.size;
  }

  registerCommand(def: CommandDefinition): () => void {
    this.commands.set(def.id, def);
    this.bumpRevision();
    return () => {
      if (this.commands.get(def.id) === def) {
        this.commands.delete(def.id);
        this.bumpRevision();
      }
    };
  }

  private bumpRevision(): void {
    if (this.revisionScheduled) return;
    this.revisionScheduled = true;
    queueMicrotask(() => {
      this.revisionScheduled = false;
      this.revisionSignal.update((n) => n + 1);
    });
  }

  registerAsyncProvider(id: string, provider: AsyncCommandProvider): () => void {
    this.asyncProviders.set(id, provider);
    return () => {
      if (this.asyncProviders.get(id) === provider) {
        this.asyncProviders.delete(id);
      }
    };
  }

  getCommand(id: string): CommandDefinition | undefined {
    return this.commands.get(id);
  }

  listCommands(): CommandDefinition[] {
    return Array.from(this.commands.values());
  }

  effectiveShortcut(def: CommandDefinition): string | undefined {
    return (shortcutOverride(def.id) ?? def.shortcut) || undefined;
  }

  recentExecutions(): readonly CommandExecutionRecord[] {
    return this.history;
  }

  clearHistory(): void {
    this.history.length = 0;
  }

  /** Checks whether a command is currently enabled in the given source/context. */
  canExecute(id: string, source: CommandSource = "programmatic"): boolean {
    const def = this.commands.get(id);
    if (!def) return false;
    if (def.disabled?.()) return false;
    if (source === "shortcut" && !evaluateWhen(def.when, this.context())) {
      return false;
    }
    return true;
  }

  /** Executes a registered domain command by ID, enforcing disabled & shortcut context predicates. */
  async execute(
    id: string,
    source: CommandSource = "programmatic",
    payload?: unknown,
  ): Promise<boolean> {
    const def = this.commands.get(id);
    if (!def) {
      this.record({ id, source, blocked: true, reason: "unknown", at: Date.now() });
      return false;
    }
    if (def.disabled?.()) {
      this.record({ id, source, blocked: true, reason: "disabled", at: Date.now() });
      return false;
    }
    if (source === "shortcut" && !evaluateWhen(def.when, this.context())) {
      const rec: CommandExecutionRecord = {
        id,
        source,
        blocked: true,
        reason: "context",
        at: Date.now(),
      };
      this.record(rec);
      this.onBlocked?.(rec, def.when);
      return false;
    }

    this.record({ id, source, blocked: false, at: Date.now() });
    await def.run(payload, source);
    return true;
  }

  /**
   * Async search aggregator feeding `Command` Center (`filterable={false}`):
   * filters registered commands AND merges results from registered async providers
   * (e.g. live workspaces from `HostApi` / `HostRuntime`).
   */
  async search(query: string): Promise<CommandSearchItem[]> {
    const needle = query.trim().toLowerCase();
    const results: CommandSearchItem[] = [];

    for (const def of this.commands.values()) {
      if (def.showInPalette === false) continue;
      const label = def.label();
      const group = def.group?.();
      const keywords = def.keywords?.() ?? [];
      if (needle.length > 0) {
        const hay = [label, def.id, group ?? "", ...keywords].join(" ").toLowerCase();
        if (!hay.includes(needle)) continue;
      }
      results.push({
        id: def.id,
        label,
        group,
        shortcutLabel: formatShortcutLabel(this.effectiveShortcut(def)),
        disabled: Boolean(def.disabled?.()),
        checked: def.checked?.(),
        keywords,
      });
    }

    const providerRuns = await Promise.all(
      Array.from(this.asyncProviders.values()).map(async (provider) => {
        try {
          return await provider(query);
        } catch {
          return [];
        }
      }),
    );
    for (const batch of providerRuns) {
      results.push(...batch);
    }

    return results;
  }

  private resetChord(): void {
    clearTimeout(this.chordTimeout);
    this.chordTimeout = undefined;
    if (this.chordPrefix()) this.chordPrefix.set("");
  }

  private syncKeymap(): void {
    this.revision();
    const context = this.context();
    const prefix = this.chordPrefix();
    const prefixLength = shortcutStrokes(prefix).length;
    const candidates = new Map<string, { sequence: string; def?: CommandDefinition }>();
    for (const def of this.commands.values()) {
      const shortcut = this.effectiveShortcut(def);
      if (!shortcut || !evaluateWhen(def.when, context) || def.disabled?.()) continue;
      const sequence = shortcutIdentity(shortcut);
      if (!sequence || (prefix && !sequence.startsWith(`${prefix} `))) continue;
      const stroke = shortcutStrokes(sequence)[prefixLength];
      if (stroke) candidates.set(stroke, { sequence, def });
    }
    if (this.overlayStack.hasOverlay || prefix) candidates.set("escape", { sequence: "escape" });
    // Native bindings are app-owned, not owned by whichever pane's reactive effect
    // collected the candidates. Reconcile off that effect's cleanup scope.
    const update = ++this.keymapUpdate;
    queueMicrotask(() => {
      if (update === this.keymapUpdate && this.keymapRefCount) this.applyKeymap(prefix, candidates);
    });
  }

  private applyKeymap(prefix: string, candidates: ReadonlyMap<string, { sequence: string; def?: CommandDefinition }>): void {
    for (const [stroke, binding] of this.boundShortcuts) {
      if (!candidates.has(stroke)) {
        try {
          binding.stop();
        } catch {
          // Ignore teardown errors for stale native bindings.
        }
        this.boundShortcuts.delete(stroke);
      }
    }
    for (const [stroke, { sequence, def }] of candidates) {
      const signature = JSON.stringify([prefix, sequence, def?.id, def?.keyOptions]);
      const previous = this.boundShortcuts.get(stroke);
      if (previous?.signature === signature) continue;
      if (previous) {
        try {
          previous.stop();
        } catch {
          // Ignore teardown errors for replaced native bindings.
        }
        this.boundShortcuts.delete(stroke);
      }
      try {
        const stop = this.keymapImpl.bind(stroke, () => {
          if (stroke === "escape" && this.chordPrefix()) {
            this.resetChord();
            return;
          }
          if (stroke === "escape" && this.handleEscape()) return;
          if (!def || !this.canExecute(def.id, "shortcut")) return;
          const nextPrefix = prefix ? `${prefix} ${stroke}` : stroke;
          if (nextPrefix !== sequence) {
            this.resetChord();
            this.chordPrefix.set(nextPrefix);
            this.chordTimeout = setTimeout(() => this.resetChord(), 1000);
          } else {
            this.resetChord();
            void this.execute(def.id, "shortcut");
          }
        }, { scope: "app", ...(stroke === "escape" ? { when: "always" as const, overFocused: true } : def?.keyOptions) });
        this.boundShortcuts.set(stroke, { signature, stop });
      } catch (err) {
        console.warn(`[actions/registry] skipped shortcut "${stroke}" for "${def?.id ?? "escape"}":`, err);
      }
    }
  }

  /** Reconciles only changed native bindings as context, registration or user bindings change. */
  bindKeymap(): () => void {
    this.keymapRefCount += 1;
    let released = false;
    effect(() => {
      if (!released) this.syncKeymap();
    });
    return () => {
      if (released) return;
      released = true;
      this.keymapRefCount -= 1;
      if (this.keymapRefCount !== 0) return;
      this.keymapUpdate += 1;
      this.resetChord();
      for (const { stop } of this.boundShortcuts.values()) stop();
      this.boundShortcuts.clear();
    };
  }

  /** Helper converting one registered command ID into a native desktop `MenuItem`. */
  menuItem(id: string, override?: { label?: string; disabled?: boolean }): NativeMenuItem | null {
    const def = this.commands.get(id);
    if (!def) return null;
    const isChecked = def.checked ? def.checked() : undefined;
    const shortcut = this.effectiveShortcut(def);
    return {
      label: override?.label ?? def.label(),
      shortcut: !def.keyOptions && shortcut && shortcutStrokes(shortcut).length === 1 ? shortcut : undefined,
      disabled: override?.disabled ?? Boolean(def.disabled?.()),
      checked: isChecked,
      onSelect: () => {
        void this.execute(id, "menu");
      },
    };
  }

  private record(entry: CommandExecutionRecord): void {
    this.history.push(entry);
    if (this.history.length > 64) this.history.shift();
  }
}

/** App-wide singleton domain command bus. */
export const commandBus = new CommandBus();
