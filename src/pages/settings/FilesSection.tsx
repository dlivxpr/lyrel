import { signal, Storage, Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import { Button, Select, SettingsCard, SettingsRow, SettingsSection } from "../../ui";

const FILE_ASSOCIATIONS_STORAGE_KEY = "lyrel.filePanels.associations.v1";

export interface FilePanelAssociationRow {
  readonly selectorKey: string;
  readonly associatedPanelId: string | null;
  readonly candidates: readonly { readonly id: string; readonly label: string }[];
}

export interface FilesSectionProps {
  /** Optional explicit rows for tests/callers. */
  readonly rows?: readonly FilePanelAssociationRow[];
}

/**
 * Chat & Panes -> Files section (`settings.files`).
 * Shows remembered file-panel associations when multiple plugin panels claim a file type,
 * or an honest empty card otherwise.
 */
export function FilesSection(props: FilesSectionProps = {}): JSX.Element {
  const storedRows = signal<FilePanelAssociationRow[]>([]);

  if (props.rows === undefined) {
    void Storage.getItem(FILE_ASSOCIATIONS_STORAGE_KEY)
      .then((raw) => {
        if (!raw) return;
        const parsed = JSON.parse(raw) as unknown;
        if (!Array.isArray(parsed)) return;
        storedRows.set(
          parsed.filter(
            (r): r is FilePanelAssociationRow =>
              Boolean(r) && typeof r === "object" && typeof (r as FilePanelAssociationRow).selectorKey === "string",
          ),
        );
      })
      .catch(() => {});
  }

  const activeRows = () => props.rows ?? storedRows();

  const persistRows = (next: FilePanelAssociationRow[]) => {
    storedRows.set(next);
    void Storage.setItem(FILE_ASSOCIATIONS_STORAGE_KEY, JSON.stringify(next)).catch(() => {});
  };

  const handleChoose = (selectorKey: string, panelId: string) => {
    const next = activeRows().map((row) =>
      row.selectorKey === selectorKey ? { ...row, associatedPanelId: panelId } : row,
    );
    persistRows(next);
  };

  const handleAskAgain = (selectorKey: string) => {
    const next = activeRows().map((row) =>
      row.selectorKey === selectorKey ? { ...row, associatedPanelId: null } : row,
    );
    persistRows(next);
  };

  return (
    <SettingsSection testID="file-panel-settings" title={t("settings.files.title")}>
      <SettingsCard testID="file-panel-settings-card">
        {() => {
          const rows = activeRows();
          if (rows.length === 0) {
            return (
              <View class="px-4 py-3.5">
                <Text class="text-xs text-muted-foreground">
                  {t("settings.files.empty")}
                </Text>
              </View>
            );
          }
          return rows.map((row) => (
            <SettingsRow
              testID={`file-panel-settings-row-${row.selectorKey}`}
              label={row.selectorKey}
              control={
                <View class="flex-row flex-wrap items-center gap-2">
                  <Select
                    size="sm"
                    presentation="auto"
                    value={row.associatedPanelId}
                    placeholder={t("settings.files.askEveryTime")}
                    disabled={row.candidates.length === 0}
                    accessibilityLabel={row.selectorKey}
                    items={row.candidates.map((c) => ({ value: c.id, title: c.label }))}
                    onChange={({ value }) => {
                      if (value) handleChoose(row.selectorKey, value);
                    }}
                  />
                  <Button
                    variant="outline"
                    size="sm"
                    disabled={row.associatedPanelId === null}
                    accessibilityLabel={t("settings.files.askAgainFor", {
                      label: row.selectorKey,
                    })}
                    onPress={() => handleAskAgain(row.selectorKey)}
                  >
                    {t("settings.files.askAgain")}
                  </Button>
                </View>
              }
            />
          ));
        }}
      </SettingsCard>
    </SettingsSection>
  );
}
