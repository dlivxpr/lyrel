import { effect, signal, Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import { HostRuntime, type HostApi, type ProviderInstanceDto } from "lyrel-native";
import {
  buildCustomAcpConfigJson,
  parseCustomAcpConfigJson,
} from "../../../providers/custom_acp_codec";
import {
  AlertDialog,
  Button,
  Field,
  Icon,
  Input,
  SettingsCard,
  SettingsSection,
  Switch,
  Textarea,
} from "../../../ui";
import { customCommandProblemText } from "./provider_display";

export interface ProviderInstanceSectionProps {
  readonly hostId: string;
  readonly instance: ProviderInstanceDto;
  readonly onUpdated: () => Promise<void>;
  readonly onRemoved: () => void;
}

export function ProviderInstanceSection(props: ProviderInstanceSectionProps): JSX.Element {
  const inst = props.instance;
  const initAcp = inst.extends === "acp" ? parseCustomAcpConfigJson(inst.configJson || "{}") : null;
  const instSaving = signal(false);
  const instError = signal<string | null>(null);
  const instNameDraft = signal(inst.displayName);
  const instConfigDraft = signal(inst.configJson || "{}");
  const instCredsDraft = signal(inst.credentialsDir ?? "");
  const instIsolateDraft = signal(inst.ownsDirectory);

  // Custom ACP (`extends === "acp"`) friendly fields
  const acpCommandDraft = signal(initAcp?.command ?? "");
  const acpArgsDraft = signal(initAcp?.argsText ?? "");
  const acpEnvDraft = signal(initAcp?.envText ?? "");
  const acpCredsEnvDraft = signal(initAcp?.credentialsDirEnv ?? "");
  const acpWorkspaceOnlyDraft = signal(initAcp?.workspaceOnlyCatalog ?? false);

  const syncedKey = signal(`${inst.instanceId}:${inst.updatedAt}:${inst.configJson}`);

  effect(() => {
    const current = props.instance;
    const key = `${current.instanceId}:${current.updatedAt}:${current.configJson}`;
    if (syncedKey() !== key) {
      queueMicrotask(() => {
        syncedKey.set(key);
        instNameDraft.set(current.displayName);
        instConfigDraft.set(current.configJson || "{}");
        instCredsDraft.set(current.credentialsDir ?? "");
        instIsolateDraft.set(current.ownsDirectory);
        if (current.extends === "acp") {
          const parsed = parseCustomAcpConfigJson(current.configJson || "{}");
          acpCommandDraft.set(parsed.command);
          acpArgsDraft.set(parsed.argsText);
          acpEnvDraft.set(parsed.envText);
          acpCredsEnvDraft.set(parsed.credentialsDirEnv);
          acpWorkspaceOnlyDraft.set(parsed.workspaceOnlyCatalog);
        }
        instError.set(null);
      });
    }
  });

  const handleSaveInstance = async () => {
    const current = props.instance;
    if (instSaving()) return;

    let finalConfigJson = instConfigDraft().trim() || "{}";
    if (current.extends === "acp") {
      const built = buildCustomAcpConfigJson({
        command: acpCommandDraft(),
        argsText: acpArgsDraft(),
        envText: acpEnvDraft(),
        credentialsDirEnv: acpCredsEnvDraft(),
        workspaceOnlyCatalog: acpWorkspaceOnlyDraft(),
      });
      if (!built.ok) {
        instError.set(built.problem ? customCommandProblemText(built.problem) : built.error);
        return;
      }
      finalConfigJson = built.configJson;
    } else {
      try {
        const parsed = JSON.parse(finalConfigJson);
        if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) {
          instError.set(t("shell.providers.instanceInvalidJson"));
          return;
        }
      } catch {
        instError.set(t("shell.providers.instanceInvalidJson"));
        return;
      }
    }

    instSaving.set(true);
    instError.set(null);
    let api: HostApi | null = null;
    try {
      api = HostRuntime.getApi(props.hostId);
      await api.updateProviderInstance(current.instanceId, {
        displayName: instNameDraft().trim() || current.instanceId,
        configJson: finalConfigJson,
        credentialsDir: instCredsDraft().trim() || undefined,
        clearCredentialsDir: !instCredsDraft().trim() && !instIsolateDraft(),
        isolateCredentials: instIsolateDraft(),
      });
      await props.onUpdated();
    } catch (err) {
      instError.set(err instanceof Error ? err.message : String(err));
    } finally {
      api?.dispose();
      instSaving.set(false);
    }
  };

  const handleDeleteInstance = async () => {
    const current = props.instance;
    if (instSaving()) return;
    const confirm = await AlertDialog.show({
      title: t("shell.providers.deleteConfirmTitle"),
      description: t("shell.providers.deleteConfirmBody", {
        name: current.displayName,
        id: current.instanceId,
      }),
      actions: [
        { id: "cancel", label: t("common.actions.cancel"), role: "cancel" },
        { id: "delete", label: t("shell.providers.deleteConfirmAction"), role: "destructive" },
      ],
    });
    if (confirm.action !== "delete") return;
    instSaving.set(true);
    let api: HostApi | null = null;
    try {
      api = HostRuntime.getApi(props.hostId);
      await api.deleteProviderInstance(current.instanceId);
      await props.onUpdated();
      props.onRemoved();
    } catch (err) {
      instError.set(err instanceof Error ? err.message : String(err));
    } finally {
      api?.dispose();
      instSaving.set(false);
    }
  };

  const isCustomAcp = () => props.instance.extends === "acp";

  return (
    <SettingsSection
      title={t("settings.providers.instance.advanced")}
      testID={`provider-instance-section-${props.instance.instanceId}`}
    >
      <SettingsCard>
        <View class="gap-3 p-4">
          <Field
            label={t("shell.providers.instanceDisplayNameLabel")}
            error={instError() ?? undefined}
          >
            <Input
              testID={`provider-inst-name-${props.instance.instanceId}`}
              size="sm"
              value={instNameDraft()}
              onChange={({ value }) => {
                instNameDraft.set(value);
                if (instError()) instError.set(null);
              }}
            />
          </Field>

          {() =>
            isCustomAcp() ? (
              <>
                <Field label={t("settings.providers.customCommand.commandLabel")} required>
                  <Input
                    testID={`provider-acp-edit-command-${props.instance.instanceId}`}
                    size="sm"
                    value={acpCommandDraft()}
                    onChange={({ value }) => {
                      acpCommandDraft.set(value);
                      if (instError()) instError.set(null);
                    }}
                  />
                </Field>
                <Field label={t("settings.providers.customCommand.argsLabel")}>
                  <Input
                    testID={`provider-acp-edit-args-${props.instance.instanceId}`}
                    size="sm"
                    value={acpArgsDraft()}
                    onChange={({ value }) => acpArgsDraft.set(value)}
                  />
                </Field>
                <Field label={t("settings.providers.customCommand.envLabel")}>
                  <Textarea
                    testID={`provider-acp-edit-env-${props.instance.instanceId}`}
                    value={acpEnvDraft()}
                    onChange={({ value }) => acpEnvDraft.set(value)}
                  />
                </Field>
                <Field label={t("settings.providers.customCommand.credentialsDirEnvLabel")}>
                  <Input
                    testID={`provider-acp-edit-creds-env-${props.instance.instanceId}`}
                    size="sm"
                    value={acpCredsEnvDraft()}
                    onChange={({ value }) => acpCredsEnvDraft.set(value)}
                  />
                </Field>
                <Switch
                  testID={`provider-acp-edit-ws-only-${props.instance.instanceId}`}
                  size="sm"
                  checked={acpWorkspaceOnlyDraft()}
                  onChange={({ checked }) => acpWorkspaceOnlyDraft.set(checked)}
                >
                  {t("settings.providers.customCommand.workspaceOnlyCatalogLabel")}
                </Switch>
              </>
            ) : (
              <Field label={t("shell.providers.instanceConfigLabel")}>
                <Textarea
                  testID={`provider-inst-config-${props.instance.instanceId}`}
                  value={instConfigDraft()}
                  onChange={({ value }) => {
                    instConfigDraft.set(value);
                    if (instError()) instError.set(null);
                  }}
                />
              </Field>
            )
          }

          <Field label={t("shell.providers.instanceCredsDirLabel")}>
            <Input
              testID={`provider-inst-creds-${props.instance.instanceId}`}
              size="sm"
              value={instCredsDraft()}
              onChange={({ value }) => instCredsDraft.set(value)}
            />
          </Field>

          <Switch
            testID={`provider-inst-isolate-${props.instance.instanceId}`}
            size="sm"
            checked={instIsolateDraft()}
            onChange={({ checked }) => instIsolateDraft.set(checked)}
          >
            {t("shell.providers.instanceIsolateCreds")}
          </Switch>

          <View class="flex-row items-center justify-between pt-2">
            <Button
              testID={`provider-instance-delete-${props.instance.instanceId}`}
              variant="outline"
              size="sm"
              disabled={instSaving()}
              onPress={() => void handleDeleteInstance()}
            >
              <View class="flex-row items-center gap-1.5">
                <Icon name="trash" size="sm" tone="destructive" />
                <Text class="text-xs font-medium text-destructive">
                  {t("shell.providers.deleteInstance")}
                </Text>
              </View>
            </Button>
            <Button
              testID={`provider-instance-save-${props.instance.instanceId}`}
              variant="primary"
              size="sm"
              loading={instSaving()}
              disabled={instSaving()}
              onPress={() => void handleSaveInstance()}
            >
              {t("shell.providers.instanceSave")}
            </Button>
          </View>
        </View>
      </SettingsCard>
    </SettingsSection>
  );
}
