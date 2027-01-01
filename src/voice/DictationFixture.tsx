import { cleanup, mount, signal, Storage, Text, View, type AnimatedValue, type JSX } from "nsh";
import { setLocale } from "nsh/i18n";
import { RichComposer } from "../composer/RichComposer";
import { extractPlainTextFromRichDoc } from "../components/timeline_utils";
import { registerPluginSlashCommand } from "../plugins";
import { Button, type RichEditorRef } from "../ui";
import {
  createDictationController,
  type DictationAdapter,
  type DictationEmptyReason,
  type DictationMode,
  type DictationStreamEvent,
} from "./dictationStore";
import { isAppAudioOutputMuted, resetOutputMuteForTest } from "./outputMute";

export const FIXTURE_DICTATION_KEY = "lyrel.fixture.s7t08";

export interface DictationFixtureConfig {
  forceDesktop?: boolean;
  paseoCompact?: boolean;
  reducedMotion?: boolean;
  initialMode?: DictationMode;
  appSettingsAvailable?: boolean;
  workspaceLabel?: string;
  cwd?: string;
  dictationTerms?: string[];
}

interface Deferred<T> {
  promise: Promise<T>;
  resolve: (value: T) => void;
  reject: (err: unknown) => void;
}

function createDeferred<T>(): Deferred<T> {
  let resolve!: (value: T) => void;
  let reject!: (err: unknown) => void;
  const promise = new Promise<T>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

export function DictationFixture(): JSX.Element {
  const ready = signal(false);
  const config = signal<DictationFixtureConfig>({
    forceDesktop: true,
    reducedMotion: false,
    initialMode: "toggle",
    appSettingsAvailable: false,
    workspaceLabel: "lyrel-ade",
    cwd: "C:/repo/lyrel",
    dictationTerms: ["Agent session", "Composer", "Worktree"],
  });

  const draftSnapshot = signal("");
  const lastPrompt = signal("");
  const activeDictId = signal("");
  const finishedCount = signal(0);
  const cancelledCount = signal(0);
  const settingsOpened = signal(0);
  const levelRuns = signal(0);
  const levelUnbinds = signal(0);
  const startCount = signal(0);
  const sendCount = signal(0);
  const lastLevelPushed = signal(0);
  const pluginSlashExec = signal("");

  const unregisterSlash = registerPluginSlashCommand({
    id: "echo",
    pluginId: "fx-plugin",
    name: "echo",
    description: "Echo arguments locally",
    argumentHint: "<text>",
    scope: "agent",
    immediate: true,
    run: (ctx) => {
      pluginSlashExec.set(`${ctx.hostId ?? "null"}|${ctx.args}`);
    },
  });
  const unregisterWorkspaceSlash = registerPluginSlashCommand({
    id: "git-status",
    pluginId: "git-status",
    name: "git-status",
    description: "Show workspace git status",
    scope: "workspace",
    immediate: true,
    run: (ctx) => {
      pluginSlashExec.set(`ws:${ctx.scope}|${ctx.hostId ?? "null"}|${ctx.args}`);
    },
  });
  cleanup(() => {
    unregisterSlash();
    unregisterWorkspaceSlash();
  });

  let editorRef: RichEditorRef | null = null;
  let pendingStart: Deferred<{ dictationId: string }> | null = null;
  let currentLevelAnim: AnimatedValue | null = null;
  let nextFinishEmptyReason: DictationEmptyReason | null = null;
  let seq = 0;
  const listeners = new Set<(event: DictationStreamEvent) => void>();

  const emit = (event: DictationStreamEvent) => {
    for (const listener of listeners) {
      listener(event);
    }
  };

  const refreshDraft = async () => {
    if (!editorRef) return;
    try {
      const doc = await editorRef.docJson();
      draftSnapshot.set(extractPlainTextFromRichDoc(doc));
    } catch {
      // Ignore transient read error.
    }
  };

  const adapter: DictationAdapter = {
    start(input) {
      startCount.update((n) => n + 1);
      lastPrompt.set(input.transcriptionPrompt ?? "");
      pendingStart = createDeferred<{ dictationId: string }>();
      return pendingStart.promise;
    },
    async finish() {
      finishedCount.update((n) => n + 1);
      if (nextFinishEmptyReason) {
        const reason = nextFinishEmptyReason;
        nextFinishEmptyReason = null;
        return { empty: true, reason };
      }
    },
    async cancel() {
      cancelledCount.update((n) => n + 1);
    },
    subscribe(listener) {
      listeners.add(listener);
      return () => {
        listeners.delete(listener);
      };
    },
    runLevelMeter(target) {
      currentLevelAnim = target;
      levelRuns.update((n) => n + 1);
    },
    unbindLevelMeter() {
      levelUnbinds.update((n) => n + 1);
    },
    async checkAppSettingsAvailable() {
      return Boolean(config().appSettingsAvailable);
    },
    async openAppSettings() {
      settingsOpened.update((n) => n + 1);
      return true;
    },
  };

  void (async () => {
    resetOutputMuteForTest();
    setLocale("en");
    try {
      const raw = await Storage.getItem(FIXTURE_DICTATION_KEY);
      if (raw) {
        config.set({ ...config(), ...(JSON.parse(raw) as DictationFixtureConfig) });
      }
    } catch {
      // Keep defaults.
    }
    ready.set(true);
  })();

  return (
    <View testID="dictation-fixture-root" class="flex-1 justify-end gap-1.5 bg-background p-2">
      {/* Deterministic test-driver controls above the real RichComposer */}
      <View class="flex-row flex-wrap gap-1 border-b border-border pb-1">
        <Button
          testID="drv-seed-caret"
          variant="ghost"
          size="sm"
          style={{ minHeight: 24, height: 24 }}
          onPress={() => {
            if (!editorRef) return;
            void (async () => {
              await editorRef!.setDocJson({
                type: "doc",
                content: [{ type: "paragraph", content: [{ type: "text", text: "before  after" }] }],
              });
              // ProseMirror paragraph content starts at pos 1: "before " = 7 chars -> pos 8.
              editorRef!.setSelection(8, 8);
              editorRef!.focus();
              await refreshDraft();
            })();
          }}
        >
          Seed Caret
        </Button>
        <Button
          testID="drv-seed-adjacent"
          variant="ghost"
          size="sm"
          style={{ minHeight: 24, height: 24 }}
          onPress={() => {
            if (!editorRef) return;
            void (async () => {
              await editorRef!.setDocJson({
                type: "doc",
                content: [{ type: "paragraph", content: [{ type: "text", text: "beforeafter" }] }],
              });
              // Caret between "before" (6 chars, pos 1..7) and "after" -> pos 7.
              editorRef!.setSelection(7, 7);
              editorRef!.focus();
              await refreshDraft();
            })();
          }}
        >
          Seed Adjacent
        </Button>
        <Button
          testID="drv-seed-selection"
          variant="ghost"
          size="sm"
          style={{ minHeight: 24, height: 24 }}
          onPress={() => {
            if (!editorRef) return;
            void (async () => {
              await editorRef!.setDocJson({
                type: "doc",
                content: [{ type: "paragraph", content: [{ type: "text", text: "beforeMIDDLEafter" }] }],
              });
              // Select "MIDDLE": pos 7..13.
              editorRef!.setSelection(7, 13);
              editorRef!.focus();
              await refreshDraft();
            })();
          }}
        >
          Seed Selection
        </Button>
        <Button
          testID="drv-resolve-start"
          variant="ghost"
          size="sm"
          style={{ minHeight: 24, height: 24 }}
          onPress={() => {
            if (!pendingStart) return;
            seq += 1;
            const id = `dict-fx-${seq}`;
            activeDictId.set(id);
            const d = pendingStart;
            pendingStart = null;
            d.resolve({ dictationId: id });
          }}
        >
          Resolve Start
        </Button>
        <Button
          testID="drv-reject-denied"
          variant="ghost"
          size="sm"
          style={{ minHeight: 24, height: 24 }}
          onPress={() => {
            if (!pendingStart) return;
            const d = pendingStart;
            pendingStart = null;
            d.reject(new Error("ERR_ACCESS_DENIED: Microphone permission denied"));
          }}
        >
          Reject Denied
        </Button>
        <Button
          testID="drv-push-level"
          variant="ghost"
          size="sm"
          style={{ minHeight: 24, height: 24 }}
          onPress={() => {
            currentLevelAnim?.set(0.75);
            lastLevelPushed.set(0.75);
          }}
        >
          Push Level
        </Button>
        <Button
          testID="drv-emit-partial"
          variant="ghost"
          size="sm"
          style={{ minHeight: 24, height: 24 }}
          onPress={() => {
            emit({
              kind: "partial",
              dictationId: activeDictId(),
              text: "draft dictated words",
            });
          }}
        >
          Emit Partial
        </Button>
        <Button
          testID="drv-emit-finish-accepted"
          variant="ghost"
          size="sm"
          style={{ minHeight: 24, height: 24 }}
          onPress={() => {
            emit({
              kind: "finish_accepted",
              dictationId: activeDictId(),
              timeoutMs: 11500,
            });
          }}
        >
          Accept Finish
        </Button>
        <Button
          testID="drv-emit-final"
          variant="ghost"
          size="sm"
          style={{ minHeight: 24, height: 24 }}
          onPress={() => {
            emit({
              kind: "final",
              dictationId: activeDictId(),
              text: "spoken",
            });
            queueMicrotask(() => void refreshDraft());
          }}
        >
          Emit Final
        </Button>
        <Button
          testID="drv-emit-final-late"
          variant="ghost"
          size="sm"
          style={{ minHeight: 24, height: 24 }}
          onPress={() => {
            emit({
              kind: "final",
              dictationId: activeDictId(),
              text: "SHOULD_NOT_INJECT",
            });
            queueMicrotask(() => void refreshDraft());
          }}
        >
          Emit Late Final
        </Button>
        <Button
          testID="drv-emit-error-committed"
          variant="ghost"
          size="sm"
          style={{ minHeight: 24, height: 24 }}
          onPress={() => {
            emit({
              kind: "error",
              dictationId: activeDictId(),
              code: "speech_worker_error",
              message: "worker exited unexpectedly",
              retryable: true,
              committedText: "saved part",
            });
          }}
        >
          Emit Worker Error
        </Button>
        <Button
          testID="drv-emit-final-retry"
          variant="ghost"
          size="sm"
          style={{ minHeight: 24, height: 24 }}
          onPress={() => {
            emit({
              kind: "final",
              dictationId: activeDictId(),
              text: "continued part",
            });
            queueMicrotask(() => void refreshDraft());
          }}
        >
          Emit Retry Final
        </Button>
        <Button
          testID="drv-emit-empty-final"
          variant="ghost"
          size="sm"
          style={{ minHeight: 24, height: 24 }}
          onPress={() => {
            emit({
              kind: "final",
              dictationId: activeDictId(),
              text: "   ",
            });
            queueMicrotask(() => void refreshDraft());
          }}
        >
          Emit Empty Final
        </Button>
        <Button
          testID="drv-arm-no-audio"
          variant="ghost"
          size="sm"
          style={{ minHeight: 24, height: 24 }}
          onPress={() => {
            nextFinishEmptyReason = "no-audio";
          }}
        >
          Arm No Audio
        </Button>
        <Button
          testID="drv-seed-plugin-slash"
          variant="ghost"
          size="sm"
          style={{ minHeight: 24, height: 24 }}
          onPress={() => {
            if (!editorRef) return;
            void (async () => {
              await editorRef!.setDocJson({
                type: "doc",
                content: [{ type: "paragraph", content: [{ type: "text", text: "/echo hello world" }] }],
              });
              await refreshDraft();
            })();
          }}
        >
          Seed Slash
        </Button>
        <Button
          testID="drv-seed-workspace-slash"
          variant="ghost"
          size="sm"
          style={{ minHeight: 24, height: 24 }}
          onPress={() => {
            if (!editorRef) return;
            void (async () => {
              await editorRef!.setDocJson({
                type: "doc",
                content: [{ type: "paragraph", content: [{ type: "text", text: "/git-status --short" }] }],
              });
              await refreshDraft();
            })();
          }}
        >
          Seed WS Slash
        </Button>
        <Button
          testID="drv-read-draft"
          variant="ghost"
          size="sm"
          style={{ minHeight: 24, height: 24 }}
          onPress={() => void refreshDraft()}
        >
          Read Draft
        </Button>
      </View>

      {/* Observable telemetry readouts */}
      <View class="flex-row flex-wrap gap-2 px-1">
        <Text testID="fixture-draft-text" class="font-mono text-xs text-foreground">
          {`draft:${draftSnapshot()}`}
        </Text>
        <Text testID="fixture-last-prompt" class="font-mono text-xs text-muted-foreground">
          {`prompt:${lastPrompt().replace(/\n/g, " | ")}`}
        </Text>
        <Text testID="fixture-counts" class="font-mono text-xs text-muted-foreground">
          {() =>
            `start:${startCount()} fin:${finishedCount()} can:${cancelledCount()} send:${sendCount()} set:${settingsOpened()} meter:${levelRuns()}/${levelUnbinds()} lvl:${lastLevelPushed()} mute:${isAppAudioOutputMuted()} slash:${pluginSlashExec()}`
          }
        </Text>
      </View>

      {() =>
        ready() ? (
          <RichComposer
            hostId="host_dict_fx"
            workspaceId="ws_dictation_fx"
            agentId="agent_dictation_fx"
            workspaceLabel={config().workspaceLabel}
            cwd={config().cwd}
            dictationTerms={config().dictationTerms}
            dictationAdapter={adapter}
            initialDictationMode={config().initialMode}
            paseoCompact={config().paseoCompact}
            forceDesktop={config().forceDesktop}
            reducedMotion={config().reducedMotion}
            connected
            isRunning={false}
            editorRef={(ref) => {
              editorRef = ref;
            }}
            onSend={async () => {
              sendCount.update((n) => n + 1);
              return { payload: { status: "accepted" } };
            }}
          />
        ) : (
          <Text class="text-xs text-muted-foreground">Loading...</Text>
        )
      }
    </View>
  );
}

mount(() => <DictationFixture />);
