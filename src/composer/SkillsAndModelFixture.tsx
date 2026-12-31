import { mount, signal, Storage, Text, View, type JSX } from "nsh";
import { Window } from "nsh/desktop";
import { setLocale } from "nsh/i18n";
import { Button } from "../ui";
import { AgentControls } from "./AgentControls";
import {
  AgentSkillsSelectionSheet,
  type AgentSkillSelection,
} from "./AgentSkillsSelectionSheet";
import { CombinedModelSelector } from "./CombinedModelSelector";
import type { ComposerResponseDensity } from "./composer_density";
import type { DraftOptionSelection, ProviderCatalogSnapshot } from "./draft_options";

export const SKILLS_MODEL_FIXTURE_KEY = "lyrel.fixture.skills_model";

export interface SkillsModelFixtureConfig {
  readonly compact?: boolean;
  readonly density?: ComposerResponseDensity;
  readonly alignBottom?: boolean;
  readonly offlineSkills?: boolean;
  readonly requireRemovalConfirmation?: boolean;
  readonly initialProvider?: string;
  readonly initialModel?: string | null;
  readonly initialMode?: string | null;
  readonly initialThinking?: string | null;
}

const SAMPLE_CATALOGS: readonly ProviderCatalogSnapshot[] = [
  {
    provider: "mock",
    displayName: "Mock",
    available: true,
    models: [
      {
        id: "e2e-fast-stream",
        provider: "mock",
        label: "Ten second stream",
        isSelectable: true,
        isDefault: true,
        thinkingOptions: [],
      },
    ],
    modes: [],
    capabilities: {
      supportsStreaming: true,
      supportsReasoningStream: false,
      supportsToolInvocations: true,
      supportsRewindConversation: false,
      supportsSteer: true,
    },
    slashCommands: [],
    controls: [],
  },
  {
    provider: "claude",
    displayName: "Claude",
    available: true,
    models: [
      {
        id: "claude-sonnet-4",
        provider: "claude",
        label: "Claude Sonnet 4",
        isSelectable: true,
        isDefault: true,
        defaultThinkingOptionId: "medium",
        thinkingOptions: [
          { id: "off", label: "Off", isDefault: false },
          { id: "medium", label: "Medium", isDefault: true },
          { id: "high", label: "High", isDefault: false },
        ],
      },
      {
        id: "claude-opus-4",
        provider: "claude",
        label: "Claude Opus 4",
        isSelectable: true,
        thinkingOptions: [],
      },
      {
        id: "kimi-for-coding-highspeed",
        provider: "claude",
        label: "Kimi For Coding HighSpeed",
        isSelectable: true,
        thinkingOptions: [],
      },
    ],
    modes: [
      { id: "default", label: "Default" },
      { id: "plan", label: "Plan" },
    ],
    capabilities: {
      supportsStreaming: true,
      supportsReasoningStream: true,
      supportsToolInvocations: true,
      supportsRewindConversation: true,
      supportsSteer: true,
    },
    slashCommands: [],
    controls: [],
  },
  {
    provider: "codex",
    displayName: "Codex",
    available: false,
    status: "error",
    error: "API key missing",
    models: [],
    modes: [],
    capabilities: {
      supportsStreaming: true,
      supportsReasoningStream: false,
      supportsToolInvocations: true,
      supportsRewindConversation: false,
      supportsSteer: false,
    },
    slashCommands: [],
    controls: [],
  },
  {
    provider: "opencode",
    displayName: "OpenCode",
    available: true,
    models: [
      {
        id: "oc-fast",
        provider: "opencode",
        label: "OpenCode Fast",
        isSelectable: true,
        thinkingOptions: [],
      },
    ],
    modes: [],
    capabilities: {
      supportsStreaming: true,
      supportsReasoningStream: false,
      supportsToolInvocations: true,
      supportsRewindConversation: false,
      supportsSteer: false,
    },
    slashCommands: [],
    controls: [],
  },
  {
    provider: "omp",
    displayName: "OMP",
    available: true,
    models: [
      {
        id: "kimi-code/k3.1-pro",
        provider: "omp",
        label: "K3.1 Pro",
        isSelectable: true,
        isDefault: true,
        defaultThinkingOptionId: "high",
        thinkingOptions: [
          { id: "auto", label: "Auto", isDefault: false },
          { id: "low", label: "Low", isDefault: false },
          { id: "high", label: "High", isDefault: true },
          { id: "max", label: "Max", isDefault: false },
        ],
      },
    ],
    modes: [
      { id: "full", label: "Full Access" },
      { id: "write", label: "Write Approval" },
      { id: "ask", label: "Always Ask" },
    ],
    capabilities: {
      supportsStreaming: true,
      supportsReasoningStream: true,
      supportsToolInvocations: true,
      supportsRewindConversation: true,
      supportsSteer: true,
    },
    slashCommands: [],
    controls: [
      {
        key: "fast_mode",
        label: "Fast",
        kind: "boolean",
        defaultValue: false,
        icon: "zap",
        desktopTrigger: "icon",
      },
    ],
  },
];

function FixtureRoot(): JSX.Element {
  const ready = signal(false);
  const config = signal<SkillsModelFixtureConfig>({});
  const sheetOpen = signal(false);
  const savedLog = signal("");
  const currentSelection = signal<DraftOptionSelection>({
    provider: "claude",
    model: "claude-sonnet-4",
    mode: "default",
    thinking: "medium",
    options: {},
  });
  const skillsSelection = signal<AgentSkillSelection>({ mode: "all" });

  void (async () => {
    await setLocale("en");
    const raw = await Storage.getItem(SKILLS_MODEL_FIXTURE_KEY);
    if (raw) {
      try {
        const parsed = JSON.parse(raw) as SkillsModelFixtureConfig;
        config.set(parsed);
        if (parsed.initialProvider) {
          currentSelection.set({
            provider: parsed.initialProvider,
            model: parsed.initialModel ?? null,
            mode: parsed.initialMode ?? null,
            thinking: parsed.initialThinking ?? null,
            options: {},
          });
        }
      } catch {
        // ignore invalid fixture json
      }
    }
    ready.set(true);
  })();

  return (
    <View testID="skills-model-fixture" class="flex-1 gap-4 bg-background p-4 text-foreground">
      {() => {
        if (!ready()) return null;
        const cfg = config();
        return (
          <View class={cfg.alignBottom ? "flex-1 justify-between gap-4" : "gap-4"}>
            <View class="gap-4">
            <View class="flex-row flex-wrap items-center gap-2">
              <Button
                testID="open-skills-sheet-btn"
                variant="outline"
                size="sm"
                onPress={() => sheetOpen.set(true)}
              >
                Open skills
              </Button>
              <Text testID="selected-model-readout" class="font-mono text-xs text-foreground">
                {`${currentSelection().provider}:${currentSelection().model ?? ""}:mode=${currentSelection().mode ?? ""}:thinking=${currentSelection().thinking ?? ""}:fast=${String(Boolean(currentSelection().options.fast_mode))}`}
              </Text>
              <Text testID="saved-skills-readout" class="font-mono text-xs text-muted-foreground">
                {savedLog()}
              </Text>
            </View>

            <CombinedModelSelector
              testID="fixture-combined-model-selector"
              catalogs={SAMPLE_CATALOGS}
              selection={currentSelection()}
              onChangeSelection={(next) => currentSelection.set(next)}
            />
            </View>

            <AgentControls
              catalogs={SAMPLE_CATALOGS}
              selection={currentSelection()}
              paseoCompact
              density={cfg.density ?? "full"}
              onChangeSelection={(next) => currentSelection.set(next)}
            />

            <AgentSkillsSelectionSheet
              open={sheetOpen()}
              available={["git-review", "test-runner", "lint-fix"]}
              selection={skillsSelection()}
              isSaving={false}
              isOffline={Boolean(cfg.offlineSkills)}
              onClose={() => sheetOpen.set(false)}
              onSave={async (next, confirmedRemovals) => {
                if (
                  cfg.requireRemovalConfirmation &&
                  !confirmedRemovals &&
                  next.mode === "custom"
                ) {
                  return {
                    confirmationRequired: {
                      removals: ["lint-fix"],
                    },
                  };
                }
                skillsSelection.set(next);
                savedLog.set(
                  `${next.mode}:${next.mode === "custom" ? next.skills.join(",") : "all"}:confirmed=${(confirmedRemovals ?? []).join(",")}`,
                );
                return {};
              }}
            />
          </View>
        );
      }}
    </View>
  );
}

mount(() => (
  <Window id="main" title="Skills & Model Fixture">
    <FixtureRoot />
  </Window>
));
