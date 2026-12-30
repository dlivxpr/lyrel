import { Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import { Button, Icon, IconButton, Surface, WindowDragBar } from "../ui";

export interface WelcomeScreenProps {
  onOpenSettings: () => void;
  onToggleSidebar?: () => void;
}

/** Centered zero-Host landing surface. Host setup remains the only primary action. */
export function WelcomeScreen(props: WelcomeScreenProps): JSX.Element {
  return (
    <View testID="welcome-screen" class="min-h-0 flex-1 bg-background">
      <WindowDragBar safeLeft safeRight class="justify-between px-3">
        <View class="flex-row items-center gap-1">
          {() =>
            props.onToggleSidebar ? (
              <IconButton
                testID="collapsed-toggle-sidebar-btn"
                icon="panel-left"
                size="sm"
                variant="ghost"
                accessibilityLabel={t("shell.titleBar.toggleSidebar")}
                onPress={props.onToggleSidebar}
              />
            ) : null
          }
        </View>
        <View />
      </WindowDragBar>
      <View class="min-h-0 flex-1 items-center justify-center p-6">
        <View class="absolute right-4 top-4">
        <IconButton
          testID="welcome-settings-btn"
          icon="settings"
          variant="ghost"
          accessibilityLabel={t("welcome.settingsLabel")}
          onPress={props.onOpenSettings}
        />
      </View>
      <Surface class="w-full max-w-[420px] items-center gap-4 border border-border bg-card p-8" radius="lg">
        <View class="h-14 w-14 items-center justify-center rounded-full bg-primary">
          <Icon name="sparkles" size="lg" tone="primary-foreground" />
        </View>
        <View class="items-center gap-1">
          <Text role="header" class="text-xl font-semibold text-foreground">{t("welcome.title")}</Text>
          <Text class="text-center text-sm text-muted-foreground">{t("welcome.subtitle")}</Text>
        </View>
        <View class="w-full gap-2 rounded-md border border-border bg-muted p-3">
          <Text class="text-xs font-semibold text-foreground">{t("welcome.cliHeading")}</Text>
          <Text class="font-mono text-xs text-muted-foreground">{t("welcome.cliCommand")}</Text>
          <Text class="text-xs text-muted-foreground">{t("welcome.cliDescription")}</Text>
        </View>
        <Button testID="welcome-connect-btn" variant="primary" size="md" onPress={props.onOpenSettings}>
          <View class="flex-row items-center gap-2">
            <Icon name="plus" size="sm" tone="primary-foreground" />
            <Text class="text-sm font-medium text-primary-foreground">{t("welcome.connectAction")}</Text>
          </View>
        </Button>
        <Text class="text-xs text-muted-foreground">{t("welcome.version", { version: "0.1.0" })}</Text>
      </Surface>
      </View>
    </View>
  );
}
