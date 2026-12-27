import { platform, Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import { InputAccessoryView } from "nsh/mobile";
import { Button, currentDensity } from "../ui";

/** Stable `nativeID` binding mobile inputs to the iOS keyboard accessory bar. */
export const MOBILE_INPUT_ACCESSORY_ID = "lyrel-mobile-input-accessory";

export interface MobileInputAccessoryProps {
  /** Invoked when user presses the `@` file-mention quick button. */
  onInsertAt?: () => void;
  /** Invoked when user presses the `/` command quick button. */
  onInsertSlash?: () => void;
  /** Invoked when user presses Done to dismiss focus/keyboard. */
  onDismiss?: () => void;
}

/**
 * iOS keyboard `InputAccessoryView` bar attached via `iosInputAccessoryViewID`.
 * Renders nothing on Android, Desktop, or Web (`platform.os !== "ios"`).
 */
export function MobileInputAccessory(props: MobileInputAccessoryProps): JSX.Element | null {
  if (platform.os !== "ios") return null;

  const minTarget = () => currentDensity().minTouchTarget;

  return (
    <InputAccessoryView
      nativeID={MOBILE_INPUT_ACCESSORY_ID}
      class="border-t border-border bg-card px-2 py-1"
    >
      <View
        testID="mobile-input-accessory"
        accessibilityLabel={t("mobile.keyboard.barLabel")}
        class="flex-row items-center justify-between gap-2"
        style={{ minHeight: minTarget() }}
      >
        <View class="flex-row items-center gap-2">
          <Button
            testID="mobile-accessory-at-btn"
            variant="ghost"
            size="md"
            class="min-w-11"
            accessibilityLabel={t("mobile.keyboard.insertAt")}
            onPress={() => props.onInsertAt?.()}
          >
            <Text class="text-base font-medium text-foreground">@</Text>
          </Button>
          <Button
            testID="mobile-accessory-slash-btn"
            variant="ghost"
            size="md"
            class="min-w-11"
            accessibilityLabel={t("mobile.keyboard.insertSlash")}
            onPress={() => props.onInsertSlash?.()}
          >
            <Text class="text-base font-medium text-foreground">/</Text>
          </Button>
        </View>
        <Button
          testID="mobile-accessory-done-btn"
          variant="secondary"
          size="md"
          accessibilityLabel={t("mobile.keyboard.dismiss")}
          onPress={() => props.onDismiss?.()}
        >
          {t("mobile.keyboard.dismiss")}
        </Button>
      </View>
    </InputAccessoryView>
  );
}
