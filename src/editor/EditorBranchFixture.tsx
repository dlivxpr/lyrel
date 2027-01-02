import { mount, signal, Storage, Text, View, type JSX } from "nsh";
import {
  getReviewAttachmentMirror,
  resetCodeReviewStore,
} from "../store/code_review_store";
import { resetEditorBuffersStore } from "../store/editor_buffers_store";
import { resetRepositorySurfaceStore } from "../store/repository_surface_store";
import { Button, Input } from "../ui";
import { GitOperationsPopover } from "../git";
import { EditorPanel } from "./EditorPanel";

export const EDITOR_FIXTURE_KEY = "lyrel.fixture.editor_git";

export interface EditorFixtureConfig {
  hostId: string;
  serverId: string;
  cwd: string;
  workspaceId: string;
  initialFiles?: string[];
  simulatePlatformUnavailable?: boolean;
}

export function EditorBranchFixture(): JSX.Element {
  const cfg = signal<EditorFixtureConfig | null>(null);
  const requestedOpen = signal<string | null>(null);
  const pathInput = signal("");
  const lastSaved = signal("none");
  const lastConflictAtt = signal("none");
  const simulatedUnavailable = signal(false);
  const editorMountGen = signal(0);
  const hideTabBar = signal(false);

  resetRepositorySurfaceStore();
  resetCodeReviewStore();
  resetEditorBuffersStore();

  void Storage.getItem(EDITOR_FIXTURE_KEY).then((raw) => {
    if (!raw) return;
    try {
      const parsed = JSON.parse(raw) as EditorFixtureConfig;
      simulatedUnavailable.set(Boolean(parsed.simulatePlatformUnavailable));
      cfg.set(parsed);
    } catch {
      // ignore invalid fixture storage payload
    }
  });

  const composerSummary = (): string => {
    const c = cfg();
    if (!c) return "att:0";
    const draft = getReviewAttachmentMirror(c.workspaceId);
    const kinds = draft.attachments.map((a) => `${a.kind}:${a.label}`).join("|");
    return `att:${draft.attachments.length}|${kinds}`;
  };

  return (
    <View testID="editor-fixture-root" class="flex-1 bg-background">
      {() => {
        const c = cfg();
        if (!c) {
          return (
            <View class="p-4">
              <Text class="text-xs text-muted-foreground">Loading fixture...</Text>
            </View>
          );
        }

        const unavailableOp = simulatedUnavailable()
          ? async () => {
              throw new Error(
                "ERR_FEATURE_UNAVAILABLE_ON_PLATFORM: native OS path operations are unavailable on this platform",
              );
            }
          : undefined;

        return (
          <View class="flex-1">
            {/* Compact test control bar */}
            <View class="flex-row flex-wrap items-center gap-2 border-b border-border bg-card px-3 py-1.5">
              <Input
                testID="fixture-open-path-input"
                size="sm"
                value={pathInput()}
                placeholder="relative/path"
                onChange={({ value }) => pathInput.set(value)}
                class="w-48"
              />
              <Button
                testID="fixture-open-path-btn"
                size="sm"
                variant="outline"
                onPress={() => {
                  const p = pathInput().trim();
                  if (p) requestedOpen.set(p);
                }}
              >
                Open file
              </Button>
              <Button
                testID="fixture-toggle-unavailable-btn"
                size="sm"
                variant={simulatedUnavailable() ? "secondary" : "ghost"}
                onPress={() => simulatedUnavailable.update((v) => !v)}
              >
                {simulatedUnavailable() ? "Sim:Web/Mobile" : "Sim:Desktop"}
              </Button>
              <Button
                testID="fixture-remount-editor-btn"
                size="sm"
                variant="outline"
                onPress={() => editorMountGen.update((n) => n + 1)}
              >
                Remount Editor
              </Button>
              <Button
                testID="fixture-toggle-hide-tabs-btn"
                size="sm"
                variant={hideTabBar() ? "secondary" : "ghost"}
                onPress={() => hideTabBar.update((v) => !v)}
              >
                Hide Tabs
              </Button>
              <Text testID="fixture-last-saved" class="font-mono text-xs text-muted-foreground">
                {`saved:${lastSaved()}`}
              </Text>
              <Text testID="fixture-composer-attachments" class="font-mono text-xs text-muted-foreground">
                {composerSummary()}
              </Text>
              <Text testID="fixture-last-conflict" class="font-mono text-xs text-muted-foreground">
                {`conflict:${lastConflictAtt()}`}
              </Text>
            </View>

            {/* Main split layout: EditorPanel + GitOperationsPopover */}
            <View class="flex-1 flex-row">
              <View class="flex-1 border-r border-border">
                {() => {
                  void editorMountGen();
                  return (
                    <EditorPanel
                      hostId={c.hostId}
                      serverId={c.serverId}
                      cwd={c.cwd}
                      workspaceId={c.workspaceId}
                      initialFiles={editorMountGen() === 0 ? c.initialFiles : undefined}
                      openFilePath={requestedOpen()}
                      hideTabBar={hideTabBar()}
                      onOpenPath={unavailableOp}
                      onRevealPath={unavailableOp}
                      onFileSaved={(res) => lastSaved.set(`${res.path}@${res.revision.slice(0, 8)}`)}
                      onConflictInjected={(att) => lastConflictAtt.set(att.label)}
                      reducedMotion
                    />
                  );
                }}
              </View>
              <View class="w-80">
                <GitOperationsPopover
                  hostId={c.hostId}
                  serverId={c.serverId}
                  cwd={c.cwd}
                  workspaceId={c.workspaceId}
                  onOpenFile={(relPath) => requestedOpen.set(relPath)}
                  onConflictInjected={(att) => lastConflictAtt.set(att.label)}
                  reducedMotion
                />
              </View>
            </View>
          </View>
        );
      }}
    </View>
  );
}

mount(() => <EditorBranchFixture />);
