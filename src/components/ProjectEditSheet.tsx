import { signal, Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import type { HostApi } from "lyrel-native";
import { AdaptiveModalSheet, Button, Field, Input, Radio, RadioGroup } from "../ui";
import {
  IDENTITY_COLORS,
  identityColor,
  identityColorLabel,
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

  const save = async () => {
    if (saving()) return;
    const api = props.getApi();
    if (!api) {
      error.set(t("composerDeep.projectEditOffline"));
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
      title={t("composerDeep.projectEditTitle")}
      description={t("composerDeep.projectEditDescription")}
      maxWidth={440}
      onOpenChange={({ open }) => props.onOpenChange(open)}
      footer={
        <View class="flex-row justify-end gap-2">
          <Button
            testID="project-edit-cancel"
            variant="outline"
            size="sm"
            onPress={() => props.onOpenChange(false)}
          >
            {t("composerDeep.projectEditCancel")}
          </Button>
          <Button
            testID="project-edit-save"
            variant="primary"
            size="sm"
            disabled={saving()}
            loading={saving()}
            onPress={() => void save()}
          >
            {t("composerDeep.projectEditSave")}
          </Button>
        </View>
      }
    >
      <View class="gap-4">
        <Field label={t("composerDeep.projectEditNameLabel")}>
          <Input
            testID="project-edit-name"
            size="sm"
            value={name()}
            accessibilityLabel={t("composerDeep.projectEditNameLabel")}
            onChange={({ value }) => name.set(value)}
          />
        </Field>
        <Field label={t("composerDeep.projectEditColorLabel")}>
          <RadioGroup
            testID="project-edit-color-group"
            axis="horizontal"
            value={color()}
            accessibilityLabel={t("composerDeep.projectEditColorLabel")}
            onChange={({ value }) => color.set(value as IdentityColorId)}
            class="flex-row flex-wrap gap-2"
          >
            {IDENTITY_COLORS.map((entry) => (
              <Radio
                testID={`project-edit-color-${entry.id}`}
                value={entry.id}
                accessibilityLabel={t("composerDeep.projectEditColorOption", { color: identityColorLabel(entry.id) })}
                class="size-8 items-center justify-center rounded-full"
              >
                <View
                  class="size-6 items-center justify-center rounded-full"
                  style={{ backgroundColor: identityColor(entry.id) }}
                >
                  <Text class="text-xs font-semibold text-primary-foreground">
                    {projectInitials(name()).slice(0, 1)}
                  </Text>
                </View>
              </Radio>
            ))}
          </RadioGroup>
        </Field>
        {() =>
          error() ? (
            <Text testID="project-edit-error" class="text-xs text-destructive">
              {error()}
            </Text>
          ) : null
        }
      </View>
    </AdaptiveModalSheet>
  );
}
