import { mount, signal, Text, View, type JSX } from "nsh";
import { setLocale } from "nsh/i18n";
import { Button } from "../ui";
import { PermissionGuidance, type AppSettingsAdapter } from "./PermissionGuidance";

const SAMPLE_ERRORS = {
  network: Object.assign(new Error("Host blocked"), {
    code: "ERR_ACCESS_DENIED",
    permission: "network.hosts",
    resource: "https://api.example.com/v1?token=secret_tok_999",
  }),
  notifications: Object.assign(new Error("Notifications denied"), {
    code: "ERR_ACCESS_DENIED",
    permission: "notifications",
  }),
  audio: Object.assign(new Error("Microphone denied"), {
    code: "ERR_ACCESS_DENIED",
    permission: "audio",
  }),
  speech: Object.assign(new Error("Speech denied"), {
    code: "ERR_ACCESS_DENIED",
    permission: "speech",
  }),
  openUrl: Object.assign(new Error("Scheme blocked"), {
    code: "ERR_ACCESS_DENIED",
    permission: "openUrl.schemes",
    resource: "custom://launch",
  }),
  fallback: Object.assign(new Error("Unknown capability denied"), {
    code: "ERR_ACCESS_DENIED",
    permission: "vendor.custom",
    resource: "res_42",
  }),
} as const;

type ErrorKey = keyof typeof SAMPLE_ERRORS;

function Fixture(): JSX.Element {
  const activeKey = signal<ErrorKey>("notifications");
  const dismissed = signal(false);
  const retryCount = signal(0);
  const openSettingsCalls = signal(0);
  const settingsAvailable = signal(false);
  const settingsOpenResult = signal(true);
  const settingsShouldReject = signal(false);

  const adapter: AppSettingsAdapter = {
    available: async () => settingsAvailable(),
    open: async () => {
      openSettingsCalls.update((n) => n + 1);
      if (settingsShouldReject()) {
        throw new Error("ERR_FEATURE_UNAVAILABLE_ON_PLATFORM");
      }
      return { opened: settingsOpenResult() };
    },
  };

  return (
    <View testID="perm-fixture" class="flex-1 gap-3 bg-background p-4">
      <View class="flex-row flex-wrap gap-2">
        <Button testID="select-network" size="sm" variant="outline" onPress={() => { dismissed.set(false); activeKey.set("network"); }}>
          {"Network"}
        </Button>
        <Button testID="select-notifications" size="sm" variant="outline" onPress={() => { dismissed.set(false); activeKey.set("notifications"); }}>
          {"Notifications"}
        </Button>
        <Button testID="select-audio" size="sm" variant="outline" onPress={() => { dismissed.set(false); activeKey.set("audio"); }}>
          {"Audio"}
        </Button>
        <Button testID="select-speech" size="sm" variant="outline" onPress={() => { dismissed.set(false); activeKey.set("speech"); }}>
          {"Speech"}
        </Button>
        <Button testID="select-openurl" size="sm" variant="outline" onPress={() => { dismissed.set(false); activeKey.set("openUrl"); }}>
          {"OpenUrl"}
        </Button>
        <Button testID="select-fallback" size="sm" variant="outline" onPress={() => { dismissed.set(false); activeKey.set("fallback"); }}>
          {"Fallback"}
        </Button>
        <Button testID="toggle-settings-avail" size="sm" variant="secondary" onPress={() => settingsAvailable.update((v) => !v)}>
          {"Toggle Settings"}
        </Button>
        <Button testID="toggle-settings-fail" size="sm" variant="secondary" onPress={() => settingsShouldReject.update((v) => !v)}>
          {"Toggle Fail"}
        </Button>
        <Button testID="switch-zh" size="sm" variant="ghost" onPress={() => setLocale("zh-CN")}>
          {"zh-CN"}
        </Button>
        <Button testID="switch-en" size="sm" variant="ghost" onPress={() => setLocale("en")}>
          {"en"}
        </Button>
      </View>

      <Text testID="fixture-retry-count" class="text-xs text-muted-foreground">
        {() => `retries:${retryCount()}`}
      </Text>
      <Text testID="fixture-settings-calls" class="text-xs text-muted-foreground">
        {() => `settingsCalls:${openSettingsCalls()}`}
      </Text>

      {() =>
        dismissed() ? (
          <Text testID="fixture-dismissed" class="text-xs text-muted-foreground">
            {"dismissed"}
          </Text>
        ) : (
          <PermissionGuidance
            testID="pg"
            error={SAMPLE_ERRORS[activeKey()]}
            appSettings={adapter}
            onRetry={() => retryCount.update((n) => n + 1)}
            onDismiss={() => dismissed.set(true)}
          />
        )
      }
    </View>
  );
}

mount(() => <Fixture />);
