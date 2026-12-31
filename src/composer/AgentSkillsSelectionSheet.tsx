import { linkedSignal, signal, Text, untracked, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import {
  AdaptiveModalSheet,
  Alert,
  AlertDialog,
  Button,
  SettingsCard,
  SettingsRow,
  SettingsSection,
  SettingsSwitch,
  Switch,
} from "../ui";

export type AgentSkillSelection =
  | { readonly mode: "all" }
  | { readonly mode: "custom"; readonly skills: readonly string[] };

export interface AgentSkillsSaveResult {
  readonly confirmationRequired?: {
    readonly removals: readonly string[];
  };
}

export interface AgentSkillsSelectionSheetProps {
  /** Whether the selection sheet/dialog is visible. */
  readonly open: boolean;
  /** Available bundled skill names reported by the Host. */
  readonly available: readonly string[];
  /** Current saved selection on the Host. */
  readonly selection: AgentSkillSelection;
  /** True while save RPC is in flight. */
  readonly isSaving: boolean;
  /** Disables save while offline and shows a warning Alert. */
  readonly isOffline?: boolean;
  /** Saves the selection; may return `confirmationRequired.removals` requiring confirmation. */
  readonly onSave: (
    selection: AgentSkillSelection,
    confirmedRemovals?: readonly string[],
  ) => Promise<AgentSkillsSaveResult>;
  /** Dismisses the sheet. */
  readonly onClose: () => void;
  /** Optional stable test identifier. */
  readonly testID?: string;
}

export function isSkillSelected(draft: AgentSkillSelection, name: string): boolean {
  return draft.mode === "all" || draft.skills.includes(name);
}

/**
 * Paseo-aligned `SkillSelectionSheet` built natively with NSH `AdaptiveModalSheet`
 * and `SettingsCard` / `SettingsSection` / `Switch` / `AlertDialog`.
 *
 * Holds draft form state only; seeds from `selection` when opening without
 * clobbering in-progress edits on background refreshes.
 */
export function AgentSkillsSelectionSheet(
  props: AgentSkillsSelectionSheetProps,
): JSX.Element {
  const draft = linkedSignal<AgentSkillSelection>(() => {
    void props.open;
    return untracked(() => props.selection);
  });
  const saveError = linkedSignal<string | null>(() => {
    void props.open;
    return null;
  });

  const handleToggleAll = (nextAll: boolean) => {
    draft.set(
      nextAll
        ? { mode: "all" }
        : { mode: "custom", skills: [...props.available] },
    );
  };

  const handleToggleSkill = (name: string) => {
    draft.update((current) => {
      if (current.mode === "all") return current;
      const skills = current.skills.includes(name)
        ? current.skills.filter((skill) => skill !== name)
        : [...current.skills, name].sort();
      return { mode: "custom", skills };
    });
  };

  const handleDismiss = () => {
    if (props.isSaving) return;
    props.onClose();
  };

  const handleSave = () => {
    if (props.isOffline || props.isSaving) return;
    void (async () => {
      saveError.set(null);
      try {
        const snapshot = draft();
        const attempt = await props.onSave(snapshot);
        if (attempt.confirmationRequired) {
          const result = await AlertDialog.show({
            title: t("settings.host.skills.removeTitle"),
            description: t("settings.host.skills.removeMessage", {
              skills: attempt.confirmationRequired.removals.join(", "),
            }),
            actions: [
              { id: "cancel", label: t("common.actions.cancel"), role: "cancel" },
              {
                id: "remove",
                label: t("settings.host.skills.actions.remove"),
                role: "destructive",
              },
            ],
          });
          if (result.action !== "remove") return;
          const retry = await props.onSave(
            snapshot,
            attempt.confirmationRequired.removals,
          );
          if (retry.confirmationRequired) {
            saveError.set(t("settings.host.skills.saveFailed"));
            return;
          }
        }
        props.onClose();
      } catch {
        saveError.set(t("settings.host.skills.saveFailed"));
      }
    })();
  };

  const footer = (
    <View class="flex-1 flex-row gap-3">
      <Button
        testID="skill-selection-cancel"
        variant="secondary"
        class="flex-1"
        disabled={props.isSaving}
        onPress={handleDismiss}
      >
        {t("common.actions.cancel")}
      </Button>
      <Button
        testID="skill-selection-save"
        variant="primary"
        class="flex-1"
        disabled={Boolean(props.isOffline) || props.isSaving}
        loading={props.isSaving}
        onPress={handleSave}
      >
        {() =>
          props.isSaving
            ? t("settings.host.skills.actions.saving")
            : t("settings.host.skills.actions.save")
        }
      </Button>
    </View>
  );

  return (
    <AdaptiveModalSheet
      testID={props.testID ?? "skill-selection-sheet"}
      open={props.open}
      title={t("settings.host.skills.choose")}
      height={460}
      footer={footer}
      onOpenChange={({ open }) => {
        if (!open) handleDismiss();
      }}
    >
      <View class="gap-4">
        {() =>
          props.isOffline ? (
            <Alert
              testID="skill-selection-offline-alert"
              density="sm"
              variant="warning"
              title={t("workspace.terminal.hostDisconnected")}
            />
          ) : null
        }

        <SettingsCard testID="skill-selection-all-card">
          {() => (
            <SettingsSwitch
              testID="skill-selection-all"
              label={t("settings.host.skills.chooseAll")}
              hint={t("settings.host.skills.chooseAllHint")}
              checked={draft().mode === "all"}
              disabled={props.isSaving}
              accessibilityLabel={t("settings.host.skills.chooseAll")}
              onChange={({ checked }) => handleToggleAll(checked)}
            />
          )}
        </SettingsCard>

        <SettingsSection title={t("settings.host.skills.chooseList")}>
          <SettingsCard testID="skill-selection-list-card">
            {() => {
              const current = draft();
              const allSkills = current.mode === "all";
              if (props.available.length === 0) {
                return (
                  <SettingsRow
                    testID="skill-selection-empty"
                    hint={t("settings.host.skills.chooseEmpty")}
                  />
                );
              }
              return (
                <>
                  {props.available.map((name) => (
                    <SettingsRow
                      testID={`skill-selection-row-${name}`}
                      label={name}
                      controlLayout="intrinsic"
                      control={
                        <Switch
                          testID={`skill-selection-switch-${name}`}
                          checked={isSkillSelected(current, name)}
                          disabled={allSkills || props.isSaving}
                          accessibilityLabel={name}
                          onChange={() => handleToggleSkill(name)}
                        />
                      }
                    />
                  ))}
                </>
              );
            }}
          </SettingsCard>
        </SettingsSection>

        {() =>
          saveError() ? (
            <Text role="alert" testID="skill-selection-error" class="text-xs text-status-danger">
              {saveError()}
            </Text>
          ) : null
        }
      </View>
    </AdaptiveModalSheet>
  );
}
