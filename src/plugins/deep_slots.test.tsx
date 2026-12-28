import { expect, open, test } from "nsh/test";
import type { TimelineItemDto } from "lyrel-native";
import { commandBus } from "../actions";
import {
  applyPluginTimelineTransformers,
  createControlledComposerDraftHandle,
  createPluginClientApi,
  executePluginSlashCommand,
  getEffectiveKeybinding,
  listDeepSlots,
  listPluginCommands,
  listPluginSlashCommands,
  matchPluginMarkdownText,
  MAX_MARKDOWN_MATCHER_PATTERN_LENGTH,
  PluginSlotError,
  registerPluginAttachmentSource,
  registerPluginCodeBlockRenderer,
  registerPluginCommand,
  registerPluginKeybinding,
  registerPluginMarkdownMatcher,
  registerPluginSlashCommand,
  registerPluginTimelineRenderer,
  registerPluginTimelineTransformer,
  resetExtensionsRuntime,
  resetPluginDeepSlots,
  resetPluginSlots,
  serializePluginAttachmentDraft,
  setPluginKeybindingOverride,
  TIMELINE_PLUGIN_DATA_MAX_BYTES,
  tryRenderPluginCodeBlock,
  utf8ByteLength,
  validatePluginTimelineCard,
  validateSafeRegExpPattern,
  validateSerializableAttachmentIcon,
} from "./index";

function resetAll(): void {
  resetExtensionsRuntime();
  resetPluginSlots();
  resetPluginDeepSlots();
  commandBus.clearHistory();
  commandBus.setContextFlag("overlay", false);
  commandBus.setContextFlag("terminal", false);
  commandBus.setContextFlag("browser_guest", false);
  commandBus.setContextFlag("workspace", false);
  commandBus.setContextFlag("agent", false);
}

test("commands, actions & remappable keybindings route strictly through single commandBus with scope contexts", async () => {
  resetAll();
  let runs = 0;
  let actionRuns = 0;
  const api = createPluginClientApi("alpha.cmds");

  const disposeCmd = api.slots.registerCommand({
    id: "inspect",
    label: "Inspect Workspace",
    group: "Alpha",
    context: "workspace",
    shortcut: "mod+shift+i",
    run: () => {
      runs += 1;
    },
  });

  const disposeAction = api.slots.registerAction({
    id: "silent-agent-act",
    label: "Silent Agent Action",
    context: "agent",
    shortcut: "mod+alt+a",
    run: () => {
      actionRuns += 1;
    },
  });

  // Command shows in Command Center search; Action stays hidden by default.
  const searchResults = await commandBus.search("Inspect Workspace");
  expect(searchResults.some((item) => item.id === "alpha.cmds:inspect")).toBe(true);
  const actionSearch = await commandBus.search("Silent Agent Action");
  expect(actionSearch.length).toBe(0);

  // Context predicate blocks shortcut when `workspace` flag is false.
  expect(await commandBus.execute("alpha.cmds:inspect", "shortcut")).toBe(false);
  expect(runs).toBe(0);

  commandBus.setContextFlag("workspace", true);
  expect(await commandBus.execute("alpha.cmds:inspect", "shortcut")).toBe(true);
  expect(runs).toBe(1);

  // Overlay blocks shortcut execution.
  commandBus.setContextFlag("overlay", true);
  expect(await commandBus.execute("alpha.cmds:inspect", "shortcut")).toBe(false);
  expect(runs).toBe(1);
  commandBus.setContextFlag("overlay", false);

  // Agent-scoped action respects `agent` flag.
  expect(await commandBus.execute("alpha.cmds:silent-agent-act", "shortcut")).toBe(false);
  commandBus.setContextFlag("agent", true);
  expect(await commandBus.execute("alpha.cmds:silent-agent-act", "shortcut")).toBe(true);
  expect(actionRuns).toBe(1);

  // Remappable keybinding updates the single global commandBus entry directly.
  const disposeKb = registerPluginKeybinding({
    id: "inspect-kb",
    pluginId: "alpha.cmds",
    commandId: "inspect",
    shortcut: "mod+shift+e",
  });
  expect(getEffectiveKeybinding("alpha.cmds:inspect")).toBe("mod+shift+e");
  expect(commandBus.getCommand("alpha.cmds:inspect")?.shortcut).toBe("mod+shift+e");

  setPluginKeybindingOverride("alpha.cmds:inspect", "ctrl+alt+z");
  expect(getEffectiveKeybinding("alpha.cmds:inspect")).toBe("ctrl+alt+z");
  expect(commandBus.getCommand("alpha.cmds:inspect")?.shortcut).toBe("ctrl+alt+z");

  // Executing via palette invokes the exact same handler (no duplicate logic).
  expect(await commandBus.execute("alpha.cmds:inspect", "palette")).toBe(true);
  expect(runs).toBe(2);

  // Clearing override restores declared binding.
  setPluginKeybindingOverride("alpha.cmds:inspect", null);
  expect(getEffectiveKeybinding("alpha.cmds:inspect")).toBe("mod+shift+e");

  // Confirm synced into slots.ts deep slot seam.
  expect(listDeepSlots("command").length).toBe(2);
  expect(listDeepSlots("action").length).toBe(1);
  expect(listDeepSlots("keybinding").length).toBe(1);
  expect(listPluginCommands().length).toBe(2);

  disposeKb();
  disposeAction();
  disposeCmd();
  expect(commandBus.getCommand("alpha.cmds:inspect")).toBeUndefined();
  expect(commandBus.getCommand("alpha.cmds:silent-agent-act")).toBeUndefined();
  resetAll();
});

test("client slash commands enforce workspace/agent scoping, controlled draft handle, and prototype safety", async () => {
  resetAll();
  let disabledFlag = false;

  const d1 = registerPluginSlashCommand({
    id: "ws-note",
    pluginId: "slash.plugin",
    name: "/Note",
    description: "Insert a workspace note",
    scope: "workspace",
    disabled: () => disabledFlag,
    run: (ctx) => {
      ctx.draft.appendText(`[note] ${ctx.args}`);
      ctx.draft.setOption("kind", "note");
    },
  });

  const d2 = registerPluginSlashCommand({
    id: "ag-boom",
    pluginId: "slash.plugin",
    name: "boom",
    description: "Throws on execute",
    scope: "agent",
    run: () => {
      throw new Error("boom failed");
    },
  });

  expect(listPluginSlashCommands("workspace").map((c) => c.name)).toEqual(["note"]);
  expect(listPluginSlashCommands("agent").map((c) => c.name)).toEqual(["boom"]);

  const draft = createControlledComposerDraftHandle({ text: "" });
  const mismatch = await executePluginSlashCommand("slash.plugin", "ws-note", {
    args: "hello",
    scope: "agent",
    hostId: "h1",
    workspaceId: "w1",
    agentId: "a1",
    draft,
  });
  expect(mismatch.ok).toBe(false);
  if (!mismatch.ok) expect(mismatch.code).toBe("slash_command_scope_mismatch");

  const okRes = await executePluginSlashCommand("slash.plugin", "ws-note", {
    args: "hello",
    scope: "workspace",
    hostId: "h1",
    workspaceId: "w1",
    agentId: null,
    draft,
  });
  expect(okRes.ok).toBe(true);
  expect(draft.getText()).toBe("[note] hello");
  expect(draft.getOptions()).toEqual({ kind: "note" });

  // Prototype pollution keys rejected on controlled draft handle.
  let protoBlocked = false;
  try {
    draft.setMetadata("__proto__", { polluted: true });
  } catch (err) {
    protoBlocked = err instanceof PluginSlotError && err.code === "forbidden_key";
  }
  expect(protoBlocked).toBe(true);

  disabledFlag = true;
  const disRes = await executePluginSlashCommand("slash.plugin", "ws-note", {
    args: "x",
    scope: "workspace",
    hostId: "h1",
    workspaceId: "w1",
    agentId: null,
    draft,
  });
  expect(disRes.ok).toBe(false);
  if (!disRes.ok) expect(disRes.code).toBe("slash_command_disabled");

  const failRes = await executePluginSlashCommand("slash.plugin", "ag-boom", {
    args: "",
    scope: "agent",
    hostId: "h1",
    workspaceId: "w1",
    agentId: "a1",
    draft,
  });
  expect(failRes.ok).toBe(false);
  if (!failRes.ok) expect(failRes.code).toBe("slash_command_failed");

  d1();
  d2();
  resetAll();
});

test("Markdown matchers accept safe bounded RegExp patterns and reject catastrophic ReDoS patterns before compile", () => {
  resetAll();

  const dangerousPatterns = [
    "(a+)+",
    "([a-zA-Z]+)*",
    "(a*)+",
    "(a{1,5}){2,}",
    "((a)+)+",
    "(.*a){10}",
    "(a|a)+",
    "(a|aa)+",
    "(a)\\1",
    "(?<=foo)bar",
  ];

  for (const pat of dangerousPatterns) {
    const res = validateSafeRegExpPattern(pat, "g");
    expect(res.ok).toBe(false);
    if (!res.ok) {
      expect(res.code).toBe("unsafe_regex");
    }
  }

  const tooLong = validateSafeRegExpPattern("a".repeat(MAX_MARKDOWN_MATCHER_PATTERN_LENGTH + 1));
  expect(tooLong.ok).toBe(false);
  if (!tooLong.ok) expect(tooLong.code).toBe("regex_too_long");

  const badFlags = validateSafeRegExpPattern("foo", "gx");
  expect(badFlags.ok).toBe(false);
  if (!badFlags.ok) expect(badFlags.code).toBe("invalid_regex_flags");

  // Registration throws PluginSlotError for unsafe regex.
  let threwUnsafe = false;
  try {
    registerPluginMarkdownMatcher({
      id: "evil",
      pluginId: "md.plugin",
      pattern: "(a+)+$",
      render: () => null as never,
    });
  } catch (err) {
    threwUnsafe = err instanceof PluginSlotError && err.code === "unsafe_regex";
  }
  expect(threwUnsafe).toBe(true);

  // Valid bounded matcher works cleanly.
  const dispose = registerPluginMarkdownMatcher({
    id: "ticket-ref",
    pluginId: "md.plugin",
    pattern: "\\bJIRA-\\d{1,6}\\b",
    flags: "gi",
    render: () => null as never,
  });
  const matches = matchPluginMarkdownText("Fixed JIRA-42 and jira-108 today.");
  expect(matches.map((m) => m.raw)).toEqual(["JIRA-42", "jira-108"]);
  dispose();
  resetAll();
});

test("attachment sources accept serializable icon descriptors and HARD REJECT functions/components with non_serializable_icon", () => {
  resetAll();

  const lucideOk = validateSerializableAttachmentIcon({ kind: "lucide", name: "file" });
  expect(lucideOk.ok).toBe(true);

  const sha = "A".repeat(64);
  const svgOk = validateSerializableAttachmentIcon({ kind: "svg", sha256: sha });
  expect(svgOk.ok).toBe(true);
  if (svgOk.ok && svgOk.icon.kind === "svg") {
    expect(svgOk.icon.sha256).toBe("a".repeat(64));
  }

  const badUnknownLucide = validateSerializableAttachmentIcon({ kind: "lucide", name: "nope-icon" });
  expect(badUnknownLucide.ok).toBe(false);
  if (!badUnknownLucide.ok) expect(badUnknownLucide.code).toBe("invalid_icon_name");

  const badSvgHash = validateSerializableAttachmentIcon({ kind: "svg", sha256: "not-a-hash" });
  expect(badSvgHash.ok).toBe(false);
  if (!badSvgHash.ok) expect(badSvgHash.code).toBe("invalid_svg_hash");

  // Hard reject function / JSX component references with `non_serializable_icon`.
  const nonSerializableInputs: unknown[] = [
    () => null,
    { $$typeof: Symbol("react.element"), type: "svg" },
    { kind: "lucide", name: "file", render: () => null },
    "file",
    null,
    123,
  ];
  for (const bad of nonSerializableInputs) {
    let errCode = "";
    try {
      registerPluginAttachmentSource({
        id: "bad-src",
        pluginId: "att.plugin",
        label: "Bad Source",
        icon: bad as never,
        pick: async () => null,
      });
    } catch (err) {
      if (err instanceof PluginSlotError) errCode = err.code;
    }
    expect(errCode).toBe("non_serializable_icon");
  }

  // Valid serializable source registers and persists through JSON.stringify.
  const dispose = registerPluginAttachmentSource({
    id: "good-src",
    pluginId: "att.plugin",
    label: "Good Source",
    icon: { kind: "lucide", name: "sparkles" },
    pick: async () => null,
  });
  const serialized = serializePluginAttachmentDraft(
    { pluginId: "att.plugin", id: "good-src", icon: { kind: "lucide", name: "sparkles" } },
    { label: "doc.md", sizeBytes: 42, content: "hi" },
  );
  const parsed = JSON.parse(JSON.stringify(serialized));
  expect(parsed.icon).toEqual({ kind: "lucide", name: "sparkles" });
  dispose();
  resetAll();
});

test("timeline transformers & renderers enforce kind + version + schema and real multibyte UTF-8 64 KiB boundary", () => {
  resetAll();

  const dTr1 = registerPluginTimelineTransformer({
    id: "tag-user",
    pluginId: "tl.plugin",
    itemTypes: ["user_message"],
    transform: (item) => ({
      ...item,
      item: { ...(item.item as Record<string, unknown>), transformed: true },
    }),
  });
  const dTr2 = registerPluginTimelineTransformer({
    id: "throw-tr",
    pluginId: "tl.plugin",
    itemTypes: ["user_message"],
    transform: () => {
      throw new Error("transformer failed");
    },
  });

  const sampleItems: TimelineItemDto[] = [
    {
      id: "u1",
      seqStart: 1,
      seqEnd: 1,
      provider: "mock",
      itemType: "user_message",
      turnId: "t1",
      turnTrigger: true,
      timestamp: "2026-12-27T00:00:00Z",
      streaming: false,
      item: { text: "hi" },
    },
    {
      id: "a1",
      seqStart: 2,
      seqEnd: 2,
      provider: "mock",
      itemType: "assistant_message",
      turnId: "t1",
      turnTrigger: false,
      timestamp: "2026-12-27T00:00:01Z",
      streaming: false,
      item: { text: "ok" },
    },
  ];
  const transformed = applyPluginTimelineTransformers(sampleItems);
  expect((transformed[0].item as Record<string, unknown>).transformed).toBe(true);
  expect((transformed[1].item as Record<string, unknown>).transformed).toBeUndefined();

  const dRen = registerPluginTimelineRenderer({
    id: "metrics",
    pluginId: "tl.plugin",
    kind: "metrics.card",
    version: "2",
    validateData: (data) =>
      Boolean(data && typeof data === "object" && typeof (data as { text?: unknown }).text === "string"),
    render: () => null as never,
  });

  // Build CJK payloads whose UTF-16 `.length` is ~21.8k chars (< 65536) while real UTF-8 byte length hits exact boundary!
  const overhead = utf8ByteLength(JSON.stringify({ text: "" })); // 11 bytes
  const buildCjk = (targetBytes: number) => {
    const rem = targetBytes - overhead;
    const cjk = Math.floor(rem / 3);
    const pad = rem - cjk * 3;
    return { text: "中".repeat(cjk) + "x".repeat(pad) };
  };

  const exact64KiB = buildCjk(TIMELINE_PLUGIN_DATA_MAX_BYTES);
  expect(exact64KiB.text.length).toBeLessThan(25_000);
  expect(utf8ByteLength(JSON.stringify(exact64KiB))).toBe(65_536);

  const okBoundary = validatePluginTimelineCard({
    kind: "metrics.card",
    version: "2",
    data: exact64KiB,
  });
  expect(okBoundary.ok).toBe(true);
  if (okBoundary.ok) {
    expect(okBoundary.byteLength).toBe(65_536);
    expect(Object.isFrozen(okBoundary.data)).toBe(true);
  }

  const overByOneByte = buildCjk(TIMELINE_PLUGIN_DATA_MAX_BYTES + 1);
  expect(overByOneByte.text.length).toBeLessThan(25_000);
  expect(utf8ByteLength(JSON.stringify(overByOneByte))).toBe(65_537);

  const overRes = validatePluginTimelineCard({
    kind: "metrics.card",
    version: "2",
    data: overByOneByte,
  });
  expect(overRes.ok).toBe(false);
  if (!overRes.ok) {
    expect(overRes.code).toBe("oversized_data");
    expect(overRes.byteLength).toBe(65_537);
  }

  expect(validatePluginTimelineCard(null).ok).toBe(false);
  const missRes = validatePluginTimelineCard({ kind: "unknown.card", version: "1", data: {} });
  expect(missRes.ok).toBe(false);
  if (!missRes.ok) expect(missRes.code).toBe("missing_renderer");

  const verRes = validatePluginTimelineCard({ kind: "metrics.card", version: "1", data: { text: "hi" } });
  expect(verRes.ok).toBe(false);
  if (!verRes.ok) expect(verRes.code).toBe("version_mismatch");

  const schemaRes = validatePluginTimelineCard({ kind: "metrics.card", version: "2", data: { text: 123 } });
  expect(schemaRes.ok).toBe(false);
  if (!schemaRes.ok) expect(schemaRes.code).toBe("schema_invalid");

  dRen();
  dTr2();
  dTr1();
  resetAll();
});

test("code block renderers match language case-insensitively, pass streaming/complete phase, and fall back on null/throw", () => {
  resetAll();
  const seenPhases: string[] = [];

  const d1 = registerPluginCodeBlockRenderer({
    id: "primary-ts",
    pluginId: "cb.plugin",
    languages: ["TypeScript"],
    order: 1,
    render: (ctx) => {
      seenPhases.push(`${ctx.normalizedLanguage}:${ctx.phase}`);
      if (ctx.code === "NULL") return null;
      if (ctx.code === "THROW") throw new Error("boom");
      return { tag: "custom" } as never;
    },
  });

  const hitStream = tryRenderPluginCodeBlock({
    code: "const a = 1;",
    language: "TYPESCRIPT",
    phase: "streaming",
  });
  expect(hitStream).not.toBeNull();

  const hitComplete = tryRenderPluginCodeBlock({
    code: "const b = 2;",
    language: "typescript",
    phase: "complete",
  });
  expect(hitComplete).not.toBeNull();
  expect(seenPhases).toEqual(["typescript:streaming", "typescript:complete"]);

  expect(tryRenderPluginCodeBlock({ code: "NULL", language: "TypeScript", phase: "complete" })).toBeNull();
  expect(tryRenderPluginCodeBlock({ code: "THROW", language: "TypeScript", phase: "complete" })).toBeNull();
  expect(tryRenderPluginCodeBlock({ code: "fn main(){}", language: "rust", phase: "complete" })).toBeNull();

  d1();
  resetAll();
});

test("deep interaction slots end-to-end on Windows desktop (1280x800): composer, pills, workspace presets, attachments, cards, code blocks & fallbacks", async () => {
  const app = await open("./DeepSlotsFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 800,
  });

  await app.waitFor("Deep Slots Fixture");
  // Verify exact 65536-byte multibyte CJK card rendered cleanly.
  await app.waitFor("id:fixture-rendered-card-exact-ok");
  await app.waitFor("65536 bytes");

  // Verify 65537-byte multibyte CJK card triggered oversized fallback.
  await app.waitFor("id:timeline-plugin-card-cjk-oversized-fallback");
  await app.waitFor("oversized_data");

  // Verify version mismatch & throwing card fallbacks.
  await app.waitFor("id:timeline-plugin-card-bad-version-fallback");
  await app.waitFor("version_mismatch");
  await app.waitFor("id:timeline-plugin-card-boom-card-render-error");

  // Verify code block case-insensitive matching, phases, and null/throw fallbacks.
  await app.waitFor("id:fixture-mermaid-block-streaming");
  await app.waitFor("MERMAID:streaming");
  await app.waitFor("id:fixture-mermaid-block-complete");
  await app.waitFor("MERMAID:complete");
  await app.waitFor("id:cb-null-fallback-fallback");
  await app.waitFor("id:cb-throw-fallback-fallback");

  // Command execution via commandBus.
  await app.press("id:fixture-run-cmd-btn");
  await app.waitFor("text:cmd-runs:1");

  // Composer header button & pill menu interaction through controlled draft handle.
  await app.press("id:plugin-composer-header-fixture.deep-insert-template");
  await app.waitFor("text:draft:SPEC: ");
  await app.waitFor("id:fixture-composer-custom-item");

  await app.press("id:plugin-composer-pill-fixture.deep-mode-pill");
  await app.press("Code Review Preset");
  await app.waitFor("text:draft:Review this PR carefully.");

  // New Workspace preset item via controlled handle.
  await app.press("id:plugin-new-workspace-item-fixture.deep-sandbox-ws");
  await app.waitFor("text:ws-title:Plugin Sandbox");

  // Attachment source with serializable Lucide icon round-trips via JSON.
  await app.press("id:plugin-attachment-source-fixture.deep-spec-source");
  await app.waitFor("text:attached:spec-note.md:lucide");

  // Keyboard Tab + disabled state check: pressing a disabled button must be rejected.
  await app.keyboard.press("tab");
  await app.press("id:fixture-toggle-disabled-btn");
  let disabledRejected = false;
  try {
    await app.press("id:plugin-composer-header-fixture.deep-insert-template");
  } catch {
    disabledRejected = true;
  }
  expect(disabledRejected).toBe(true);
  // Draft stays unchanged while disabled.
  await app.waitFor("text:draft:Review this PR carefully.");

  // Clear slots -> empty states rendered cleanly.
  await app.press("id:fixture-clear-slots-btn");
  await app.waitFor("text:composer-slots-empty");
  await app.waitFor("No Plugin Workspace presets registered.");
  await app.waitFor("No Plugin Attachment sources registered.");
});

test("deep interaction slots end-to-end on mobile viewports (iOS 390x844 & Android 412x915)", async () => {
  const iosApp = await open("./DeepSlotsFixture.tsx", {
    platform: "ios",
    width: 390,
    height: 844,
  });
  await iosApp.waitFor("id:fixture-rendered-card-exact-ok");
  await iosApp.waitFor("id:timeline-plugin-card-cjk-oversized-fallback");
  await iosApp.waitFor("id:fixture-mermaid-block-streaming");
  await iosApp.press("id:plugin-composer-header-fixture.deep-insert-template");
  await iosApp.waitFor("text:draft:SPEC: ");
  await iosApp.press("id:plugin-attachment-source-fixture.deep-spec-source");
  await iosApp.waitFor("text:attached:spec-note.md:lucide");

  const androidApp = await open("./DeepSlotsFixture.tsx", {
    platform: "android",
    width: 412,
    height: 915,
  });
  await androidApp.waitFor("id:fixture-rendered-card-exact-ok");
  await androidApp.waitFor("id:timeline-plugin-card-cjk-oversized-fallback");
  await androidApp.waitFor("id:fixture-mermaid-block-complete");
  await androidApp.press("id:plugin-new-workspace-item-fixture.deep-sandbox-ws");
  await androidApp.waitFor("text:ws-title:Plugin Sandbox");
});
