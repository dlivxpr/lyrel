import { Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import { AdaptiveModalSheet, Badge, Button, Icon, Separator } from "../ui";
import { CHANGELOG_ENTRIES, type ChangelogEntry } from "./changelog";

export interface ChangelogModalProps {
  readonly open: boolean;
  readonly currentVersion?: string | null;
  readonly entries?: readonly ChangelogEntry[];
  readonly testID?: string;
  readonly onOpenChange: (event: { open: boolean; reason: string }) => void;
}

/**
 * Paseo-aligned **What's new** changelog modal sheet.
 * Renders body content directly inside `AdaptiveModalSheet` (no nested `Scroll`).
 */
export function ChangelogModal(props: ChangelogModalProps): JSX.Element {
  const baseId = () => props.testID ?? "settings-about-section";
  const normalizedCurrent = () =>
    (props.currentVersion ?? "").replace(/^v/i, "").trim();

  return (
    <AdaptiveModalSheet
      testID={`${baseId()}-changelog-sheet`}
      open={props.open}
      title={t("changelog.title")}
      leading={<Icon name="gift" size="md" tone="muted-foreground" />}
      maxWidth={620}
      height="80%"
      onOpenChange={props.onOpenChange}
      footer={
        <View class="flex-row justify-end">
          <Button
            testID={`${baseId()}-changelog-close-btn`}
            variant="outline"
            size="sm"
            onPress={() => props.onOpenChange({ open: false, reason: "closeButton" })}
          >
            {t("ui.dismiss")}
          </Button>
        </View>
      }
    >
      <View testID={`${baseId()}-changelog`} class="gap-6">
        {(props.entries ?? CHANGELOG_ENTRIES).map((entry, idx) => {
          const isCurrent =
            normalizedCurrent().length > 0 &&
            entry.version.replace(/^v/i, "") === normalizedCurrent();
          return (
            <View
              testID={`${baseId()}-changelog-${entry.version}`}
              class="gap-2.5"
            >
              {idx > 0 ? <Separator /> : null}
              <View class="flex-row items-center justify-between gap-2 pb-1">
                <View class="flex-row items-center gap-2">
                  <Text class="text-base font-medium text-foreground">
                    {entry.version}
                  </Text>
                  {isCurrent ? (
                    <Badge variant="secondary" size="sm">
                      {t("changelog.installed")}
                    </Badge>
                  ) : null}
                </View>
                <Text class="font-mono text-xs text-muted-foreground tabular-nums">
                  {entry.date}
                </Text>
              </View>
              <Text class="text-sm font-medium text-foreground">
                {entry.title}
              </Text>
              <Text class="text-xs text-muted-foreground">{entry.summary}</Text>
              <View class="gap-1.5 pt-1">
                {entry.highlights.map((bullet) => (
                  <View class="flex-row items-start gap-2">
                    <View class="mt-1.5 size-1 shrink-0 rounded-full bg-muted-foreground" />
                    <Text class="min-w-0 flex-1 text-xs text-foreground">
                      {bullet}
                    </Text>
                  </View>
                ))}
              </View>
            </View>
          );
        })}
      </View>
    </AdaptiveModalSheet>
  );
}
