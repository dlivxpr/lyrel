import { effect, platform, signal, Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import { HostRuntime, QrCodec } from "lyrel-native";
import { refreshDirectoryMirror } from "../store/workspace_catalog_store";
import {
  AdaptiveModalSheet,
  Alert,
  Button,
  Checkbox,
  Field,
  Icon,
  IconButton,
  Input,
  SegmentedControl,
  SettingsCard,
  SettingsDetailRow,
} from "../ui";
import { classifyClientHostError, isSshTunnelSupportedOnPlatform } from "./helpers";

export type AddConnectionStep = "choose" | "direct" | "ssh" | "link";
export type DirectConnectionMode = "form" | "uri";

export interface AddConnectionModalProps {
  readonly open: boolean;
  readonly onOpenChange: (open: boolean) => void;
  readonly onAdded?: (result: { readonly hostId: string; readonly label: string }) => void;
  /** Optional initial step (defaults to `"choose"`). */
  readonly initialStep?: AddConnectionStep;
  /** Optional override for desktop SSH capability gating in tests. */
  readonly sshSupported?: boolean;
}

function buildDirectWebSocketUrl(host: string, portRaw: string, useSsl: boolean): string | null {
  const cleanHost = host.trim();
  if (!cleanHost) return null;
  const cleanPort = portRaw.trim() || "6789";
  if (!/^\d{1,5}$/.test(cleanPort)) return null;
  const port = Number(cleanPort);
  if (port < 1 || port > 65535) return null;
  const scheme = useSsl ? "wss" : "ws";
  const formattedHost =
    cleanHost.includes(":") && !cleanHost.startsWith("[") ? `[${cleanHost}]` : cleanHost;
  return `${scheme}://${formattedHost}:${port}/ws`;
}

function normalizeDirectUri(raw: string): { kind: "ws"; url: string; label: string } | { kind: "offer" } | null {
  const trimmed = raw.trim();
  if (!trimmed) return null;
  const lower = trimmed.toLowerCase();
  if (lower.startsWith("lyrel://") || lower.startsWith("paseo://") || trimmed.includes("#offer=")) {
    return { kind: "offer" };
  }
  if (lower.startsWith("ws://") || lower.startsWith("wss://")) {
    const rest = trimmed.slice(trimmed.indexOf("://") + 3);
    const hostPart = rest.split("/")[0] || trimmed;
    const withPath = rest.includes("/") ? trimmed : `${trimmed}/ws`;
    return { kind: "ws", url: withPath, label: hostPart };
  }
  if (lower.startsWith("http://") || lower.startsWith("https://")) {
    const wsScheme = lower.startsWith("https://") ? "wss://" : "ws://";
    const rest = trimmed.slice(trimmed.indexOf("://") + 3);
    const hostPart = rest.split("/")[0] || trimmed;
    const withPath = rest.includes("/") ? `${wsScheme}${rest}` : `${wsScheme}${rest}/ws`;
    return { kind: "ws", url: withPath, label: hostPart };
  }
  return null;
}

function validateSshTarget(raw: string): string | null {
  const trimmed = raw.trim();
  if (!trimmed) return null;
  const normalized = trimmed.toLowerCase().startsWith("ssh://") ? trimmed : `ssh://${trimmed}`;
  const after = normalized.slice(6).trim();
  if (!after || /\s/.test(after)) return null;
  return normalized;
}

/**
 * Paseo-aligned **"Add connection"** multi-step modal (`AddHostMethodModal` ->
 * `Direct (Form | URI)` / `Remote SSH` / `Paste invite link`).
 */
export function AddConnectionModal(props: AddConnectionModalProps): JSX.Element {
  const step = signal<AddConnectionStep>(props.initialStep ?? "choose");
  const directMode = signal<DirectConnectionMode>("form");

  // Direct form fields
  const hostInput = signal("localhost");
  const portInput = signal("6789");
  const useSsl = signal(false);
  const uriInput = signal("");
  const passwordInput = signal("");
  const showPassword = signal(false);

  // Remote SSH fields
  const sshTarget = signal("");
  const sshPassword = signal("");
  const showSshPassword = signal(false);

  // Invite link field
  const linkInput = signal("");

  const saving = signal(false);
  const errorMsg = signal<string | null>(null);

  let wasOpen = props.open;
  effect(() => {
    const isOpen = props.open;
    const init = props.initialStep ?? "choose";
    if (isOpen === wasOpen) return;
    wasOpen = isOpen;
    queueMicrotask(() => {
      if (!isOpen) {
        step.set(init);
        directMode.set("form");
        hostInput.set("localhost");
        portInput.set("6789");
        useSsl.set(false);
        uriInput.set("");
        passwordInput.set("");
        showPassword.set(false);
        sshTarget.set("");
        sshPassword.set("");
        showSshPassword.set(false);
        linkInput.set("");
        errorMsg.set(null);
      } else {
        step.set(init);
        errorMsg.set(null);
      }
    });
  });

  const sshSupported = () =>
    props.sshSupported ??
    isSshTunnelSupportedOnPlatform({ desktop: platform.desktop, os: platform.os });

  const closeModal = () => {
    if (saving()) return;
    props.onOpenChange(false);
  };

  const backToChoose = () => {
    if (saving()) return;
    errorMsg.set(null);
    step.set("choose");
  };

  const handleSubmitDirect = async () => {
    if (saving()) return;
    errorMsg.set(null);

    let wsUrl: string | null = null;
    let label = hostInput().trim() || "Local";
    let isOffer = false;

    if (directMode() === "form") {
      if (!hostInput().trim()) {
        errorMsg.set(t("pairing.direct.errors.hostRequired"));
        return;
      }
      wsUrl = buildDirectWebSocketUrl(hostInput(), portInput(), useSsl());
      if (!wsUrl) {
        errorMsg.set(t("pairing.direct.errors.invalidPort"));
        return;
      }
      const p = portInput().trim() || "6789";
      label = `${hostInput().trim()}:${p}`;
    } else {
      const parsed = normalizeDirectUri(uriInput());
      if (!parsed) {
        errorMsg.set(t("pairing.direct.errors.invalidConnection"));
        return;
      }
      if (parsed.kind === "offer") {
        isOffer = true;
      } else {
        wsUrl = parsed.url;
        label = parsed.label;
      }
    }

    saving.set(true);
    try {
      if (isOffer) {
        const parsedOffer = QrCodec.parsePairingLink(uriInput().trim());
        const offerLabel =
          parsedOffer.serverId?.trim() || parsedOffer.endpoint?.trim() || "Remote Host";
        const res = await HostRuntime.pairAndConnect(null, offerLabel, uriInput().trim());
        await refreshDirectoryMirror();
        props.onOpenChange(false);
        props.onAdded?.({ hostId: res.hostId, label: res.label ?? offerLabel });
        return;
      }
      const id = `host_${Date.now()}`;
      await HostRuntime.addHost({
        hostId: id,
        label,
        url: wsUrl!,
        transport: "directWs",
      });
      const pw = passwordInput().trim();
      await HostRuntime.connect(id, pw ? pw : undefined);
      await refreshDirectoryMirror();
      props.onOpenChange(false);
      props.onAdded?.({ hostId: id, label });
    } catch (err) {
      const classified = classifyClientHostError(err);
      const summary = classified.descriptionKey
        ? t(classified.descriptionKey, { hostName: label })
        : classified.detail;
      errorMsg.set(summary || classified.detail);
    } finally {
      saving.set(false);
    }
  };

  const handleSubmitSsh = async () => {
    if (saving()) return;
    errorMsg.set(null);
    if (!sshSupported()) {
      errorMsg.set(t("hosts.form.sshUnavailableBody"));
      return;
    }
    const raw = sshTarget().trim();
    if (!raw) {
      errorMsg.set(t("pairing.remoteSsh.errors.targetRequired"));
      return;
    }
    const uri = validateSshTarget(raw);
    if (!uri) {
      errorMsg.set(t("pairing.remoteSsh.errors.invalidTarget"));
      return;
    }
    saving.set(true);
    try {
      const id = `host_${Date.now()}`;
      const label = uri.replace(/^ssh:\/\//, "");
      await HostRuntime.addHost({
        hostId: id,
        label,
        url: uri,
        transport: "sshTunnel",
      });
      const pw = sshPassword().trim();
      await HostRuntime.connect(id, pw ? pw : undefined);
      await refreshDirectoryMirror();
      props.onOpenChange(false);
      props.onAdded?.({ hostId: id, label });
    } catch (err) {
      const classified = classifyClientHostError(err);
      errorMsg.set(
        t("pairing.remoteSsh.errors.failedToConnect", {
          detail: classified.descriptionKey
            ? t(classified.descriptionKey, { hostName: raw })
            : classified.detail,
        }),
      );
    } finally {
      saving.set(false);
    }
  };

  const handleSubmitLink = async () => {
    if (saving()) return;
    errorMsg.set(null);
    const raw = linkInput().trim();
    if (!raw) {
      errorMsg.set(t("pairing.link.errors.required"));
      return;
    }
    let pairLabel = "Remote Host";
    try {
      const parsed = QrCodec.parsePairingLink(raw);
      pairLabel = parsed.serverId?.trim() || parsed.endpoint?.trim() || "Remote Host";
    } catch (err) {
      const classified = classifyClientHostError(err);
      errorMsg.set(classified.detail || t("pairing.link.errors.invalid"));
      return;
    }
    saving.set(true);
    try {
      const res = await HostRuntime.pairAndConnect(null, pairLabel, raw);
      await refreshDirectoryMirror();
      props.onOpenChange(false);
      props.onAdded?.({ hostId: res.hostId, label: res.label ?? pairLabel });
    } catch (err) {
      const classified = classifyClientHostError(err);
      errorMsg.set(
        (classified.descriptionKey
          ? t(classified.descriptionKey, { hostName: pairLabel })
          : classified.detail) || t("pairing.link.errors.unableToPair"),
      );
    } finally {
      saving.set(false);
    }
  };

  const titleText = () => {
    switch (step()) {
      case "direct":
        return t("pairing.direct.title");
      case "ssh":
        return t("pairing.remoteSsh.title");
      case "link":
        return t("pairing.link.title");
      case "choose":
      default:
        return t("pairing.connectionMethods.title");
    }
  };

  const testIdForStep = () => {
    switch (step()) {
      case "direct":
        return "add-host-modal";
      case "ssh":
        return "add-remote-ssh-host-modal";
      case "link":
        return "pair-link-modal";
      case "choose":
      default:
        return "add-host-method-modal";
    }
  };

  return (
    <>
      {() => {
        const curStep = step();
        const showBack = curStep !== "choose";
        const footer =
          curStep === "choose" ? undefined : (
            <View class="flex-row items-center justify-end gap-2">
              <Button
                testID="add-connection-cancel-btn"
                variant="outline"
                size="sm"
                disabled={saving()}
                onPress={backToChoose}
              >
                {t("pairing.direct.actions.cancel")}
              </Button>
              <Button
                testID={
                  curStep === "direct"
                    ? "direct-connect-submit"
                    : curStep === "ssh"
                      ? "remote-ssh-submit"
                      : "pair-link-submit"
                }
                variant="primary"
                size="sm"
                loading={saving()}
                disabled={saving() || (curStep === "ssh" && !sshSupported())}
                onPress={() => {
                  if (curStep === "direct") void handleSubmitDirect();
                  else if (curStep === "ssh") void handleSubmitSsh();
                  else void handleSubmitLink();
                }}
              >
                <View class="flex-row items-center gap-1.5">
                  <Icon name="link-2" size="sm" tone="primary-foreground" />
                  <Text class="text-xs font-medium text-primary-foreground">
                    {saving()
                      ? curStep === "link"
                        ? t("pairing.link.actions.pairing")
                        : t("pairing.direct.actions.connecting")
                      : curStep === "link"
                        ? t("pairing.link.actions.pair")
                        : t("pairing.direct.actions.connect")}
                  </Text>
                </View>
              </Button>
            </View>
          );

        return (
          <AdaptiveModalSheet
            testID={testIdForStep()}
            open={props.open}
            title={titleText()}
            back={
              showBack ? (
                <IconButton
                  testID="add-connection-back-btn"
                  icon="arrow-left"
                  size="sm"
                  variant="ghost"
                  accessibilityLabel={t("settingsNav.back")}
                  onPress={backToChoose}
                />
              ) : undefined
            }
            footer={footer}
            maxWidth={480}
            height="75%"
            maxHeight="85%"
            onOpenChange={({ open }) => {
              if (!open) closeModal();
            }}
          >
            <View class="gap-4">
              {() => {
                if (curStep === "choose") {
                  return (
                    <SettingsCard>
                      <SettingsDetailRow
                        testID="add-host-method-direct"
                        leading={<Icon name="link-2" size="sm" tone="muted-foreground" />}
                        label={t("pairing.connectionMethods.direct.title")}
                        hint={t("pairing.connectionMethods.direct.description")}
                        onPress={() => {
                          errorMsg.set(null);
                          step.set("direct");
                        }}
                      />
                      <SettingsDetailRow
                        testID="add-host-method-remote-ssh"
                        leading={<Icon name="terminal" size="sm" tone="muted-foreground" />}
                        label={t("pairing.connectionMethods.remoteSsh.title")}
                        hint={t("pairing.connectionMethods.remoteSsh.description")}
                        onPress={() => {
                          errorMsg.set(null);
                          step.set("ssh");
                        }}
                      />
                      <SettingsDetailRow
                        testID="add-host-method-pair-link"
                        leading={<Icon name="clipboard-paste" size="sm" tone="muted-foreground" />}
                        label={t("pairing.connectionMethods.pasteLink.title")}
                        hint={t("pairing.connectionMethods.pasteLink.description")}
                        onPress={() => {
                          errorMsg.set(null);
                          step.set("link");
                        }}
                      />
                    </SettingsCard>
                  );
                }

                if (curStep === "direct") {
                  return (
                    <View class="gap-4">
                      <SegmentedControl
                        testID="add-host-direct-mode"
                        fill
                        size="sm"
                        value={directMode()}
                        items={[
                          {
                            value: "form",
                            label: t("pairing.direct.modes.form"),
                            icon: "form",
                          },
                          {
                            value: "uri",
                            label: t("pairing.direct.modes.uri"),
                            icon: "link",
                          },
                        ]}
                        onChange={({ value }) => {
                          errorMsg.set(null);
                          directMode.set(value === "uri" ? "uri" : "form");
                        }}
                      />

                      {() =>
                        directMode() === "form" ? (
                          <View class="gap-4">
                            <View class="flex-row items-start gap-3">
                              <View class="min-w-0 flex-1">
                                <Field label={t("pairing.direct.fields.host")}>
                                  <Input
                                    testID="direct-host-input"
                                    autoFocus
                                    size="sm"
                                    value={hostInput()}
                                    placeholder="localhost"
                                    disabled={saving()}
                                    onChange={({ value }) => {
                                      hostInput.set(value);
                                      errorMsg.set(null);
                                    }}
                                  />
                                </Field>
                              </View>
                              <View class="w-28">
                                <Field label={t("pairing.direct.fields.port")}>
                                  <Input
                                    testID="direct-port-input"
                                    size="sm"
                                    value={portInput()}
                                    placeholder="6789"
                                    disabled={saving()}
                                    onChange={({ value }) => {
                                      portInput.set(value);
                                      errorMsg.set(null);
                                    }}
                                  />
                                </Field>
                              </View>
                            </View>

                            <Checkbox
                              testID="direct-ssl-checkbox"
                              size="sm"
                              checked={useSsl()}
                              disabled={saving()}
                              onChange={({ checked }) => useSsl.set(checked)}
                            >
                              {t("pairing.direct.fields.useSsl")}
                            </Checkbox>
                          </View>
                        ) : (
                          <Field label={t("pairing.direct.fields.connectionUri")}>
                            <Input
                              testID="direct-uri-input"
                              autoFocus
                              size="sm"
                              value={uriInput()}
                              placeholder="ws://localhost:6789/ws"
                              disabled={saving()}
                              onChange={({ value }) => {
                                uriInput.set(value);
                                errorMsg.set(null);
                              }}
                            />
                          </Field>
                        )
                      }

                      <Field label={t("pairing.direct.fields.password")}>
                        <View class="flex-row items-center gap-1.5">
                          <View class="min-w-0 flex-1">
                            <Input
                              testID="direct-password-input"
                              size="sm"
                              masked={!showPassword()}
                              value={passwordInput()}
                              placeholder={t("pairing.direct.fields.optional")}
                              disabled={saving()}
                              onChange={({ value }) => passwordInput.set(value)}
                            />
                          </View>
                          <IconButton
                            testID="direct-password-reveal"
                            icon={showPassword() ? "eye-off" : "eye"}
                            size="sm"
                            variant="ghost"
                            accessibilityLabel={
                              showPassword()
                                ? t("pairing.direct.passwordVisibility.hide")
                                : t("pairing.direct.passwordVisibility.show")
                            }
                            onPress={() => showPassword.set(!showPassword())}
                          />
                        </View>
                      </Field>

                      {() =>
                        errorMsg() ? (
                          <Alert testID="direct-connection-error" variant="error">
                            {errorMsg()}
                          </Alert>
                        ) : null
                      }
                    </View>
                  );
                }

                if (curStep === "ssh") {
                  return (
                    <View class="gap-4">
                      <Text class="text-xs text-muted-foreground">
                        {t("pairing.remoteSsh.helper")}
                      </Text>

                      {!sshSupported() ? (
                        <Alert testID="remote-ssh-unavailable" variant="warning">
                          {t("hosts.form.sshUnavailableBody")}
                        </Alert>
                      ) : null}

                      <Field label={t("pairing.remoteSsh.fields.target")}>
                        <Input
                          testID="remote-ssh-target-input"
                          autoFocus
                          size="sm"
                          value={sshTarget()}
                          placeholder="ssh://user@host"
                          disabled={saving() || !sshSupported()}
                          onChange={({ value }) => {
                            sshTarget.set(value);
                            errorMsg.set(null);
                          }}
                        />
                      </Field>

                      <Field label={t("pairing.remoteSsh.fields.password")}>
                        <View class="flex-row items-center gap-1.5">
                          <View class="min-w-0 flex-1">
                            <Input
                              testID="remote-ssh-password-input"
                              size="sm"
                              masked={!showSshPassword()}
                              value={sshPassword()}
                              placeholder={t("pairing.remoteSsh.fields.optional")}
                              disabled={saving() || !sshSupported()}
                              onChange={({ value }) => sshPassword.set(value)}
                            />
                          </View>
                          <IconButton
                            testID="remote-ssh-password-reveal"
                            icon={showSshPassword() ? "eye-off" : "eye"}
                            size="sm"
                            variant="ghost"
                            accessibilityLabel={
                              showSshPassword()
                                ? t("pairing.remoteSsh.passwordVisibility.hide")
                                : t("pairing.remoteSsh.passwordVisibility.show")
                            }
                            onPress={() => showSshPassword.set(!showSshPassword())}
                          />
                        </View>
                      </Field>

                      {() =>
                        errorMsg() ? (
                          <Alert testID="remote-ssh-error" variant="error">
                            {errorMsg()}
                          </Alert>
                        ) : null
                      }
                    </View>
                  );
                }

                return (
                  <View class="gap-4">
                    <Text class="text-xs text-muted-foreground">
                      {t("pairing.link.helper")}
                    </Text>

                    <Field label={t("pairing.link.label")}>
                      <Input
                        testID="pair-link-input"
                        autoFocus
                        size="sm"
                        value={linkInput()}
                        placeholder="lyrel://pair#offer=..."
                        disabled={saving()}
                        onChange={({ value }) => {
                          linkInput.set(value);
                          errorMsg.set(null);
                        }}
                      />
                    </Field>

                    {() =>
                      errorMsg() ? (
                        <Alert testID="pair-link-error" variant="error">
                          {errorMsg()}
                        </Alert>
                      ) : null
                    }
                  </View>
                );
              }}
            </View>
          </AdaptiveModalSheet>
        );
      }}
    </>
  );
}
