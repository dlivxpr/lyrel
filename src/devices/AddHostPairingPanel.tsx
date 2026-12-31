import { effect, signal, Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import type { ParsedPairingLinkDto } from "lyrel-native";
import { consumePendingExternalAction, pendingExternalAction } from "../router";
import { parseClientError } from "../runtime/errors";
import { Alert, Badge, Button, Field, Input, SettingsCard, SettingsSection } from "../ui";
import { defaultPairingClient, type PairingClient } from "./api";
import {
  classifySecurityRejection,
  redactSecretsInMessage,
  type SecurityRejectionInfo,
} from "./permissions";
import { SecurityRejectionAlert } from "./SecurityRejectionAlert";

/** Props for [`AddHostPairingPanel`]. */
export interface AddHostPairingPanelProps {
  /** Optional pairing client adapter (defaults to live `lyrel-native`, `Clipboard`, and `Picker`). */
  client?: PairingClient;
  /** Optional callback fired after successful pairing & admission. */
  onPaired?: (hostId: string, label: string) => void | Promise<void>;
  /** Optional stable test identifier. */
  testID?: string;
}

/**
 * Cross-platform Add **Host** / Pair **Device** panel supporting:
 * - Pasting a **Pairing invitation** link or `lyrel://` / `paseo://` deep link
 * - Picking a QR code image (decoded locally via `QrCodec.decodeQrImageBase64`)
 * - Mobile native camera scanning via `QrScanner.scanPairingQr()` with graceful fallback
 * - Anti-downgrade & pinning rejection security alert (`1008` / `4002` / `4003` / pin mismatch)
 */
export function AddHostPairingPanel(props: AddHostPairingPanelProps): JSX.Element {
  const client = () => props.client ?? defaultPairingClient;
  const linkDraft = signal("");
  const labelDraft = signal("");
  const parsedPreview = signal<ParsedPairingLinkDto | null>(null);
  const busy = signal(false);
  const decodingImage = signal(false);
  const scanning = signal(false);
  const inlineError = signal<string | null>(null);
  const statusNotice = signal<string | null>(null);
  const scannerFallback = signal(false);
  const securityRejection = signal<SecurityRejectionInfo | null>(null);

  const handleFailure = (err: unknown) => {
    const rejection = classifySecurityRejection(err);
    if (rejection) {
      securityRejection.set(rejection);
      inlineError.set(null);
      return;
    }
    const parsed = parseClientError(err);
    inlineError.set(redactSecretsInMessage(parsed.message));
  };

  const handleInspectLink = () => {
    const raw = linkDraft().trim();
    if (!raw) {
      inlineError.set(t("devices.pairing.linkRequired"));
      return;
    }
    inlineError.set(null);
    statusNotice.set(null);
    securityRejection.set(null);
    try {
      const parsed = client().parsePairingLink(raw);
      parsedPreview.set(parsed);
    } catch (err) {
      parsedPreview.set(null);
      handleFailure(err);
    }
  };

  // Consume validated `lyrel://pair` / `paseo://pair` invitations into the preview form
  // while keeping enrollment strictly user-confirmed.
  effect(() => {
    const pending = pendingExternalAction();
    if (!pending || pending.kind !== "pair-invite") return;
    queueMicrotask(() => {
      const consumed = consumePendingExternalAction();
      if (!consumed || consumed.kind !== "pair-invite") return;
      linkDraft.set(consumed.rawUrl);
      handleInspectLink();
    });
  });

  const handlePair = async () => {
    if (busy()) return;
    const raw = linkDraft().trim();
    if (!raw) {
      inlineError.set(t("devices.pairing.linkRequired"));
      return;
    }
    busy.set(true);
    inlineError.set(null);
    statusNotice.set(null);
    securityRejection.set(null);
    try {
      const parsed = client().parsePairingLink(raw);
      parsedPreview.set(parsed);
      const label = labelDraft().trim() || parsed.serverId || parsed.endpoint || "Remote Host";
      const result = await client().pairAndConnect(null, label, raw);
      statusNotice.set(
        t("devices.pairing.pairedSuccess", {
          label: result.label,
          transport: result.transport,
        }),
      );
      linkDraft.set("");
      parsedPreview.set(null);
      await props.onPaired?.(result.hostId, result.label);
    } catch (err) {
      handleFailure(err);
    } finally {
      busy.set(false);
    }
  };

  const handlePickQrImage = async () => {
    if (decodingImage() || busy()) return;
    decodingImage.set(true);
    inlineError.set(null);
    statusNotice.set(null);
    securityRejection.set(null);
    try {
      const picked = await client().pickQrImageBase64();
      if (!picked) {
        statusNotice.set(t("devices.pairing.imageDecodeEmpty"));
        return;
      }
      const decodedLink = client().decodeQrImageBase64(picked.imageB64);
      linkDraft.set(decodedLink);
      const parsed = client().parsePairingLink(decodedLink);
      parsedPreview.set(parsed);
      statusNotice.set(t("devices.pairing.imageDecodeSuccess"));
    } catch (err) {
      handleFailure(err);
    } finally {
      decodingImage.set(false);
    }
  };

  const handleScanCamera = async () => {
    if (scanning() || busy()) return;
    inlineError.set(null);
    statusNotice.set(null);
    securityRejection.set(null);
    if (!client().isScannerAvailable()) {
      scannerFallback.set(true);
      return;
    }
    scanning.set(true);
    try {
      const parsed = await client().scanPairingQr();
      scannerFallback.set(false);
      parsedPreview.set(parsed);
      linkDraft.set(parsed.connectUrl);
      statusNotice.set(t("devices.pairing.imageDecodeSuccess"));
    } catch (err) {
      const parsedErr = parseClientError(err);
      const lower = parsedErr.message.toLowerCase();
      if (
        parsedErr.code === "ERR_FEATURE_UNAVAILABLE_ON_PLATFORM" ||
        parsedErr.code === "ERR_ACCESS_DENIED" ||
        lower.includes("permission") ||
        lower.includes("denied") ||
        lower.includes("unavailable")
      ) {
        scannerFallback.set(true);
      } else {
        handleFailure(err);
      }
    } finally {
      scanning.set(false);
    }
  };

  return (
    <View testID={props.testID ?? "devices-add-host-pairing"}>
      <SettingsSection title={t("devices.pairing.heading")} info={t("devices.pairing.desc")}>
        {() => {
          const rejection = securityRejection();
          return rejection ? (
            <SecurityRejectionAlert
              rejection={rejection}
              onDismiss={() => securityRejection.set(null)}
            />
          ) : null;
        }}

        {() =>
          scannerFallback() ? (
            <Alert
              testID="devices-scanner-fallback-banner"
              variant="warning"
              density="sm"
              title={t("devices.pairing.scannerFallbackTitle")}
              description={t("devices.pairing.scannerFallbackBody")}
            />
          ) : null
        }

        {() =>
          statusNotice() ? (
            <Alert
              testID="devices-pairing-status-notice"
              variant="success"
              density="xs"
              description={statusNotice()!}
            />
          ) : null
        }

        <SettingsCard>
          <View class="gap-3 p-4">
            <Text class="text-xs text-muted-foreground">{t("devices.pairing.desc")}</Text>

            <View class="gap-2.5">
              <Field
                label={t("devices.pairing.linkLabel")}
                error={inlineError() ?? undefined}
                loading={busy()}
                onSubmit={handlePair}
              >
                <Input
                  testID="devices-pairing-link-input"
                  size="sm"
                  value={linkDraft()}
                  placeholder={t("devices.pairing.linkPlaceholder")}
                  onChange={({ value }) => {
                    linkDraft.set(value);
                    inlineError.set(null);
                  }}
                />
              </Field>

              <Field label={t("devices.pairing.hostLabel")}>
                <Input
                  testID="devices-pairing-host-label-input"
                  size="sm"
                  value={labelDraft()}
                  placeholder={t("devices.pairing.hostLabelPlaceholder")}
                  onChange={({ value }) => labelDraft.set(value)}
                />
              </Field>
            </View>

            <View class="flex-row flex-wrap items-center gap-2">
              <Button
                testID="devices-pair-connect-btn"
                variant="primary"
                size="sm"
                loading={busy()}
                disabled={busy()}
                onPress={() => void handlePair()}
              >
                {busy() ? t("devices.pairing.pairing") : t("devices.pairing.pairAction")}
              </Button>
              <Button
                testID="devices-inspect-link-btn"
                variant="outline"
                size="sm"
                disabled={busy()}
                onPress={handleInspectLink}
              >
                {t("devices.pairing.parseAction")}
              </Button>
              <Button
                testID="devices-pick-qr-image-btn"
                variant="outline"
                size="sm"
                loading={decodingImage()}
                disabled={decodingImage() || busy()}
                onPress={() => void handlePickQrImage()}
              >
                {decodingImage()
                  ? t("devices.pairing.decodingImage")
                  : t("devices.pairing.pickImageAction")}
              </Button>
              <Button
                testID="devices-scan-camera-btn"
                variant="secondary"
                size="sm"
                loading={scanning()}
                disabled={scanning() || busy()}
                onPress={() => void handleScanCamera()}
              >
                {scanning()
                  ? t("devices.pairing.scanningCamera")
                  : t("devices.pairing.scanCameraAction")}
              </Button>
            </View>

            {() => {
              const preview = parsedPreview();
              if (!preview) return null;
              return (
                <View
                  testID="devices-pairing-preview"
                  class="gap-1.5 rounded-lg border border-border bg-surface-0 p-3"
                >
                  <View class="flex-row flex-wrap items-center justify-between gap-2">
                    <Text class="text-xs font-semibold text-foreground">
                      {t("devices.pairing.previewHeading")}
                    </Text>
                    {preview.minimumSecurityMode === "protected" ? (
                      <Badge variant="success" size="sm">
                        {t("devices.invitations.securityBadge")}
                      </Badge>
                    ) : null}
                  </View>
                  <Text class="text-xs text-muted-foreground">
                    {t("devices.pairing.previewKind", { kind: preview.kind })}
                  </Text>
                  <Text class="text-xs text-muted-foreground">
                    {t("devices.pairing.previewTransport", {
                      transport: preview.recommendedTransport,
                    })}
                  </Text>
                  {preview.minimumSecurityMode ? (
                    <Text class="text-xs text-muted-foreground">
                      {t("devices.pairing.previewSecurity", {
                        security: preview.minimumSecurityMode,
                      })}
                    </Text>
                  ) : null}
                  {preview.serverId ? (
                    <Text class="font-mono text-xs text-muted-foreground">
                      {t("devices.pairing.previewServer", { serverId: preview.serverId })}
                    </Text>
                  ) : null}
                  {preview.endpoint ? (
                    <Text class="font-mono text-xs text-muted-foreground">
                      {t("devices.pairing.previewEndpoint", { endpoint: preview.endpoint })}
                    </Text>
                  ) : null}
                </View>
              );
            }}
          </View>
        </SettingsCard>
      </SettingsSection>
    </View>
  );
}
