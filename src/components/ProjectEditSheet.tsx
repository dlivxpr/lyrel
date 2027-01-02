import { colorScheme, signal, Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import type { HostApi } from "lyrel-native";
import {
  AdaptiveModalSheet,
  Alert,
  Button,
  Field,
  Icon,
  Input,
} from "../ui";
import {
  IDENTITY_COLORS,
  identityColor,
  identityColorLabel,
  identityForeground,
  identityTint,
  type IdentityColorId,
} from "../ui/identity-colors";

export interface ProjectEditSheetProps {
  readonly open: boolean;
  readonly projectId: string;
  readonly initialName: string;
  readonly initialColor?: IdentityColorId;
  readonly getApi: () => HostApi | null;
  readonly onOpenChange: (open: boolean) => void;
  readonly onSaved?: (project: { customName: string | null; identityColor: IdentityColorId }) => void;
}

export function projectInitials(name: string): string {
  const words = name.trim().split(/\s+/).filter(Boolean);
  if (words.length === 0) return "?";
  if (words.length === 1) return words[0].slice(0, 2).toUpperCase();
  return `${words[0][0]}${words[words.length - 1][0]}`.toUpperCase();
}

/** Rename a Project and choose its existing identity color in one adaptive surface. */
export function ProjectEditSheet(props: ProjectEditSheetProps): JSX.Element {
  const name = signal(props.initialName);
  const color = signal<IdentityColorId>(props.initialColor ?? "violet");
  const saving = signal(false);
  const error = signal<string | null>(null);

  const isDirty = () =>
    name().trim() !== props.initialName.trim() || color() !== (props.initialColor ?? "violet");

  const save = async () => {
    if (saving()) return;
    const api = props.getApi();
    if (!api) {
      error.set(t("composerControls.projectEditOffline"));
      return;
    }
    saving.set(true);
    error.set(null);
    try {
      const customName = name().trim() || null;
      await api.renameProject(props.projectId, customName);
      props.onSaved?.({ customName, identityColor: color() });
      props.onOpenChange(false);
    } catch (err) {
      error.set(String(err));
    } finally {
      api.dispose();
      saving.set(false);
    }
  };

  return (
    <AdaptiveModalSheet
      testID="project-edit-sheet"
      open={props.open}
      title={t("composerControls.projectEditTitle")}
      description={t("composerControls.projectEditDescription")}
      maxWidth={440}
      onOpenChange={({ open }) => {
        if (!saving()) props.onOpenChange(open);
      }}
      footer={
        <View class="flex-row justify-end gap-2">
          <Button
            testID="project-edit-cancel"
            variant="secondary"
            size="sm"
            disabled={saving()}
            onPress={() => props.onOpenChange(false)}
          >
            {t("composerControls.projectEditCancel")}
          </Button>
          <Button
            testID="project-edit-save"
            variant="primary"
            size="sm"
            disabled={!isDirty() || saving()}
            loading={saving()}
            onPress={() => void save()}
          >
            {t("composerControls.projectEditSave")}
          </Button>
        </View>
      }
    >
      <View class="gap-4">
        <View class="flex-row items-center gap-3">
          <View
            class="size-10 shrink-0 items-center justify-center rounded-lg"
            style={{ backgroundColor: identityTint(color(), colorScheme()) }}
          >
            <Text
              class="text-base font-medium"
              style={{ color: identityForeground(color(), colorScheme()) }}
            >
              {projectInitials(name() || props.initialName).slice(0, 1)}
            </Text>
          </View>
          <View class="min-w-0 flex-1">
            <Field label={t("composerControls.projectEditNameLabel")}>
              <Input
                testID="project-edit-name"
                autoFocus
                size="sm"
                value={name()}
                readonly={saving()}
                accessibilityLabel={t("composerControls.projectEditNameLabel")}
                onChange={({ value }) => name.set(value)}
                onSubmit={() => {
                  if (isDirty()) void save();
                }}
              />
            </Field>
          </View>
        </View>

        <Field label={t("composerControls.projectEditColorLabel")}>
          <View
            testID="project-edit-color-group"
            role="radiogroup"
            accessibilityLabel={t("composerControls.projectEditColorLabel")}
            class="flex-row flex-wrap items-center gap-1.5"
          >
            {IDENTITY_COLORS.map((entry) => {
              const selected = () => color() === entry.id;
              return (
                <View
                  testID={`project-edit-color-${entry.id}`}
                  role="radio"
                  focusable
                  accessibilityState={{ checked: selected() }}
                  accessibilityLabel={t("composerControls.projectEditColorOption", {
                    color: identityColorLabel(entry.id),
                  })}
                  onPress={() => color.set(entry.id)}
                  class={`size-7 items-center justify-center rounded-full border-2 ${
                    selected() ? "border-ring" : "border-transparent"
                  }`}
                >
                  <View
                    class="size-5 items-center justify-center rounded-full"
                    style={{ backgroundColor: identityColor(entry.id) }}
                  >
                    {selected() ? (
                      <Icon name="check" size="xs" tone="primary-foreground" />
                    ) : null}
                  </View>
                </View>
              );
            })}
          </View>
        </Field>

        {() =>
          error() ? (
            <Alert testID="project-edit-error" variant="error" density="xs" description={error()!} />
          ) : null
        }
      </View>
    </AdaptiveModalSheet>
  );
}
