import { cleanup, mount, Scroll, signal, Text, View, type JSX } from "nsh";
import { commandBus } from "../actions";
import { Badge, Button, Surface } from "../ui";
import {
  AttachmentSourcesPluginList,
  ComposerPluginSlotsBar,
  createControlledComposerDraftHandle,
  createControlledNewWorkspaceHandle,
  createPluginClientApi,
  NewWorkspacePluginItems,
  PluginCodeBlock,
  resetExtensionsRuntime,
  resetPluginDeepSlots,
  resetPluginSlots,
  TIMELINE_PLUGIN_DATA_MAX_BYTES,
  TimelinePluginCard,
  utf8ByteLength,
  type SerializedPluginAttachmentDescriptor,
} from "./index";

const FIXTURE_PLUGIN_ID = "fixture.deep";

/** Builds a valid CJK-heavy payload whose serialized JSON is EXACTLY `targetBytes` UTF-8 bytes. */
function buildExactUtf8JsonPayload(targetBytes: number): { text: string } {
  // '{"text":""}' is 11 ASCII bytes.
  const overhead = 11;
  const remaining = targetBytes - overhead;
  const cjkCount = Math.floor(remaining / 3);
  const asciiPad = remaining - cjkCount * 3;
  const value = "中".repeat(cjkCount) + "a".repeat(asciiPad);
  const candidate = { text: value };
  const actual = utf8ByteLength(JSON.stringify(candidate));
  if (actual !== targetBytes) {
    throw new Error(`Expected ${targetBytes} UTF-8 bytes, got ${actual}`);
  }
  return candidate;
}

/**
 * Self-contained headless UI fixture covering all Ticket 10 deep interaction slots:
 * - Command Center / Actions / remappable Keybindings via `commandBus`
 * - Composer header buttons / pills / pill items / custom items (controlled draft handle)
 * - New Workspace preset items (controlled handle)
 * - Attachment sources with strictly serializable icons
 * - Timeline `type: "plugin"` cards (valid, multibyte CJK 64 KiB boundary fallback, version mismatch, throwing)
 * - Code block renderers (case-insensitive match, streaming/complete phase, null & throwing fallbacks)
 * - Empty & disabled states
 */
export function DeepSlotsFixture(): JSX.Element {
  resetExtensionsRuntime();
  resetPluginSlots();
  resetPluginDeepSlots();
  commandBus.clearHistory();

  const draftText = signal("");
  const draftMeta = signal("");
  const wsTitle = signal("");
  const wsMeta = signal("");
  const attachedSummary = signal("none");
  const commandRunCount = signal(0);
  const controlsDisabled = signal(false);
  const showEmpty = signal(false);

  const draftHandle = createControlledComposerDraftHandle({
    text: "",
    onChange: (snap) => {
      draftText.set(snap.text);
      draftMeta.set(JSON.stringify(snap.metadata));
    },
  });

  const wsHandle = createControlledNewWorkspaceHandle({
    title: "",
    onChange: (snap) => {
      wsTitle.set(snap.title);
      wsMeta.set(JSON.stringify(snap.metadata));
    },
  });

  const api = createPluginClientApi(FIXTURE_PLUGIN_ID);

  const disposers: Array<() => void> = [];
  const registerAll = () => {
    disposers.push(
      api.slots.registerCommand({
        id: "run-audit",
        label: "Run Deep Audit",
        context: "workspace",
        shortcut: "mod+shift+d",
        run: () => {
          commandRunCount.update((n) => n + 1);
        },
      }),
    );

    disposers.push(
      api.slots.registerComposerHeaderButton({
        id: "insert-template",
        label: "Insert Spec",
        icon: "sparkles",
        onPress: (draft) => {
          draft.appendText("SPEC: ");
          draft.setMetadata("source", "header-btn");
        },
      }),
    );

    disposers.push(
      api.slots.registerComposerPill({
        id: "mode-pill",
        label: "Presets",
        badge: "2",
        icon: "command",
        items: [
          {
            id: "review",
            label: "Code Review Preset",
            icon: "eye",
            onSelect: (draft) => {
              draft.setText("Review this PR carefully.");
              draft.setMetadata("preset", "review");
            },
          },
          {
            id: "test",
            label: "Unit Test Preset",
            icon: "check-circle",
            onSelect: (draft) => {
              draft.setText("Write headless tests.");
              draft.setMetadata("preset", "test");
            },
          },
        ],
      }),
    );

    disposers.push(
      api.slots.registerComposerItem({
        id: "status-chip",
        label: "Deep Status Chip",
        render: () => (
          <Badge testID="fixture-composer-custom-item" variant="info" size="sm">
            Plugin Item Ready
          </Badge>
        ),
      }),
    );

    disposers.push(
      api.slots.registerNewWorkspaceItem({
        id: "sandbox-ws",
        label: "Sandbox Template",
        description: "Creates an isolated Workspace preset",
        icon: "folder",
        onSelect: (handle) => {
          handle.setTitle("Plugin Sandbox");
          handle.setMetadata("template", "sandbox");
        },
      }),
    );

    disposers.push(
      api.slots.registerAttachmentSource({
        id: "spec-source",
        label: "Attach Spec Note",
        icon: { kind: "lucide", name: "file" },
        pick: async () => ({
          label: "spec-note.md",
          mimeType: "text/markdown",
          sizeBytes: 128,
          content: "# Spec",
          metadata: { origin: "plugin" },
        }),
      }),
    );

    disposers.push(
      api.slots.registerTimelineRenderer({
        id: "summary-card",
        kind: "audit.summary",
        version: "1",
        validateData: (data) =>
          Boolean(data && typeof data === "object" && typeof (data as { text?: unknown }).text === "string"),
        render: (ctx) => {
          const data = ctx.data as { text: string };
          return (
            <Surface testID={`fixture-rendered-card-${ctx.itemId}`} variant="card" bordered radius="md" class="gap-1 p-3">
              <Text class="text-xs font-semibold text-foreground">{`Summary v${ctx.version}`}</Text>
              <Text class="text-xs text-muted-foreground">{`${ctx.byteLength} bytes`}</Text>
              <Text class="text-xs text-foreground">{data.text.slice(0, 32)}</Text>
            </Surface>
          );
        },
      }),
    );

    disposers.push(
      api.slots.registerTimelineRenderer({
        id: "throw-card",
        kind: "audit.boom",
        version: "1",
        render: () => {
          throw new Error("Card renderer crashed");
        },
      }),
    );

    disposers.push(
      api.slots.registerCodeBlockRenderer({
        id: "mermaid-renderer",
        languages: ["mermaid"],
        render: (ctx) => {
          if (ctx.code.includes("RETURN_NULL")) return null;
          if (ctx.code.includes("THROW_ERR")) throw new Error("Code renderer exploded");
          return (
            <Surface
              testID={`fixture-mermaid-block-${ctx.phase}`}
              variant="card"
              bordered
              radius="md"
              class="gap-1 p-2.5"
            >
              <Badge variant="info" size="sm">
                {`MERMAID:${ctx.phase}`}
              </Badge>
              <Text class="font-mono text-xs text-foreground">{ctx.code}</Text>
            </Surface>
          );
        },
      }),
    );
  };

  registerAll();

  const exactOkPayload = buildExactUtf8JsonPayload(TIMELINE_PLUGIN_DATA_MAX_BYTES);
  const oversizedPayload = buildExactUtf8JsonPayload(TIMELINE_PLUGIN_DATA_MAX_BYTES + 1);

  cleanup(() => {
    for (const d of disposers) d();
    resetExtensionsRuntime();
    resetPluginSlots();
    resetPluginDeepSlots();
  });

  const handleAttach = (att: SerializedPluginAttachmentDescriptor) => {
    // Must stay 100% JSON-serializable for draft persistence!
    const roundTripped = JSON.parse(JSON.stringify(att)) as SerializedPluginAttachmentDescriptor;
    attachedSummary.set(`${roundTripped.label}:${roundTripped.icon.kind}`);
  };

  return (
    <Scroll testID="deep-slots-fixture" class="flex-1 bg-background text-foreground">
      <View class="gap-4 p-4">
        <View class="flex-row flex-wrap items-center justify-between gap-2">
          <Text role="header" class="text-base font-semibold text-foreground">
            Deep Slots Fixture
          </Text>
          <View class="flex-row flex-wrap items-center gap-2">
            <Button
              testID="fixture-toggle-disabled-btn"
              size="sm"
              variant="outline"
              onPress={() => controlsDisabled.update((v) => !v)}
            >
              Toggle Disabled
            </Button>
            <Button
              testID="fixture-clear-slots-btn"
              size="sm"
              variant="outline"
              onPress={() => {
                while (disposers.length > 0) {
                  disposers.pop()?.();
                }
                showEmpty.set(true);
              }}
            >
              Clear Slots
            </Button>
            <Button
              testID="fixture-run-cmd-btn"
              size="sm"
              variant="primary"
              onPress={() => {
                commandBus.setContextFlag("workspace", true);
                void commandBus.execute(`${FIXTURE_PLUGIN_ID}:run-audit`, "palette");
              }}
            >
              Run Command
            </Button>
          </View>
        </View>

        <Text testID="fixture-cmd-count" class="text-xs text-muted-foreground">
          {`cmd-runs:${commandRunCount()}`}
        </Text>

        {/* Composer Plugin Slots */}
        <Surface variant="card" bordered radius="md" class="gap-2 p-3">
          <ComposerPluginSlotsBar draft={draftHandle} disabled={controlsDisabled()} />
          <Text testID="fixture-draft-text" class="text-xs text-foreground">
            {`draft:${draftText()}`}
          </Text>
          <Text testID="fixture-draft-meta" class="text-xs text-muted-foreground">
            {`draft-meta:${draftMeta()}`}
          </Text>
          {() =>
            showEmpty() ? (
              <Text testID="fixture-composer-empty" class="text-xs text-muted-foreground">
                composer-slots-empty
              </Text>
            ) : null
          }
        </Surface>

        {/* New Workspace Items */}
        <Surface variant="card" bordered radius="md" class="gap-2 p-3">
          <NewWorkspacePluginItems handle={wsHandle} disabled={controlsDisabled()} />
          <Text testID="fixture-ws-title" class="text-xs text-foreground">
            {`ws-title:${wsTitle()}`}
          </Text>
          <Text testID="fixture-ws-meta" class="text-xs text-muted-foreground">
            {`ws-meta:${wsMeta()}`}
          </Text>
        </Surface>

        {/* Attachment Sources */}
        <Surface variant="card" bordered radius="md" class="gap-2 p-3">
          <AttachmentSourcesPluginList
            onAttach={handleAttach}
            disabled={controlsDisabled()}
          />
          <Text testID="fixture-attached-summary" class="text-xs text-foreground">
            {`attached:${attachedSummary()}`}
          </Text>
        </Surface>

        {/* Timeline Plugin Cards */}
        <View class="gap-2">
          <TimelinePluginCard
            itemId="exact-ok"
            payload={{ kind: "audit.summary", version: "1", data: exactOkPayload }}
          />
          <TimelinePluginCard
            itemId="cjk-oversized"
            payload={{ kind: "audit.summary", version: "1", data: oversizedPayload }}
          />
          <TimelinePluginCard
            itemId="bad-version"
            payload={{ kind: "audit.summary", version: "9", data: { text: "nope" } }}
          />
          <TimelinePluginCard
            itemId="boom-card"
            payload={{ kind: "audit.boom", version: "1", data: {} }}
          />
        </View>

        {/* Code Block Renderers */}
        <View class="gap-2">
          <PluginCodeBlock
            testID="cb-streaming"
            value={{ language: "MERMAID", code: "graph TD; A-->B;" }}
            phase="streaming"
          />
          <PluginCodeBlock
            testID="cb-complete"
            value={{ language: "Mermaid", code: "graph LR; X-->Y;" }}
            phase="complete"
          />
          <PluginCodeBlock
            testID="cb-null-fallback"
            value={{ language: "mermaid", code: "RETURN_NULL" }}
            phase="complete"
          />
          <PluginCodeBlock
            testID="cb-throw-fallback"
            value={{ language: "mermaid", code: "THROW_ERR" }}
            phase="complete"
          />
        </View>
      </View>
    </Scroll>
  );
}

mount(DeepSlotsFixture);
