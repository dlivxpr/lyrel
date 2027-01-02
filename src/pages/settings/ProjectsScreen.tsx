import { Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import {
  directoryLoading,
  projectsMirror,
  type DirectoryProjectView,
} from "../../store/workspace_catalog_store";
import {
  deriveIdentityColorId,
  identityColor,
  SettingsCard,
  SettingsItemRow,
  Spinner,
} from "../../ui";

export interface ProjectsScreenProps {
  readonly hostId: string | null;
  readonly selectedProjectId: string | null;
  readonly onOpenProject: (projectId: string) => void;
}

function ProjectInitialBadge(props: { readonly project: DirectoryProjectView }): JSX.Element {
  const name = () => (props.project.customName ?? props.project.displayName).trim();
  const initial = () => name().charAt(0).toUpperCase() || "?";
  const colorId = () => deriveIdentityColorId(props.project.projectId || name());
  return (
    <View
      class="size-5 shrink-0 items-center justify-center rounded-md"
      style={{ backgroundColor: identityColor(colorId()) }}
    >
      <Text class="text-[11px] font-semibold text-white">{initial()}</Text>
    </View>
  );
}

/**
 * Host Settings -> Projects master list (`paseo/packages/app/src/screens/projects-screen.tsx`).
 * Renders inside `SettingsListAndItem` (3-column `triple` at `>= 1280pt`).
 */
export function ProjectsScreen(props: ProjectsScreenProps): JSX.Element {
  return (
    <View testID="projects-list" class="gap-3">
      {() => {
        const list = props.hostId
          ? projectsMirror().filter((p) => p.hostId === props.hostId)
          : [];
        if (directoryLoading() && list.length === 0) {
          return (
            <View class="items-center justify-center p-6">
              <Spinner size="md" accessibilityLabel={t("ui.loading")} />
            </View>
          );
        }
        if (list.length === 0) {
          return (
            <SettingsCard>
              <View class="items-center justify-center p-6">
                <Text class="text-sm text-muted-foreground">
                  {t("shell.sidebar.noProject")}
                </Text>
              </View>
            </SettingsCard>
          );
        }
        return (
          <SettingsCard>
            {list.map((project) => {
              const name = project.customName ?? project.displayName;
              const selected = () => props.selectedProjectId === project.projectId;
              return (
                <SettingsItemRow
                  testID={`project-row-${project.projectId}`}
                  label={name}
                  selected={selected()}
                  leading={<ProjectInitialBadge project={project} />}
                  onPress={() => props.onOpenProject(project.projectId)}
                />
              );
            })}
          </SettingsCard>
        );
      }}
    </View>
  );
}
