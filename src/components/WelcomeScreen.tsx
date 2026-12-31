import { cleanup, Clipboard, openUrl, Scroll, signal, Text, View, windowSize, type JSX } from "nsh";
import { isAvailable as desktopAvailable } from "nsh/desktop";
import { t } from "nsh/i18n";
import {
  Button,
  currentDensity,
  Icon,
  IconButton,
  SegmentedControl,
  WindowDragBar,
} from "../ui";

export interface WelcomeScreenProps {
  onOpenSettings: () => void;
  onToggleSidebar?: () => void;
}

type InstallMethod = "npm" | "docker" | "desktop";

function CommandBlock(props: {
  readonly command: string;
  readonly testID: string;
}): JSX.Element {
  const copied = signal(false);
  let timer: ReturnType<typeof setTimeout> | null = null;

  cleanup(() => {
    if (timer !== null) {
      clearTimeout(timer);
      timer = null;
    }
  });

  const handleCopy = () => {
    void Clipboard.writeText(props.command).catch(() => {});
    copied.set(true);
    if (timer !== null) clearTimeout(timer);
    timer = setTimeout(() => {
      copied.set(false);
      timer = null;
    }, 2000);
  };

  return (
    <View
      testID={props.testID}
      class="flex-row items-center justify-between gap-2 rounded-lg border border-border bg-surface-1 px-3 py-2"
    >
      <Text class="min-w-0 flex-1 truncate font-mono text-xs text-foreground">
        {props.command}
      </Text>
      <IconButton
        testID={`${props.testID}-copy`}
        icon={copied() ? "check" : "copy"}
        size="sm"
        variant="ghost"
        accessibilityLabel={t("timeline.copyCode")}
        onPress={handleCopy}
      />
    </View>
  );
}

function StepRow(props: {
  readonly number: number;
  readonly text: string;
  readonly children?: JSX.Element;
}): JSX.Element {
  return (
    <View class="flex-row items-start">
      <Text class="w-6 pt-0.5 text-sm text-muted-foreground tabular-nums">
        {props.number}
      </Text>
      <View class="min-w-0 flex-1 gap-2">
        <Text class="text-sm text-foreground">{props.text}</Text>
        {props.children}
      </View>
    </View>
  );
}

/** Centered zero-Host landing surface matching Paseo's borderless welcome screen. */
export function WelcomeScreen(props: WelcomeScreenProps): JSX.Element {
  const installMethod = signal<InstallMethod>("npm");

  const isCompactShort = () =>
    currentDensity().family === "mobile" && windowSize().height < 700;

  return (
    <View testID="welcome-screen" class="min-h-0 flex-1 bg-background text-foreground">
      <WindowDragBar safeLeft safeRight class="justify-between">
        <View
          desktop={desktopAvailable ? { windowDrag: false } : undefined}
          class="flex-row items-center gap-1"
        >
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
        <View desktop={desktopAvailable ? { windowDrag: false } : undefined}>
          <IconButton
            testID="welcome-settings-btn"
            icon="settings"
            size="sm"
            variant="ghost"
            accessibilityLabel={t("welcome.settingsLabel")}
            onPress={props.onOpenSettings}
          />
        </View>
      </WindowDragBar>

      <Scroll class="min-h-0 flex-1" fadingEdgeLength={12}>
        <View class="min-h-full flex-1 items-center justify-between px-6 py-6">
          <View class="w-full max-w-[420px] flex-1 justify-center">
            {/* Hero */}
            <View class="mb-8 items-center">
              <View
                class={`items-center justify-center rounded-2xl bg-primary ${isCompactShort() ? "size-12" : "size-[72px]"}`}
              >
                <Icon name="sparkles" size="lg" tone="primary-foreground" />
              </View>
              <Text
                role="header"
                class="mt-6 text-center text-3xl font-medium tracking-tight text-foreground"
              >
                {t("welcome.title")}
              </Text>
              <Text class="mt-1 text-center text-sm text-muted-foreground">
                {t("welcome.subtitle")}
              </Text>
            </View>

            {/* 3-tab Install Guide with stable height to prevent layout jump on tab switch */}
            <View class="gap-5">
              <SegmentedControl
                testID="welcome-install-methods"
                value={installMethod()}
                items={[
                  { value: "npm", label: "npm", icon: "package" },
                  { value: "docker", label: "Docker", icon: "container" },
                  {
                    value: "desktop",
                    label: t("onboarding.install.desktop.label"),
                    icon: "monitor",
                  },
                ]}
                onChange={({ value }) => {
                  if (value === "npm" || value === "docker" || value === "desktop") {
                    installMethod.set(value);
                  }
                }}
              />

              <View style={{ minHeight: 204 }}>
                {() => {
                  const method = installMethod();
                  if (method === "npm") {
                    return (
                      <View testID="welcome-install-steps-npm" class="gap-4">
                        <StepRow number={1} text={t("onboarding.install.npm.install")}>
                          <CommandBlock
                            testID="welcome-install-npm-1"
                            command="npm install -g @lyrel/cli"
                          />
                        </StepRow>
                        <StepRow number={2} text={t("onboarding.install.npm.start")}>
                          <CommandBlock
                            testID="welcome-install-npm-2"
                            command="lyrel start"
                          />
                        </StepRow>
                        <StepRow number={3} text={t("onboarding.install.npm.getPairingLink")}>
                          <CommandBlock
                            testID="welcome-install-npm-3"
                            command="lyrel relay pair"
                          />
                        </StepRow>
                      </View>
                    );
                  }
                  if (method === "docker") {
                    return (
                      <View testID="welcome-install-steps-docker" class="gap-4">
                        <StepRow number={1} text={t("onboarding.install.docker.run")}>
                          <CommandBlock
                            testID="welcome-install-docker-1"
                            command="docker run -d -p 6789:6789 -e LYREL_PASSWORD=secret ghcr.io/dlivxpr/lyrel"
                          />
                        </StepRow>
                        <StepRow
                          number={2}
                          text={t("onboarding.install.docker.connect", {
                            label: t("pairing.connectionMethods.direct.title"),
                          })}
                        />
                      </View>
                    );
                  }
                  return (
                    <View testID="welcome-install-steps-desktop" class="gap-4">
                      <StepRow number={1} text={t("onboarding.install.desktop.install")}>
                        <View class="self-start">
                          <Button
                            testID="welcome-install-download"
                            variant="outline"
                            size="sm"
                            onPress={() =>
                              void openUrl("https://github.com/dlivxpr/lyrel/releases").catch(
                                () => {},
                              )
                            }
                          >
                            <View class="flex-row items-center gap-1.5">
                              <Icon name="download" size="sm" tone="foreground" />
                              <Text class="text-xs font-medium text-foreground">
                                {t("onboarding.install.desktop.download")}
                              </Text>
                            </View>
                          </Button>
                        </View>
                      </StepRow>
                      <StepRow number={2} text={t("onboarding.install.desktop.openSettings")} />
                      <StepRow number={3} text={t("onboarding.install.desktop.selectHost")} />
                    </View>
                  );
                }}
              </View>
            </View>

            {/* Divider */}
            <View class="my-6 flex-row items-center gap-3">
              <View class="h-px flex-1 bg-border" />
              <Text class="text-xs text-muted-foreground">
                {t("onboarding.alreadyRunning")}
              </Text>
              <View class="h-px flex-1 bg-border" />
            </View>

            {/* Connect action buttons */}
            <View class="gap-2">
              <View class="flex-row flex-wrap gap-2">
                <Button
                  testID="welcome-connect-btn"
                  variant="primary"
                  size="md"
                  class="flex-1"
                  onPress={props.onOpenSettings}
                >
                  <View class="flex-row items-center gap-2">
                    <Icon name="plus" size="sm" tone="primary-foreground" />
                    <Text class="text-sm font-medium text-primary-foreground">
                      {t("welcome.connectAction")}
                    </Text>
                  </View>
                </Button>
                <Button
                  testID="welcome-direct-connection"
                  variant="outline"
                  size="md"
                  class="flex-1"
                  onPress={props.onOpenSettings}
                >
                  <View class="flex-row items-center gap-2">
                    <Icon name="globe" size="sm" tone="foreground" />
                    <Text class="text-sm font-medium text-foreground">
                      {t("pairing.connectionMethods.direct.title")}
                    </Text>
                  </View>
                </Button>
              </View>
              <View class="flex-row flex-wrap gap-2">
                <Button
                  testID="welcome-remote-ssh"
                  variant="outline"
                  size="sm"
                  class="flex-1"
                  onPress={props.onOpenSettings}
                >
                  <View class="flex-row items-center gap-1.5">
                    <Icon name="terminal" size="sm" tone="foreground" />
                    <Text class="text-xs font-medium text-foreground">
                      {t("pairing.connectionMethods.remoteSsh.title")}
                    </Text>
                  </View>
                </Button>
                <Button
                  testID="welcome-paste-pairing-link"
                  variant="outline"
                  size="sm"
                  class="flex-1"
                  onPress={props.onOpenSettings}
                >
                  <View class="flex-row items-center gap-1.5">
                    <Icon name="clipboard-paste" size="sm" tone="foreground" />
                    <Text class="text-xs font-medium text-foreground">
                      {t("pairing.connectionMethods.pasteLink.title")}
                    </Text>
                  </View>
                </Button>
              </View>
            </View>
          </View>

          <Text class="pt-4 text-center text-xs text-muted-foreground">
            {t("welcome.version", { version: "0.1.0" })}
          </Text>
        </View>
      </Scroll>
    </View>
  );
}
