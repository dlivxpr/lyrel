import { Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import { Surface } from "../../ui";

export interface MobileStepProps {
  readonly baseId: string;
}

export function MobileStep(props: MobileStepProps): JSX.Element {
  return (
    <View testID={`${props.baseId}-step-mobile`} class="gap-3">
      <Text role="header" class="text-sm font-semibold text-foreground">
        {t("onboarding.steps.mobile.title")}
      </Text>
      <Text class="text-xs text-muted-foreground">
        {t("onboarding.steps.mobile.desc")}
      </Text>
      <Surface variant="muted" class="gap-2 border border-border p-3">
        <Text class="text-xs text-foreground">
          {t("onboarding.steps.mobile.download")}
        </Text>
        <Text class="text-xs text-muted-foreground">
          {t("onboarding.steps.mobile.pairingHint")}
        </Text>
      </Surface>
    </View>
  );
}
