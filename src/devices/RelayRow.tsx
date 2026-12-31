import { Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import type { RelayStatusDto } from "lyrel-native";
import {
  AdaptiveModalSheet,
  Alert,
  Button,
  Field,
  Icon,
  IconButton,
  Input,
  SettingsRow,
  StatusPill,
  Switch,
  type StatusPillTone,
} from "../ui";
import { redactSecretsInMessage } from "./permissions";

function relayStateMeta(state: string): {
  tone: StatusPillTone;
  labelKey:
    | "devices.relay.stateDisabled"
    | "devices.relay.stateConnecting"
    | "devices.relay.stateConnected"
    | "devices.relay.stateBackoff"
    | "devices.relay.stateError";
} {
  switch (state) {
    case "connected":
      return { tone: "success", labelKey: "devices.relay.stateConnected" };
    case "connecting":
      return { tone: "info", labelKey: "devices.relay.stateConnecting" };
    case "backoff":
      return { tone: "warning", labelKey: "devices.relay.stateBackoff" };
    case "error":
      return { tone: "destructive", labelKey: "devices.relay.stateError" };
    default:
      return { tone: "muted", labelKey: "devices.relay.stateDisabled" };
  }
}

export interface RelayRowProps {
  readonly status: RelayStatusDto | null;
  readonly enabledDraft: boolean;
  readonly endpointDraft: string;
  readonly useTlsDraft: boolean;
  readonly publicUseTlsDraft: boolean;
  readonly saving: boolean;
  readonly formError: string | null;
  readonly copied: boolean;
  readonly modalOpen: boolean;
  readonly onOpenModal: () => void;
  readonly onCloseModal: () => void;
  readonly onEnabledChange: (checked: boolean) => void;
  readonly onEndpointChange: (value: string) => void;
  readonly onUseTlsChange: (checked: boolean) => void;
  readonly onPublicUseTlsChange: (checked: boolean) => void;
  readonly onSave: () => void;
  readonly onCopyPairingUrl: (url: string) => void;
}

/**
 * Paseo-aligned Relay row inside `Ways to connect`:
 * compact status hint + Settings gear button (opening the Relay server config modal) + Switch.
 */
export function RelayRow(props: RelayRowProps): JSX.Element {
  return (
    <View testID="devices-relay-row">
      <SettingsRow
        leading={<Icon name="radio" size="sm" tone="muted-foreground" />}
        label={t("devices.relay.heading")}
        hint={
          props.status?.lastError
            ? redactSecretsInMessage(props.status.lastError)
            : props.status?.enabled && props.status.endpoint
              ? props.status.endpoint
              : t("devices.relay.desc")
        }
        control={
          <View class="flex-row items-center gap-2">
            {() => {
              const meta = relayStateMeta(props.status?.state ?? "disabled");
              return (
                <StatusPill
                  testID="devices-relay-status-pill"
                  size="sm"
                  dot
                  tone={meta.tone}
                >
                  {t(meta.labelKey)}
                </StatusPill>
              );
            }}
            <IconButton
              testID="devices-relay-server"
              icon="settings"
              size="sm"
              variant="ghost"
              accessibilityLabel={t("devices.relay.serverTitle")}
              onPress={props.onOpenModal}
            />
            <Switch
              testID="devices-relay-enabled-switch"
              size="sm"
              checked={props.enabledDraft}
              disabled={props.saving}
              accessibilityLabel={t("devices.relay.enabledLabel")}
              onChange={({ checked }) => props.onEnabledChange(checked)}
            />
          </View>
        }
      />

      <AdaptiveModalSheet
        testID="devices-relay-server-dialog"
        open={props.modalOpen}
        title={t("devices.relay.serverTitle")}
        maxWidth={520}
        onOpenChange={({ open }) => {
          if (!open) props.onCloseModal();
        }}
      >
        <View class="gap-4">
          <Field
            label={t("devices.relay.endpointLabel")}
            error={props.formError ?? undefined}
            loading={props.saving}
            onSubmit={props.onSave}
          >
            <Input
              testID="devices-relay-endpoint-input"
              size="sm"
              value={props.endpointDraft}
              placeholder={t("devices.relay.endpointPlaceholder")}
              onChange={({ value }) => props.onEndpointChange(value)}
            />
          </Field>

          <View class="rounded-lg border border-border bg-surface-1">
            <SettingsRow
              label={t("devices.relay.useTlsLabel")}
              hint={t("devices.relay.useTlsDesc")}
              control={
                <Switch
                  testID="devices-relay-use-tls-switch"
                  size="sm"
                  checked={props.useTlsDraft}
                  accessibilityLabel={t("devices.relay.useTlsLabel")}
                  onChange={({ checked }) => props.onUseTlsChange(checked)}
                />
              }
            />
            <SettingsRow
              label={t("devices.relay.publicUseTlsLabel")}
              hint={t("devices.relay.publicUseTlsDesc")}
              control={
                <Switch
                  testID="devices-relay-public-use-tls-switch"
                  size="sm"
                  checked={props.publicUseTlsDraft}
                  accessibilityLabel={t("devices.relay.publicUseTlsLabel")}
                  onChange={({ checked }) => props.onPublicUseTlsChange(checked)}
                />
              }
            />
          </View>

          {() =>
            props.status?.lastError ? (
              <Alert variant="error">
                {redactSecretsInMessage(props.status.lastError)}
              </Alert>
            ) : null
          }

          {() => {
            const url = props.status?.pairingUrl;
            return url ? (
              <View class="flex-row flex-wrap items-center justify-between gap-2 rounded-lg border border-border bg-surface-0 px-3 py-2.5">
                <View class="min-w-0 flex-1 gap-0.5">
                  <Text class="text-xs font-medium text-foreground">
                    {t("devices.relay.pairingUrlLabel")}
                  </Text>
                  <Text class="text-xs font-mono text-muted-foreground">{url}</Text>
                </View>
                <Button
                  testID="devices-relay-copy-url-btn"
                  variant="outline"
                  size="sm"
                  onPress={() => props.onCopyPairingUrl(url)}
                >
                  <View class="flex-row items-center gap-1.5">
                    <Icon
                      name={props.copied ? "check" : "copy"}
                      size="xs"
                      tone="muted-foreground"
                    />
                    <Text class="text-xs font-medium text-foreground">
                      {props.copied
                        ? t("devices.copied")
                        : t("devices.relay.copyPairingUrl")}
                    </Text>
                  </View>
                </Button>
              </View>
            ) : null;
          }}

          <View class="flex-row justify-end gap-2">
            <Button variant="outline" size="sm" onPress={props.onCloseModal}>
              {t("devices.cancel")}
            </Button>
            <Button
              testID="devices-relay-save-btn"
              variant="primary"
              size="sm"
              loading={props.saving}
              disabled={props.saving}
              onPress={props.onSave}
            >
              {props.saving ? t("devices.relay.saving") : t("devices.relay.saveAction")}
            </Button>
          </View>
        </View>
      </AdaptiveModalSheet>
    </View>
  );
}
