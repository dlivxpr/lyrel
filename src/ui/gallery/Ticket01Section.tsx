import { signal, Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import { Alert } from "../Alert";
import { AdaptiveModalSheet } from "../AdaptiveModalSheet";
import { DraggableList } from "../DraggableList";
import {
  SettingsAddRow,
  SettingsCard,
  SettingsChoiceRow,
  SettingsCollapsibleRow,
  SettingsDetailHeader,
  SettingsDetailRow,
  SettingsGroup,
  SettingsInfoTip,
  SettingsInput,
  SettingsItemRow,
  SettingsListAndItem,
  SettingsRow,
  SettingsSection,
  SettingsSelect,
  SettingsSwitch,
} from "../settings";
import { Button, SegmentedControl, SteppedSlider } from "../controls";

export function Ticket01Section(): JSX.Element {
  const segment = signal("general");
  const thinking = signal("medium");
  const choice = signal("auto");
  const selectedItem = signal<string | null>("alpha");
  const ordered = signal([{ id: "first", title: "First item" }, { id: "second", title: "Second item" }]);
  const modalOpen = signal(false);
  const selected = () => segment();
  const alertVariants = ["info", "success", "warning", "danger", "neutral"] as const;
  const alertDensities = ["xs", "sm", "md", "lg"] as const;
  const splitItems = [
    { id: "alpha", title: "Alpha" },
    { id: "beta", title: "Beta" },
  ] as const;
  return <View testID="gallery-ticket01" class="gap-3">
    <Text role="header" class="text-sm font-semibold text-foreground">{t("gallery.ticket01.title")}</Text>
    <SegmentedControl testID="gallery-segment-track" accessibilityLabel={t("gallery.ticket01.title")} value={selected()} onChange={({ value }) => segment.set(value)} fill items={[{ value: "general", label: t("gallery.ticket01.general"), tooltip: t("gallery.ticket01.generalTooltip") }, { value: "advanced", label: t("gallery.ticket01.advanced") }]} />
    <SegmentedControl testID="gallery-segment-pills" variant="pills" value={selected()} onChange={({ value }) => segment.set(value)} items={[{ value: "general", label: t("gallery.ticket01.general") }, { value: "advanced", label: t("gallery.ticket01.advanced"), disabled: true }]} />
    <View class="gap-1.5 rounded-lg border border-border bg-card p-3">
      <Text class="text-xs font-medium text-muted-foreground">{t("gallery.ticket01.steppedSlider")}</Text>
      <SteppedSlider
        testID="gallery-stepped-slider"
        accessibilityLabel={t("gallery.ticket01.steppedSlider")}
        value={thinking()}
        onChange={({ value }) => thinking.set(value)}
        options={[
          { value: "low", label: t("gallery.ticket01.stepLow"), testID: "gallery-step-low" },
          { value: "medium", label: t("gallery.ticket01.stepMedium"), testID: "gallery-step-medium" },
          { value: "high", label: t("gallery.ticket01.stepHigh"), testID: "gallery-step-high" },
          { value: "max", label: t("gallery.ticket01.stepMax"), testID: "gallery-step-max" },
        ]}
      />
    </View>
    <SettingsGroup>
      <SettingsSection title={t("gallery.ticket01.settingsPrimitives")} info={t("gallery.ticket01.infoTip")}>
        <SettingsCard title={t("gallery.ticket01.card")}>
          <SettingsRow title={t("gallery.ticket01.intrinsic")} description={t("gallery.ticket01.compactControl")} control={<Button size="sm">{t("gallery.ticket01.action")}</Button>} />
          <SettingsRow title={t("gallery.ticket01.fill")} controlLayout="fill" control={<Button>{t("gallery.ticket01.fillAction")}</Button>} />
          <SettingsRow title={t("gallery.ticket01.paired")} controlLayout="paired" control={<Button variant="outline">{t("gallery.ticket01.one")}</Button>}><Button variant="outline">{t("gallery.ticket01.two")}</Button></SettingsRow>
          <SettingsRow title={t("gallery.ticket01.stacked")} controlLayout="stacked" control={<Button variant="outline">{t("gallery.ticket01.controlBelow")}</Button>} />
          <SettingsSwitch label={t("gallery.ticket01.enabled")} checked />
          <SettingsChoiceRow value="auto" label={t("gallery.ticket01.general")} hint={t("gallery.ticket01.compactControl")} selected={choice() === "auto"} onSelect={(val) => choice.set(val)} />
          <SettingsSelect label={t("gallery.ticket01.select")} items={[{ value: "one", title: t("gallery.ticket01.one") }, { value: "two", title: t("gallery.ticket01.two") }]} defaultValue="one" />
          <SettingsInput label={t("gallery.ticket01.input")} defaultValue={t("gallery.ticket01.example")} />
          <SettingsDetailRow label={t("gallery.ticket01.status")} value={t("gallery.ticket01.ready")} />
          <SettingsItemRow title={t("gallery.ticket01.input")} detail={t("gallery.ticket01.example")} icon="folder" />
          <SettingsAddRow label={t("gallery.ticket01.action")} onPress={() => { }} />
          <SettingsCollapsibleRow title={t("gallery.ticket01.status")}><Text class="px-4 py-2 text-sm text-muted-foreground">{t("gallery.ticket01.infoTip")}</Text></SettingsCollapsibleRow>
        </SettingsCard>
        <SettingsDetailHeader title={t("gallery.ticket01.status")} description={t("gallery.ticket01.infoTip")} />
        <SettingsInfoTip>{t("gallery.ticket01.infoTip")}</SettingsInfoTip>
      </SettingsSection>
    </SettingsGroup>
    <View class="h-56 overflow-hidden rounded-lg border border-border bg-background">
      <SettingsListAndItem
        testID="gallery-settings-list-and-item"
        listKey="gallery-split"
        title={t("gallery.ticket01.settingsSplit")}
        list={
          <SettingsCard>
            {splitItems.map((entry) => (
              <SettingsItemRow
                testID={`gallery-split-row-${entry.id}`}
                title={entry.title}
                selected={selectedItem() === entry.id}
                onPress={() => selectedItem.set(entry.id)}
              />
            ))}
          </SettingsCard>
        }
        item={
          selectedItem()
            ? {
                key: selectedItem()!,
                page: (
                  <SettingsCard>
                    <SettingsDetailRow
                      label={t("gallery.ticket01.settingsSplitDetail", { item: selectedItem()! })}
                      value={t("gallery.ticket01.ready")}
                    />
                  </SettingsCard>
                ),
              }
            : null
        }
        onBack={() => selectedItem.set(null)}
      />
    </View>
    <View class="gap-1">
      {alertVariants.flatMap((variant) => alertDensities.map((density) => (
        <Alert
          testID={`gallery-alert-${variant}-${density}`}
          variant={variant}
          density={density}
          title={t("gallery.ticket01.alertTitle")}
          dismissible={variant === "success" && density === "sm"}
          onDismiss={() => { }}
        >
          <Text>{t("gallery.ticket01.alertBody")}</Text>
        </Alert>
      )))}
    </View>
    <DraggableList accessibilityLabel={t("gallery.ticket01.reorderable")} testID="gallery-draggable-list" items={ordered()} onReorder={({ items }) => ordered.set(items)} renderItem={(item) => <Text class="text-sm text-foreground">{item.title}</Text>} />
    <Button testID="gallery-open-adaptive-modal" onPress={() => modalOpen.set(true)}>{t("gallery.ticket01.openAdaptiveModal")}</Button>
    <AdaptiveModalSheet testID="gallery-adaptive-modal" open={modalOpen()} title={t("gallery.ticket01.adaptiveTitle")} description={t("gallery.ticket01.adaptiveDescription")} onOpenChange={({ open }) => modalOpen.set(open)} footer={<Button onPress={() => modalOpen.set(false)}>{t("gallery.ticket01.done")}</Button>}><Text class="text-sm text-foreground">{t("gallery.ticket01.modalContents")}</Text></AdaptiveModalSheet>
  </View>;
}
