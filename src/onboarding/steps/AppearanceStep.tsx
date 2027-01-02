import { Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import { setThemePreset, themePreset } from "../../store/appearance_store";
import { Button } from "../../ui";
import { PRESET_THEME_OPTIONS } from "../../ui/themes";

export interface AppearanceStepProps {
  readonly baseId: string;
}

export function AppearanceStep(props: AppearanceStepProps): JSX.Element {
  return (
    <View testID={`${props.baseId}-step-appearance`} class="gap-3">
      <View class="gap-1">
        <Text role="header" class="text-xl font-medium text-foreground">
          {t("onboarding.setup.steps.appearance.title")}
        </Text>
        <Text class="text-sm text-muted-foreground">
          {t("onboarding.setup.steps.appearance.description")}
        </Text>
      </View>
      <View class="flex-row flex-wrap gap-2.5">
        {PRESET_THEME_OPTIONS.map((option) => {
          const isSelected = () => themePreset() === option.id;
          const label = t(option.labelKey as Parameters<typeof t>[0]);
          return (
            <Button
              testID={`${props.baseId}-theme-${option.id}`}
              variant="ghost"
              size="sm"
              selected={isSelected()}
              accessibilityLabel={label}
              class={`h-auto w-[118px] flex-col items-start gap-1.5 rounded-xl p-1.5 ${
                isSelected()
                  ? "border-2 border-ring bg-surface-2/60"
                  : "border border-transparent hover:bg-surface-2/40"
              }`}
              onPress={() => setThemePreset(option.id)}
            >
              <View class="w-full gap-1.5">
                {option.preview.isSplitSystem ? (
                  <View
                    testID={`${props.baseId}-theme-card-system-split`}
                    class="h-14 w-full flex-row overflow-hidden rounded-lg border border-border/60"
                  >
                    <View
                      class="h-full flex-1 flex-row"
                      style={{ backgroundColor: "#ffffff" }}
                    >
                      <View
                        class="h-full w-4 gap-1 p-1"
                        style={{ backgroundColor: "#f4f4f5" }}
                      >
                        <View class="h-1 w-2 rounded-full" style={{ backgroundColor: "#18181b" }} />
                        <View class="h-1 w-1.5 rounded-full" style={{ backgroundColor: "#a1a1aa" }} />
                      </View>
                      <View class="flex-1 gap-1 p-1.5">
                        <View class="h-1 w-6 rounded-full" style={{ backgroundColor: "#18181b" }} />
                        <View class="h-1 w-4 rounded-full" style={{ backgroundColor: "#a1a1aa" }} />
                      </View>
                    </View>
                    <View
                      class="h-full flex-1 flex-row"
                      style={{ backgroundColor: option.preview.canvas }}
                    >
                      <View
                        class="h-full w-4 gap-1 p-1"
                        style={{ backgroundColor: option.preview.sidebar }}
                      >
                        <View class="h-1 w-2 rounded-full" style={{ backgroundColor: option.preview.line1 }} />
                        <View class="h-1 w-1.5 rounded-full" style={{ backgroundColor: option.preview.line2 }} />
                      </View>
                      <View class="flex-1 justify-between p-1.5">
                        <View class="gap-1">
                          <View class="h-1 w-6 rounded-full" style={{ backgroundColor: option.preview.line1 }} />
                          <View class="h-1 w-4 rounded-full" style={{ backgroundColor: option.preview.line2 }} />
                        </View>
                        <View class="h-1.5 w-3 self-end rounded-full" style={{ backgroundColor: option.preview.accent }} />
                      </View>
                    </View>
                  </View>
                ) : (
                  <View
                    class="h-14 w-full flex-row overflow-hidden rounded-lg border border-border/60"
                    style={{ backgroundColor: option.preview.canvas }}
                  >
                    <View
                      class="h-full w-7 gap-1 p-1.5"
                      style={{ backgroundColor: option.preview.sidebar }}
                    >
                      <View class="h-1 w-4 rounded-full" style={{ backgroundColor: option.preview.line1 }} />
                      <View class="h-1 w-3.5 rounded-full" style={{ backgroundColor: option.preview.line2 }} />
                      <View class="h-1 w-3 rounded-full" style={{ backgroundColor: option.preview.line2 }} />
                    </View>
                    <View class="flex-1 justify-between p-1.5">
                      <View class="gap-1">
                        <View class="h-1 w-12 rounded-full" style={{ backgroundColor: option.preview.line1 }} />
                        <View class="h-1 w-9 rounded-full" style={{ backgroundColor: option.preview.line2 }} />
                        <View class="h-1 w-10 rounded-full" style={{ backgroundColor: option.preview.line2 }} />
                      </View>
                      <View class="flex-row items-center justify-between">
                        <View class="h-1.5 w-8 rounded-sm" style={{ backgroundColor: option.preview.sidebar }} />
                        <View class="h-1.5 w-5 rounded-full" style={{ backgroundColor: option.preview.accent }} />
                      </View>
                    </View>
                  </View>
                )}
                <Text
                  class={`px-0.5 text-xs ${
                    isSelected() ? "font-semibold text-foreground" : "text-muted-foreground"
                  }`}
                >
                  {label}
                </Text>
              </View>
            </Button>
          );
        })}
      </View>
    </View>
  );
}
