import { Scroll, Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import type { PluginUpdateProposalDto } from "lyrel-native";
import { Badge, Button, Dialog, Separator, Sheet, Surface } from "../../ui";

export interface PluginGitUpdateDialogProps {
  testBase: string;
  isMobile: boolean;
  btnSize: "sm" | "md";
  open: boolean;
  applyBusy: boolean;
  proposals: readonly PluginUpdateProposalDto[];
  onCancel: () => void;
  onApply: () => void;
}

export function PluginGitUpdateDialog(props: PluginGitUpdateDialogProps): JSX.Element {
  const renderBody = (): JSX.Element => (
    <View testID={`${props.testBase}-update-dialog-body`} class="gap-3 p-4">
      <View class="gap-1">
        <Text role="header" class="text-sm font-semibold text-foreground">
          {t("plugins.settings.updateDialogTitle")}
        </Text>
        <Text class="text-xs text-muted-foreground">
          {t("plugins.settings.updateDialogDesc")}
        </Text>
      </View>

      <Separator />

      <Scroll class="max-h-72">
        <View class="gap-2">
          {() =>
            props.proposals.map((proposal) => (
              <Surface
                testID={`${props.testBase}-update-proposal-${proposal.pluginId}`}
                variant="muted"
                bordered
                radius="md"
                class="gap-1.5 p-3"
              >
                <View class="flex-row flex-wrap items-center justify-between gap-2">
                  <Text class="text-sm font-semibold text-foreground">{proposal.pluginId}</Text>
                  <Badge
                    variant={proposal.clientBundleChanged ? "warning" : "outline"}
                    size="sm"
                  >
                    {proposal.clientBundleChanged
                      ? t("plugins.settings.updateClientBundleChanged")
                      : t("plugins.settings.updateClientBundleUnchanged")}
                  </Badge>
                </View>
                <Text class="font-mono text-xs text-muted-foreground">{proposal.source}</Text>
                <Text class="text-xs text-foreground tabular-nums">
                  {`${proposal.currentVersion ?? "—"} → ${proposal.targetVersion ?? "—"} · ${proposal.currentRef ?? "—"} → ${proposal.targetRef ?? "—"}`}
                </Text>
                {proposal.summary ? (
                  <Text class="text-xs text-muted-foreground">{proposal.summary}</Text>
                ) : null}
              </Surface>
            ))
          }
        </View>
      </Scroll>

      <View class="flex-row flex-wrap items-center justify-end gap-2 pt-1">
        <Button
          testID={`${props.testBase}-update-cancel-btn`}
          variant="outline"
          size={props.btnSize}
          disabled={props.applyBusy}
          onPress={() => props.onCancel()}
        >
          {t("plugins.settings.updateCancelAction")}
        </Button>
        <Button
          testID={`${props.testBase}-update-apply-btn`}
          variant="primary"
          size={props.btnSize}
          loading={props.applyBusy}
          disabled={props.applyBusy || props.proposals.length === 0}
          onPress={() => props.onApply()}
        >
          {props.applyBusy
            ? t("plugins.settings.updateApplying")
            : t("plugins.settings.updateApplyAction")}
        </Button>
      </View>
    </View>
  );

  return (
    <View>
      {() =>
        props.isMobile ? (
          <Sheet
            testID={`${props.testBase}-update-dialog`}
            open={props.open}
            side="bottom"
            detents={["medium", "large"]}
            grabber
            closeOnEscape={!props.applyBusy}
            closeOnBackdropPress={!props.applyBusy}
            closeOnSwipe={!props.applyBusy}
            autoFocus
            class="rounded-t-xl border border-border-accent bg-surface-0"
            backdropClass="bg-overlay-backdrop"
            accessibilityLabel={t("plugins.settings.updateDialogTitle")}
            onOpenChange={({ open }) => {
              if (!open) props.onCancel();
            }}
          >
            {renderBody()}
          </Sheet>
        ) : (
          <Dialog
            testID={`${props.testBase}-update-dialog`}
            open={props.open}
            closeOnEscape={!props.applyBusy}
            closeOnBackdropPress={!props.applyBusy}
            autoFocus
            class="max-w-xl rounded-xl border border-border-accent bg-surface-0 shadow-lg"
            backdropClass="bg-overlay-backdrop"
            accessibilityLabel={t("plugins.settings.updateDialogTitle")}
            onOpenChange={({ open }) => {
              if (!open) props.onCancel();
            }}
          >
            {renderBody()}
          </Dialog>
        )
      }
    </View>
  );
}
