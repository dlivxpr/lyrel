import { mount, Scroll, signal, Storage, Text, View, type JSX } from "nsh";
import { setLocale } from "nsh/i18n";
import type {
  ProjectConfigReadResultDto,
  ProjectConfigRevisionDto,
  ProjectConfigWriteResultDto,
} from "lyrel-native";
import {
  ProjectSettingsScreen,
  type ProjectConfigClient,
} from "../../pages/settings/ProjectSettingsScreen";

export const PROJECT_SETTINGS_FIXTURE_MODE_KEY = "project-settings-fixture-mode";

function ProjectSettingsFixture(): JSX.Element {
  setLocale("en");
  const mode = signal("default");
  const ready = signal(false);
  const lastWrittenJson = signal("");
  const lastExpectedRevision = signal<string>("none");
  let writeCount = 0;

  let currentConfigJson = JSON.stringify(
    {
      worktree: {
        setup: ["npm ci"],
        teardown: ["echo clean"],
      },
      scripts: {
        build: { command: "npm run build" },
      },
    },
    null,
    2,
  );
  let currentRev: ProjectConfigRevisionDto = { mtimeMs: 1000, size: 180 };

  const client: ProjectConfigClient = {
    readProjectConfig: async (repoRoot): Promise<ProjectConfigReadResultDto> => ({
      repoRoot,
      ok: true,
      configJson: currentConfigJson,
      revision: currentRev,
      hasUncommittedWorktreeSetupChanges: false,
    }),
    writeProjectConfig: async (
      repoRoot,
      configJson,
      expectedRevision,
    ): Promise<ProjectConfigWriteResultDto> => {
      writeCount += 1;
      lastExpectedRevision.set(
        expectedRevision ? `${expectedRevision.mtimeMs}:${expectedRevision.size}` : "null",
      );
      if (mode() === "stale" && writeCount === 1) {
        return {
          repoRoot,
          ok: false,
          staleConflict: true,
          errorCode: "stale_project_config",
          currentRevision: { mtimeMs: 2000, size: 220 },
        };
      }
      currentConfigJson = configJson;
      currentRev = { mtimeMs: currentRev.mtimeMs + 100, size: configJson.length };
      lastWrittenJson.set(configJson);
      return {
        repoRoot,
        ok: true,
        staleConflict: false,
        configJson,
        revision: currentRev,
      };
    },
  };

  void Storage.getItem(PROJECT_SETTINGS_FIXTURE_MODE_KEY).then(async (val) => {
    const resolved = val || "default";
    if (resolved === "zh") {
      await setLocale("zh-CN");
    }
    mode.set(resolved);
    ready.set(true);
  });

  return (
    <Scroll class="flex-1 bg-background p-4 text-foreground">
      {() => {
        if (!ready()) return <View />;
        return (
          <View class="gap-4">
            <ProjectSettingsScreen
              hostId="host-a"
              projectId="prj_0123456789abcdef"
              onBackToProjects={() => {}}
              hostConnectedOverride
              projectOverride={{
                hostId: "host-a",
                projectId: "prj_0123456789abcdef",
                displayName: "Lyrel",
                rootPath: "/tmp/lyrel",
              }}
              configClient={client}
            />
            <Text testID="written-audit" class="text-xs text-muted-foreground">
              {`REV=${lastExpectedRevision()}|JSON=${lastWrittenJson()}`}
            </Text>
          </View>
        );
      }}
    </Scroll>
  );
}

mount(() => <ProjectSettingsFixture />);
