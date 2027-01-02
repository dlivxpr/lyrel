import { openUrl, type JSX } from "nsh";
import { t } from "nsh/i18n";
import type { RelayStatusDto, TailscaleStatusDto } from "lyrel-native";
import { SettingsCard, SettingsSection } from "../ui";
import { RelayRow } from "./RelayRow";
import { TailscaleRow } from "./TailscaleRow";

const CONNECTIVITY_DOCS_URL = "https://lyrel.dev/docs/connectivity";

export interface RelayTailscaleCardProps {
  readonly relayStatus: RelayStatusDto | null;
  readonly relayEnabledDraft: boolean;
  readonly relayEndpointDraft: string;
  readonly relayUseTlsDraft: boolean;
  readonly relayPublicUseTlsDraft: boolean;
  readonly relaySaving: boolean;
  readonly relayFormError: string | null;
  readonly relayCopied: boolean;
  readonly relayModalOpen: boolean;
  readonly onOpenRelayModal: () => void;
  readonly onCloseRelayModal: () => void;
  readonly onRelayEnabledChange: (checked: boolean) => void;
  readonly onRelayEndpointChange: (value: string) => void;
  readonly onRelayUseTlsChange: (value: boolean) => void;
  readonly onRelayPublicUseTlsChange: (value: boolean) => void;
  readonly onSaveRelay: () => void;
  readonly onCopyPairingUrl: (url: string) => void;
  readonly tailscaleStatus: TailscaleStatusDto | null;
  readonly tailscaleBusy: boolean;
  readonly tailscaleError: string | null;
  readonly onRefreshTailscale: () => void;
  readonly onSetTailscaleEnabled: (enabled: boolean, confirmed: boolean) => void;
  readonly onCopyTailscaleAddress: (address: string) => void;
}

/** Ways-to-connect settings card combining Relay and Tailscale transport rows. */
export function RelayTailscaleCard(props: RelayTailscaleCardProps): JSX.Element {
  return (
    <SettingsSection
      title={t("devices.waysToConnect")}
      linkLabel={t("devices.docs")}
      onLinkPress={() => {
        void openUrl(CONNECTIVITY_DOCS_URL).catch(() => {});
      }}
    >
      <SettingsCard testID="devices-connectivity-card">
        <RelayRow
          status={props.relayStatus}
          enabledDraft={props.relayEnabledDraft}
          endpointDraft={props.relayEndpointDraft}
          useTlsDraft={props.relayUseTlsDraft}
          publicUseTlsDraft={props.relayPublicUseTlsDraft}
          saving={props.relaySaving}
          formError={props.relayFormError}
          copied={props.relayCopied}
          modalOpen={props.relayModalOpen}
          onOpenModal={props.onOpenRelayModal}
          onCloseModal={props.onCloseRelayModal}
          onEnabledChange={props.onRelayEnabledChange}
          onEndpointChange={props.onRelayEndpointChange}
          onUseTlsChange={props.onRelayUseTlsChange}
          onPublicUseTlsChange={props.onRelayPublicUseTlsChange}
          onSave={props.onSaveRelay}
          onCopyPairingUrl={props.onCopyPairingUrl}
        />
        <TailscaleRow
          status={props.tailscaleStatus}
          busy={props.tailscaleBusy}
          error={props.tailscaleError}
          onRefresh={props.onRefreshTailscale}
          onSetEnabled={props.onSetTailscaleEnabled}
          onCopyAddress={props.onCopyTailscaleAddress}
        />
      </SettingsCard>
    </SettingsSection>
  );
}
