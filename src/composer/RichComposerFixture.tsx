import { effect, mount, signal, Storage, Text, View, type JSX } from "nsh";
import { HostRuntime, type HostApi } from "lyrel-native";
import { Badge, Button, type RichEditorRef } from "../ui";
import { AgentControls } from "./AgentControls";
import {
  parseProviderSnapshots,
  type DraftOptionSelection,
  type ProviderCatalogSnapshot,
} from "./draft_options";
import { AddProjectDialog } from "../projects/AddProjectDialog";
import {
  NewWorkspaceDialog,
  type ProjectOptionItem,
} from "../workspace/NewWorkspaceDialog";
import { RichComposer, type RichComposerHandle } from "./RichComposer";

export const COMPOSER_FIXTURE_KEY = "lyrel.fixture.composer";

export interface RichComposerFixtureConfig {
  mode: "composer-live" | "dialogs-live" | "controls-provider-switch";
  hostId?: string;
  workspaceId?: string;
  agentId?: string;
  agentIdB?: string;
  cwd?: string;
  forceDesktop?: boolean;
  snapshotPayload?: unknown;
}

const VALID_PNG_BYTES = new Uint8Array([
  137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 1, 0, 0, 0,
  1, 8, 6, 0, 0, 0, 31, 21, 196, 137, 0, 0, 0, 11, 73, 68, 65, 84, 120, 156, 99, 248,
  207, 192, 0, 0, 3, 1, 1, 0, 24, 221, 141, 176, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66,
  96, 130,
]);

const LONG_PASTE_SAMPLE = Array.from(
  { length: 30 },
  (_, i) => `log line ${i + 1}: diagnostic output payload`,
).join("\n");

/**
 * Dedicated E2E fixture for `RichComposer`, `@`/`/` suggestions, draft switching
 * + idempotency key reuse/rotate, long-paste folding, binary upload, `AgentControls`
 * provider reset, `AgentProfile` CRUD & one-shot unbind, and Add Project / New
 * Workspace Isolation dialogs.
 */
export function RichComposerFixture(): JSX.Element {
  const config = signal<RichComposerFixtureConfig | null>(null);
  const activeAgentId = signal("agent_a");
  const failNextSend = signal(false);
  const sentLog = signal<Array<{ text: string; key: string; attachments: number }>>([]);
  const projects = signal<ProjectOptionItem[]>([]);
  const addProjectOpen = signal(false);
  const newWorkspaceOpen = signal(false);
  const controlsCatalogs = signal<ProviderCatalogSnapshot[]>([]);
  const controlsSelection = signal<DraftOptionSelection>({
    provider: "mock",
    model: "five-minute-stream",
    mode: "load-test",
    thinking: "high",
    options: { mockOnlyFlag: true },
  });
  const controlsNotice = signal<string | null>(null);

  let hostApi: HostApi | null = null;
  let editorRef: RichEditorRef | null = null;
  let composerHandle: RichComposerHandle | null = null;

  const ensureApi = (): HostApi | null => {
    const cfg = config();
    if (!cfg?.hostId) return null;
    if (!hostApi) {
      try {
        hostApi = HostRuntime.getApi(cfg.hostId);
      } catch {
        hostApi = null;
      }
    }
    return hostApi;
  };

  effect(() => {
    void (async () => {
      try {
        const raw = await Storage.getItem(COMPOSER_FIXTURE_KEY);
        if (raw) {
          const parsed = JSON.parse(raw) as RichComposerFixtureConfig;
          if (parsed.agentId) activeAgentId.set(parsed.agentId);
          if (parsed.snapshotPayload) {
            controlsCatalogs.set(parseProviderSnapshots(parsed.snapshotPayload));
          }
          config.set(parsed);
          return;
        }
      } catch {
        // Fallback below.
      }
      config.set({ mode: "controls-provider-switch" });
    })();
  });

  return (
    <View testID="composer-fixture-root" class="flex-1 bg-background p-3 text-foreground">
      {() => {
        const cfg = config();
        if (!cfg) {
          return <Text class="text-xs text-muted-foreground">Loading fixture…</Text>;
        }

        if (cfg.mode === "controls-provider-switch") {
          return (
            <View class="gap-3 p-2">
              <Text role="header" class="text-sm font-semibold text-foreground">
                Controls & Profiles Fixture
              </Text>
              <AgentControls
                catalogs={controlsCatalogs()}
                selection={controlsSelection()}
                onChangeSelection={(next) => controlsSelection.set(next)}
                onNotice={(msg) => controlsNotice.set(msg)}
              />
              <View class="flex-row flex-wrap gap-2">
                <Badge testID="fixture-sel-provider" variant="outline" size="sm">
                  {`provider:${controlsSelection().provider}`}
                </Badge>
                <Badge testID="fixture-sel-model" variant="outline" size="sm">
                  {`model:${controlsSelection().model ?? "none"}`}
                </Badge>
                <Badge testID="fixture-sel-mode" variant="outline" size="sm">
                  {`mode:${controlsSelection().mode ?? "none"}`}
                </Badge>
                <Badge testID="fixture-sel-thinking" variant="outline" size="sm">
                  {`thinking:${controlsSelection().thinking ?? "none"}`}
                </Badge>
                <Badge testID="fixture-sel-options" variant="outline" size="sm">
                  {`options:${JSON.stringify(controlsSelection().options)}`}
                </Badge>
              </View>
              {() =>
                controlsNotice() ? (
                  <Text testID="fixture-controls-notice" class="text-xs text-primary">
                    {controlsNotice()}
                  </Text>
                ) : null
              }
            </View>
          );
        }

        if (cfg.mode === "dialogs-live") {
          return (
            <View class="gap-3 p-2">
              <Text role="header" class="text-sm font-semibold text-foreground">
                Project & Workspace Creation Fixture
              </Text>
              <View class="flex-row gap-2">
                <Button
                  testID="fixture-open-add-project"
                  variant="primary"
                  size="sm"
                  onPress={() => addProjectOpen.set(true)}
                >
                  Open Add Project
                </Button>
                <Button
                  testID="fixture-open-new-workspace"
                  variant="outline"
                  size="sm"
                  onPress={() => newWorkspaceOpen.set(true)}
                >
                  Open New Workspace
                </Button>
              </View>
              <Text testID="fixture-projects-count" class="text-xs text-muted-foreground">
                {`Projects: ${projects().length}`}
              </Text>

              <AddProjectDialog
                open={addProjectOpen()}
                getApi={ensureApi}
                defaultBrowseRoot={cfg.cwd}
                onOpenChange={(open) => addProjectOpen.set(open)}
                onProjectAdded={(res) => {
                  if (res.projectId) {
                    projects.update((prev) => [
                      ...prev,
                      {
                        projectId: res.projectId!,
                        displayName: res.displayName ?? res.cwd,
                        rootPath: res.cwd,
                      },
                    ]);
                  }
                }}
              />

              <NewWorkspaceDialog
                open={newWorkspaceOpen()}
                projects={projects()}
                getApi={ensureApi}
                onOpenChange={(open) => newWorkspaceOpen.set(open)}
                onRequestAddProject={() => addProjectOpen.set(true)}
              />
            </View>
          );
        }

        // mode === "composer-live"
        return (
          <View class="min-h-0 flex-1 justify-end gap-2">
            <View class="flex-row flex-wrap items-center gap-1.5 border-b border-border pb-2">
              <Button
                testID="fixture-switch-agent-a"
                variant={activeAgentId() === (cfg.agentId ?? "agent_a") ? "primary" : "outline"}
                size="sm"
                onPress={() => activeAgentId.set(cfg.agentId ?? "agent_a")}
              >
                Tab A
              </Button>
              <Button
                testID="fixture-switch-agent-b"
                variant={activeAgentId() === (cfg.agentIdB ?? "agent_b") ? "primary" : "outline"}
                size="sm"
                onPress={() => activeAgentId.set(cfg.agentIdB ?? "agent_b")}
              >
                Tab B
              </Button>
              <Button
                testID="fixture-type-at"
                variant="ghost"
                size="sm"
                onPress={() => {
                  editorRef?.focus();
                  editorRef?.insertText("@");
                }}
              >
                Type @
              </Button>
              <Button
                testID="fixture-type-slash"
                variant="ghost"
                size="sm"
                onPress={() => {
                  editorRef?.focus();
                  editorRef?.insertText("/");
                }}
              >
                Type /
              </Button>
              <Button
                testID="fixture-clear-editor"
                variant="ghost"
                size="sm"
                onPress={() => {
                  void editorRef?.setDocJson({
                    type: "doc",
                    content: [{ type: "paragraph" }],
                  });
                }}
              >
                Reset Input
              </Button>
              <Button
                testID="fixture-type-draft-a"
                variant="ghost"
                size="sm"
                onPress={() => {
                  editorRef?.focus();
                  editorRef?.insertText("Saved draft for A");
                }}
              >
                Insert Draft A
              </Button>
              <Button
                testID="fixture-paste-long"
                variant="ghost"
                size="sm"
                onPress={() => {
                  composerHandle?.pasteText(LONG_PASTE_SAMPLE);
                }}
              >
                Paste 30 Lines
              </Button>
              <Button
                testID="fixture-upload-png"
                variant="ghost"
                size="sm"
                onPress={() => {
                  void composerHandle?.attachFile({
                    name: "pixel.png",
                    mimeType: "image/png",
                    bytes: VALID_PNG_BYTES,
                  });
                }}
              >
                Upload PNG
              </Button>
              <Button
                testID="fixture-upload-svg-bad"
                variant="ghost"
                size="sm"
                onPress={() => {
                  void composerHandle?.attachFile({
                    name: "bad.svg",
                    mimeType: "image/svg+xml",
                    bytes: new Uint8Array([60, 115, 118, 103, 62]),
                  });
                }}
              >
                Upload SVG
              </Button>
              <Button
                testID="fixture-add-fork-history"
                variant="ghost"
                size="sm"
                onPress={() => {
                  composerHandle?.addForkHistory({
                    sourceAgentId: cfg.agentId ?? "agent_a",
                    messageCount: 8,
                    summary: "Forked context summary from earlier turn",
                  });
                }}
              >
                Add Fork History
              </Button>
              <Button
                testID="fixture-arm-fail"
                variant={failNextSend() ? "destructive" : "outline"}
                size="sm"
                onPress={() => failNextSend.update((v) => !v)}
              >
                {failNextSend() ? "Fail Armed" : "Arm Send Fail"}
              </Button>
            </View>

            <View class="gap-0.5 px-1">
              <Text testID="fixture-active-agent" class="text-xs text-muted-foreground">
                {`Active: ${activeAgentId()}`}
              </Text>
              <Text testID="fixture-sent-log" class="font-mono text-xs text-foreground">
                {JSON.stringify(sentLog())}
              </Text>
            </View>

            <RichComposer
              workspaceId={cfg.workspaceId ?? "ws_e2e"}
              agentId={activeAgentId()}
              cwd={cfg.cwd}
              getApi={ensureApi}
              initialProvider="mock"
              connected
              isRunning={false}
              forceDesktop={cfg.forceDesktop}
              editorRef={(ref) => {
                editorRef = ref;
              }}
              composerHandle={(h) => {
                composerHandle = h;
              }}
              onSend={async (text, clientMessageId, attachments) => {
                if (failNextSend()) {
                  failNextSend.set(false);
                  throw new Error("Simulated disconnect");
                }
                const api = ensureApi();
                if (!api) throw new Error("Missing API");
                const resp = await api.sendPrompt(activeAgentId(), {
                  text,
                  clientMessageId,
                  attachments,
                });
                sentLog.update((prev) => [
                  ...prev,
                  { text, key: clientMessageId, attachments: attachments.length },
                ]);
                return resp;
              }}
            />
          </View>
        );
      }}
    </View>
  );
}

mount(() => <RichComposerFixture />);
