import { Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import {
  closeMobileSheet,
  mobileSheets,
  pushMobileSheet,
  type MobileSheetEntry,
} from "../store";
import {
  Badge,
  Button,
  currentDensity,
  IconButton,
  Separator,
  Sheet,
  Surface,
} from "../ui";
import { RealtimeVoicePanel, voiceSessionStore } from "../voice";

function isVoiceSheetEntry(entry: MobileSheetEntry): boolean {
  return (
    entry.kind === "sheetTab" &&
    entry.target?.kind === "custom" &&
    entry.target.key === "realtime-voice"
  );
}

/**
 * Renders the single global mobile **Sheet** stack, supporting both regular
 * modal sheets and transient **Sheet tab** views (e.g. **Subagent** or file
 * preview) that stay strictly outside the persistent `Tab` switcher / `DockArea`.
 */
export function MobileSheetStack(): JSX.Element {
  const density = () => currentDensity();

  const renderEntryBody = (entry: MobileSheetEntry, index: number): JSX.Element => {
    if (isVoiceSheetEntry(entry)) {
      return (
        <RealtimeVoicePanel
          testID={`mobile-sheet-content-${entry.id}`}
          store={voiceSessionStore}
          variant="sheet"
          onClose={() => {
            closeMobileSheet(entry.id);
            void voiceSessionStore.closePanel("sheet_closed");
          }}
        />
      );
    }
    const isTab = entry.kind === "sheetTab";
    return (
      <View
        testID={`mobile-sheet-content-${entry.id}`}
        class="gap-4 px-4 pb-6 pt-2"
      >
        <View
          class="flex-row items-center justify-between gap-3"
          style={{ minHeight: density().rows.default }}
        >
          <View class="min-w-0 flex-1 flex-row flex-wrap items-center gap-2">
            <Text role="header" class="text-base font-semibold text-foreground">
              {entry.title}
            </Text>
            {isTab ? (
              <Badge testID={`mobile-sheet-tab-badge-${entry.id}`} variant="secondary" size="sm">
                {t("mobile.sheet.tabBadge")}
              </Badge>
            ) : null}
          </View>
          <IconButton
            testID={`mobile-sheet-close-${entry.id}`}
            icon="x"
            size="md"
            variant="ghost"
            accessibilityLabel={t("mobile.actions.closeSheet")}
            onPress={() => closeMobileSheet(entry.id)}
          />
        </View>

        <Text class="text-base text-muted-foreground">
          {entry.description ??
            (isTab
              ? entry.target?.kind === "filePreview"
                ? t("mobile.sheet.filePreviewDesc")
                : t("mobile.sheet.subagentDesc")
              : t("mobile.sheet.detailsDesc"))}
        </Text>

        {isTab ? (
          <Surface variant="muted" class="gap-2 p-3">
            <Text class="text-base font-medium text-foreground">
              {entry.target?.kind === "filePreview"
                ? entry.target.path
                : entry.target?.kind === "subagent"
                  ? entry.target.subagentId
                  : entry.target?.key}
            </Text>
            {entry.target?.kind === "filePreview" && entry.target.snippet ? (
              <Text class="text-base text-muted-foreground">{entry.target.snippet}</Text>
            ) : null}
            {entry.target?.kind === "subagent" && entry.target.summary ? (
              <Text class="text-base text-muted-foreground">{entry.target.summary}</Text>
            ) : null}
            <Text testID={`mobile-sheet-transient-hint-${entry.id}`} class="text-base text-muted-foreground">
              {t("mobile.sheet.transientHint")}
            </Text>
          </Surface>
        ) : null}

        <Separator />

        <View class="flex-row flex-wrap items-center justify-between gap-2">
          <Text class="text-base text-muted-foreground tabular-nums">
            {t("mobile.sheet.stackDepth", { count: index + 1 })}
          </Text>
          <View class="flex-row flex-wrap items-center gap-2">
            <Button
              testID={`mobile-sheet-push-nested-${entry.id}`}
              variant="outline"
              size="md"
              onPress={() =>
                pushMobileSheet({
                  title: t("mobile.sheet.detailsTitle"),
                  description: t("mobile.sheet.detailsDesc"),
                })
              }
            >
              {t("mobile.sheet.pushNested")}
            </Button>
            <Button
              testID={`mobile-sheet-done-${entry.id}`}
              variant="primary"
              size="md"
              onPress={() => closeMobileSheet(entry.id)}
            >
              {t("mobile.sheet.close")}
            </Button>
          </View>
        </View>
      </View>
    );
  };

  return (
    <View testID="mobile-sheet-stack-host">
      {() =>
        mobileSheets().map((entry, idx) => (
          <Sheet
            testID={`mobile-sheet-${entry.id}`}
            open
            side="bottom"
            detents={entry.detents}
            grabber
            grabberAccessibilityLabel={
              isVoiceSheetEntry(entry)
                ? t("voice.realtime.sheetGrabberLabel")
                : t("mobile.sheet.grabberLabel")
            }
            closeOnEscape
            closeOnBackdropPress
            closeOnSwipe
            autoFocus
            accessibilityLabel={entry.title}
            onOpenChange={({ open }) => {
              if (!open) {
                closeMobileSheet(entry.id);
                if (isVoiceSheetEntry(entry)) {
                  void voiceSessionStore.closePanel("sheet_closed");
                }
              }
            }}
          >
            {renderEntryBody(entry, idx)}
          </Sheet>
        ))
      }
    </View>
  );
}
