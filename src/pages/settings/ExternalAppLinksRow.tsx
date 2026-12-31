import { cleanup, signal, type JSX } from "nsh";
import { t } from "nsh/i18n";
import { Button, SettingsRow } from "../../ui";
import {
  listApprovedExternalSchemes,
  resetApprovedExternalSchemes,
} from "./settings_preferences";

export interface ExternalAppLinksRowProps {
  /** Optional explicit loader/reset overrides for tests. */
  readonly loadSchemes?: () => Promise<string[]>;
  readonly resetSchemes?: () => Promise<void>;
}

/**
 * General -> External app links row (`settings-external-app-links-row`).
 * Displays approved custom URL schemes and lets the user reset approvals.
 */
export function ExternalAppLinksRow(props: ExternalAppLinksRowProps = {}): JSX.Element {
  const schemes = signal<string[] | null>(null);
  const resetting = signal(false);
  const error = signal<string | null>(null);
  let disposed = false;

  cleanup(() => {
    disposed = true;
  });

  const refresh = async () => {
    try {
      const list = await (props.loadSchemes ?? listApprovedExternalSchemes)();
      if (!disposed) {
        schemes.set(list);
        error.set(null);
      }
    } catch {
      if (!disposed) {
        error.set(t("settings.general.externalAppLinks.loadFailed"));
      }
    }
  };

  queueMicrotask(() => {
    void refresh();
  });

  const handleReset = async () => {
    if (resetting()) return;
    resetting.set(true);
    error.set(null);
    try {
      await (props.resetSchemes ?? resetApprovedExternalSchemes)();
      if (!disposed) {
        schemes.set([]);
      }
    } catch {
      if (!disposed) {
        error.set(t("settings.general.externalAppLinks.resetFailed"));
      }
    } finally {
      if (!disposed) {
        resetting.set(false);
      }
    }
  };

  return (
    <SettingsRow
      testID="settings-external-app-links-row"
      label={t("settings.general.externalAppLinks.label")}
      hint={
        (schemes() ?? []).length > 0
          ? t("settings.general.externalAppLinks.allowed", {
              schemes: (schemes() ?? []).join(", "),
            })
          : t("settings.general.externalAppLinks.empty")
      }
      error={error()}
      control={
        <Button
          testID="settings-external-app-links-reset"
          variant="secondary"
          size="sm"
          loading={resetting()}
          disabled={schemes() === null || (schemes() ?? []).length === 0 || resetting()}
          onPress={() => void handleReset()}
        >
          {t("settings.general.externalAppLinks.reset")}
        </Button>
      }
    />
  );
}
