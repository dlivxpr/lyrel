import { Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import { Switch } from "../../ui";

export interface OrchestrationSettings {
  tools: boolean;
  skills: boolean;
  cli: boolean;
}

export interface OrchestrationStepProps {
  readonly baseId: string;
  readonly orchestration: () => OrchestrationSettings;
  readonly onToggle: (key: keyof OrchestrationSettings, checked: boolean) => void;
}

export function OrchestrationStep(props: OrchestrationStepProps): JSX.Element {
  return (
    <View testID={`${props.baseId}-step-orchestration`} class="gap-3">
      <Text role="header" class="text-sm font-semibold text-foreground">
        {t("onboarding.steps.orchestration.title")}
      </Text>
      <Text class="text-xs text-muted-foreground">
        {t("onboarding.steps.orchestration.desc")}
      </Text>
      <View class="gap-2">
        {(["tools", "skills", "cli"] as const).map((key) => {
          const label =
            key === "tools"
              ? t("onboarding.steps.orchestration.tools")
              : key === "skills"
                ? t("onboarding.steps.orchestration.skills")
                : t("onboarding.steps.orchestration.cli");
          return (
            <View class="flex-row items-center justify-between gap-3 rounded-md border border-border p-2.5">
              <Text class="min-w-0 flex-1 text-xs text-foreground">{label}</Text>
              <Switch
                testID={`${props.baseId}-orchestration-${key}-switch`}
                checked={props.orchestration()[key]}
                accessibilityLabel={label}
                onChange={({ checked }) => props.onToggle(key, checked)}
              />
            </View>
          );
        })}
      </View>
    </View>
  );
}
