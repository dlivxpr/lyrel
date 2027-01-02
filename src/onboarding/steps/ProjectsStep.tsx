import { Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import { projectsMirror } from "../../store/workspace_catalog_store";
import { Button, Icon, Surface } from "../../ui";

export interface ProjectsStepProps {
  readonly baseId: string;
  readonly onAddProject?: () => void;
}

export function ProjectsStep(props: ProjectsStepProps): JSX.Element {
  return (
    <View testID={`${props.baseId}-step-projects`} class="gap-3">
      <View class="gap-1">
        <Text role="header" class="text-xl font-medium text-foreground">
          {t("onboarding.setup.steps.projects.title")}
        </Text>
        <Text class="text-sm text-muted-foreground">
          {t("onboarding.setup.steps.projects.description")}
        </Text>
      </View>
      {props.onAddProject ? (
        <Button
          testID={`${props.baseId}-projects-add-btn`}
          variant="outline"
          size="sm"
          class="self-start rounded-full"
          onPress={props.onAddProject}
        >
          <View class="flex-row items-center gap-1.5">
            <Icon name="plus" size="xs" tone="foreground" />
            <Text class="text-xs font-medium text-foreground">
              {t("onboarding.setup.steps.projects.addProject")}
            </Text>
          </View>
        </Button>
      ) : null}
      {projectsMirror().map((project) => (
        <View class="gap-0.5 border-b border-border py-2">
          <Text class="text-xs font-semibold text-foreground">
            {project.customName ?? project.displayName}
          </Text>
          <Text class="text-xs text-muted-foreground">{project.rootPath}</Text>
        </View>
      ))}
      <Surface
        testID={`${props.baseId}-projects-history-slot`}
        variant="muted"
        class="gap-1 border border-border p-3"
      >
        <Text class="text-xs font-semibold text-foreground">
          {t("onboarding.steps.projects.historyTitle")}
        </Text>
        <Text class="text-xs text-muted-foreground">
          {t("onboarding.steps.projects.historyEmpty")}
        </Text>
      </Surface>
    </View>
  );
}
