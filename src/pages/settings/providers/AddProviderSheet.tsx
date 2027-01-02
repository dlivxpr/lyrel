import { effect, signal, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import { HostRuntime, type AvailableProviderDto, type HostApi } from "lyrel-native";
import { buildCustomAcpConfigJson } from "../../../providers/custom_acp_codec";
import {
  AdaptiveModalSheet,
  Button,
  Field,
  Icon,
  IconButton,
  Input,
  Select,
  SettingsCard,
  SettingsDetailRow,
  Switch,
  Textarea,
} from "../../../ui";
import { customCommandProblemText, formatProviderName } from "./provider_display";

export interface AddProviderSheetProps {
  readonly hostId: string;
  readonly open: boolean;
  readonly initialStep?: "choose" | "duplicate" | "custom";
  readonly initialBaseId?: string | null;
  readonly providers: readonly AvailableProviderDto[];
  readonly onClose: () => void;
  readonly onAdded: (providerId: string) => void;
}

/** Add Provider modal (`AdaptiveModalSheet`) supporting duplicate instances and custom ACP commands. */
export function AddProviderSheet(props: AddProviderSheetProps): JSX.Element {
  const step = signal<"choose" | "duplicate" | "custom">("choose");
  const instId = signal("");
  const extendsId = signal("");
  const displayName = signal("");
  const configJson = signal("{}");
  const credsDir = signal("");
  const isolateCreds = signal(false);

  // Friendly Custom ACP (`extends: "acp"`) draft signals
  const acpCommand = signal("");
  const acpArgs = signal("");
  const acpEnv = signal("");
  const acpCredsEnv = signal("");
  const acpWorkspaceOnly = signal(false);
  const acpCommandError = signal<string | null>(null);

  const formError = signal<string | null>(null);
  const saving = signal(false);

  const resetForm = (kind: "choose" | "duplicate" | "custom", baseOverride?: string | null) => {
    step.set(kind);
    instId.set("");
    const firstBase =
      props.providers.find((p) => Boolean(p && p.provider && !p.extends)) ??
      props.providers.find((p) => Boolean(p && p.provider));
    extendsId.set(
      kind === "custom"
        ? "acp"
        : (baseOverride && baseOverride.trim()) || firstBase?.provider || "claude",
    );
    displayName.set("");
    configJson.set("{}");
    credsDir.set("");
    isolateCreds.set(false);
    acpCommand.set("");
    acpArgs.set("");
    acpEnv.set("");
    acpCredsEnv.set("");
    acpWorkspaceOnly.set(false);
    acpCommandError.set(null);
    formError.set(null);
  };

  effect(() => {
    const isOpen = props.open;
    const initStep = props.initialStep ?? "choose";
    const initBase = props.initialBaseId ?? null;
    if (isOpen) {
      queueMicrotask(() => resetForm(initStep, initBase));
    }
  });

  const handleSave = async () => {
    if (saving()) return;
    const id = instId().trim();
    const base = step() === "custom" ? "acp" : extendsId().trim();
    if (!id || !base) {
      formError.set(t("shell.providers.instanceRequiredError"));
      return;
    }

    let finalConfigJson = "{}";
    if (step() === "custom") {
      const built = buildCustomAcpConfigJson({
        command: acpCommand(),
        argsText: acpArgs(),
        envText: acpEnv(),
        credentialsDirEnv: acpCredsEnv(),
        workspaceOnlyCatalog: acpWorkspaceOnly(),
      });
      if (!built.ok) {
        if (built.problem) {
          acpCommandError.set(customCommandProblemText(built.problem));
        } else {
          formError.set(built.error);
        }
        return;
      }
      finalConfigJson = built.configJson;
    } else {
      const rawConfig = configJson().trim() || "{}";
      try {
        const parsed = JSON.parse(rawConfig);
        if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) {
          formError.set(t("shell.providers.instanceInvalidJson"));
          return;
        }
      } catch {
        formError.set(t("shell.providers.instanceInvalidJson"));
        return;
      }
      finalConfigJson = rawConfig;
    }

    saving.set(true);
    formError.set(null);
    acpCommandError.set(null);
    let api: HostApi | null = null;
    try {
      api = HostRuntime.getApi(props.hostId);
      await api.createProviderInstance({
        instanceId: id,
        extends: base,
        displayName: displayName().trim() || id,
        configJson: finalConfigJson,
        credentialsDir: credsDir().trim() || undefined,
        isolateCredentials: isolateCreds(),
      });
      props.onClose();
      props.onAdded(id);
    } catch (err) {
      formError.set(err instanceof Error ? err.message : String(err));
    } finally {
      api?.dispose();
      saving.set(false);
    }
  };

  const baseOptions = () =>
    props.providers
      .filter((p): p is AvailableProviderDto => Boolean(p && p.provider && !p.extends))
      .map((p) => ({
        value: p.provider,
        title: formatProviderName(p),
      }));

  return (
    <AdaptiveModalSheet
      testID="add-provider-sheet"
      open={props.open}
      title={
        step() === "duplicate"
          ? t("settings.providers.instance.duplicateProvider")
          : step() === "custom"
            ? t("settings.providers.addKind.customCommand")
            : t("settings.providers.addProvider")
      }
      back={
        <View>
          {() =>
            step() !== "choose" ? (
              <IconButton
                icon="arrow-left"
                size="sm"
                variant="ghost"
                accessibilityLabel={t("common.actions.back")}
                onPress={() => resetForm("choose")}
              />
            ) : null
          }
        </View>
      }
      maxWidth={520}
      height={step() === "choose" ? 280 : 540}
      onOpenChange={({ open }) => {
        if (!open && !saving()) {
          resetForm("choose");
          props.onClose();
        }
      }}
      footer={
        <View>
          {() =>
            step() !== "choose" ? (
              <View class="flex-row justify-end gap-2">
                <Button
                  testID="provider-instance-cancel-btn"
                  variant="ghost"
                  size="sm"
                  disabled={saving()}
                  onPress={() => {
                    resetForm("choose");
                    props.onClose();
                  }}
                >
                  {t("shell.providers.instanceCancel")}
                </Button>
                <Button
                  testID="provider-instance-save-btn"
                  variant="primary"
                  size="sm"
                  loading={saving()}
                  onPress={() => void handleSave()}
                >
                  {t("settings.providers.instance.create")}
                </Button>
              </View>
            ) : null
          }
        </View>
      }
    >
      {() => {
        if (step() === "choose") {
          return (
            <SettingsCard testID="add-provider-kinds">
              <SettingsDetailRow
                testID="add-provider-kind-duplicate"
                label={t("settings.providers.addKind.duplicate")}
                hint={t("settings.providers.addKind.duplicateHint")}
                leading={<Icon name="copy-plus" size="sm" tone="muted-foreground" />}
                onPress={() => resetForm("duplicate")}
              />
              <SettingsDetailRow
                testID="add-provider-kind-custom"
                label={t("settings.providers.addKind.customCommand")}
                hint={t("settings.providers.addKind.customCommandHint")}
                leading={<Icon name="terminal" size="sm" tone="muted-foreground" />}
                onPress={() => resetForm("custom")}
              />
            </SettingsCard>
          );
        }

        if (step() === "custom") {
          return (
            <View testID="provider-instance-form" class="gap-3">
              <Field
                label={t("shell.providers.instanceIdLabel")}
                required
                error={formError() ?? undefined}
              >
                <Input
                  testID="provider-instance-id-input"
                  autoFocus
                  size="sm"
                  value={instId()}
                  placeholder="my-acp-agent"
                  onChange={({ value }) => {
                    instId.set(value);
                    if (formError()) formError.set(null);
                  }}
                />
              </Field>

              <Field label={t("shell.providers.instanceDisplayNameLabel")}>
                <Input
                  testID="provider-instance-name-input"
                  size="sm"
                  value={displayName()}
                  placeholder={t("settings.providers.customCommand.namePlaceholder")}
                  onChange={({ value }) => displayName.set(value)}
                />
              </Field>

              <Field
                label={t("settings.providers.customCommand.commandLabel")}
                description={t("settings.providers.customCommand.commandHint")}
                required
                error={acpCommandError() ?? undefined}
              >
                <Input
                  testID="provider-acp-command-input"
                  size="sm"
                  value={acpCommand()}
                  placeholder="my-agent --acp"
                  onChange={({ value }) => {
                    acpCommand.set(value);
                    if (acpCommandError()) acpCommandError.set(null);
                  }}
                />
              </Field>

              <Field
                label={t("settings.providers.customCommand.argsLabel")}
                description={t("settings.providers.customCommand.argsHint")}
              >
                <Input
                  testID="provider-acp-args-input"
                  size="sm"
                  value={acpArgs()}
                  placeholder="--stdio"
                  onChange={({ value }) => acpArgs.set(value)}
                />
              </Field>

              <Field
                label={t("settings.providers.customCommand.envLabel")}
                description={t("settings.providers.customCommand.envHint")}
              >
                <Textarea
                  testID="provider-acp-env-input"
                  value={acpEnv()}
                  placeholder={"API_KEY=...\nLOG_LEVEL=info"}
                  onChange={({ value }) => {
                    acpEnv.set(value);
                    if (formError()) formError.set(null);
                  }}
                />
              </Field>

              <Field label={t("settings.providers.customCommand.credentialsDirEnvLabel")}>
                <Input
                  testID="provider-acp-creds-env-input"
                  size="sm"
                  value={acpCredsEnv()}
                  placeholder="MY_AGENT_HOME"
                  onChange={({ value }) => acpCredsEnv.set(value)}
                />
              </Field>

              <Switch
                testID="provider-acp-ws-only-switch"
                size="sm"
                checked={acpWorkspaceOnly()}
                onChange={({ checked }) => acpWorkspaceOnly.set(checked)}
              >
                {t("settings.providers.customCommand.workspaceOnlyCatalogLabel")}
              </Switch>
            </View>
          );
        }

        return (
          <View testID="provider-instance-form" class="gap-3">
            <Field
              label={t("shell.providers.instanceIdLabel")}
              required
              error={formError() ?? undefined}
            >
              <Input
                testID="provider-instance-id-input"
                autoFocus
                size="sm"
                value={instId()}
                placeholder={t("shell.providers.instanceIdPlaceholder")}
                onChange={({ value }) => {
                  instId.set(value);
                  if (formError()) formError.set(null);
                }}
              />
            </Field>

            <Field label={t("settings.providers.instance.base")} required>
              <Select
                testID="provider-instance-extends-select"
                size="sm"
                presentation="auto"
                value={extendsId() || null}
                items={baseOptions()}
                onChange={({ value }) => {
                  if (value) extendsId.set(value);
                }}
              />
            </Field>

            <Field label={t("shell.providers.instanceDisplayNameLabel")}>
              <Input
                testID="provider-instance-name-input"
                size="sm"
                value={displayName()}
                placeholder={t("shell.providers.instanceDisplayNamePlaceholder")}
                onChange={({ value }) => displayName.set(value)}
              />
            </Field>

            <Field label={t("shell.providers.instanceConfigLabel")}>
              <Textarea
                testID="provider-instance-config-input"
                value={configJson()}
                placeholder={t("shell.providers.instanceConfigPlaceholder")}
                onChange={({ value }) => {
                  configJson.set(value);
                  if (formError()) formError.set(null);
                }}
              />
            </Field>

            <Field label={t("shell.providers.instanceCredsDirLabel")}>
              <Input
                testID="provider-instance-creds-input"
                size="sm"
                value={credsDir()}
                placeholder={t("shell.providers.instanceCredsDirPlaceholder")}
                onChange={({ value }) => credsDir.set(value)}
              />
            </Field>

            <Switch
              testID="provider-instance-isolate-switch"
              size="sm"
              checked={isolateCreds()}
              onChange={({ checked }) => isolateCreds.set(checked)}
            >
              {t("shell.providers.instanceIsolateCreds")}
            </Switch>
          </View>
        );
      }}
    </AdaptiveModalSheet>
  );
}
