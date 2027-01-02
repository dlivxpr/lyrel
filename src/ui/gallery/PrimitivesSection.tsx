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

export function PrimitivesSection(): JSX.Element {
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
  return <View testID="gallery-primitives" class="gap-3">
    <Text role="header" class="text-sm font-semibold text-foreground">{t("gallery.primitives.title")}</Text>
    <SegmentedControl testID="gallery-segment-track" accessibilityLabel={t("gallery.primitives.title")} value={selected()} onChange={({ value }) => segment.set(value)} fill items={[{ value: "general", label: t("gallery.primitives.general"), tooltip: t("gallery.primitives.generalTooltip") }, { value: "advanced", label: t("gallery.primitives.advanced") }]} />
    <SegmentedControl testID="gallery-segment-pills" variant="pills" value={selected()} onChange={({ value }) => segment.set(value)} items={[{ value: "general", label: t("gallery.primitives.general") }, { value: "advanced", label: t("gallery.primitives.advanced"), disabled: true }]} />
    <View class="gap-1.5 rounded-lg border border-border bg-card p-3">
      <Text class="text-xs font-medium text-muted-foreground">{t("gallery.primitives.steppedSlider")}</Text>
      <SteppedSlider
        testID="gallery-stepped-slider"
        accessibilityLabel={t("gallery.primitives.steppedSlider")}
        value={thinking()}
        onChange={({ value }) => thinking.set(value)}
        options={[
          { value: "low", label: t("gallery.primitives.stepLow"), testID: "gallery-step-low" },
          { value: "medium", label: t("gallery.primitives.stepMedium"), testID: "gallery-step-medium" },
          { value: "high", label: t("gallery.primitives.stepHigh"), testID: "gallery-step-high" },
          { value: "max", label: t("gallery.primitives.stepMax"), testID: "gallery-step-max" },
        ]}
      />
    </View>
    <SettingsGroup>
      <SettingsSection title={t("gallery.primitives.settingsPrimitives")} info={t("gallery.primitives.infoTip")}>
        <SettingsCard title={t("gallery.primitives.card")}>
          <SettingsRow title={t("gallery.primitives.intrinsic")} description={t("gallery.primitives.compactControl")} control={<Button size="sm">{t("gallery.primitives.action")}</Button>} />
          <SettingsRow title={t("gallery.primitives.fill")} controlLayout="fill" control={<Button>{t("gallery.primitives.fillAction")}</Button>} />
          <SettingsRow title={t("gallery.primitives.paired")} controlLayout="paired" control={<Button variant="outline">{t("gallery.primitives.one")}</Button>}><Button variant="outline">{t("gallery.primitives.two")}</Button></SettingsRow>
          <SettingsRow title={t("gallery.primitives.stacked")} controlLayout="stacked" control={<Button variant="outline">{t("gallery.primitives.controlBelow")}</Button>} />
          <SettingsSwitch label={t("gallery.primitives.enabled")} checked />
          <SettingsChoiceRow value="auto" label={t("gallery.primitives.general")} hint={t("gallery.primitives.compactControl")} selected={choice() === "auto"} onSelect={(val) => choice.set(val)} />
          <SettingsSelect label={t("gallery.primitives.select")} items={[{ value: "one", title: t("gallery.primitives.one") }, { value: "two", title: t("gallery.primitives.two") }]} defaultValue="one" />
          <SettingsInput label={t("gallery.primitives.input")} defaultValue={t("gallery.primitives.example")} />
          <SettingsDetailRow label={t("gallery.primitives.status")} value={t("gallery.primitives.ready")} />
          <SettingsItemRow title={t("gallery.primitives.input")} detail={t("gallery.primitives.example")} icon="folder" />
          <SettingsAddRow label={t("gallery.primitives.action")} onPress={() => { }} />
          <SettingsCollapsibleRow title={t("gallery.primitives.status")}><Text class="px-4 py-2 text-sm text-muted-foreground">{t("gallery.primitives.infoTip")}</Text></SettingsCollapsibleRow>
        </SettingsCard>
        <SettingsDetailHeader title={t("gallery.primitives.status")} description={t("gallery.primitives.infoTip")} />
        <SettingsInfoTip>{t("gallery.primitives.infoTip")}</SettingsInfoTip>
      </SettingsSection>
    </SettingsGroup>
    <View class="h-56 overflow-hidden rounded-lg border border-border bg-background">
      <SettingsListAndItem
        testID="gallery-settings-list-and-item"
        listKey="gallery-split"
        title={t("gallery.primitives.settingsSplit")}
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
                      label={t("gallery.primitives.settingsSplitDetail", { item: selectedItem()! })}
                      value={t("gallery.primitives.ready")}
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
          title={t("gallery.primitives.alertTitle")}
          dismissible={variant === "success" && density === "sm"}
          onDismiss={() => { }}
        >
          <Text>{t("gallery.primitives.alertBody")}</Text>
        </Alert>
      )))}
    </View>
    <DraggableList accessibilityLabel={t("gallery.primitives.reorderable")} testID="gallery-draggable-list" items={ordered()} onReorder={({ items }) => ordered.set(items)} renderItem={(item) => <Text class="text-sm text-foreground">{item.title}</Text>} />
    <Button testID="gallery-open-adaptive-modal" onPress={() => modalOpen.set(true)}>{t("gallery.primitives.openAdaptiveModal")}</Button>
    <AdaptiveModalSheet testID="gallery-adaptive-modal" open={modalOpen()} title={t("gallery.primitives.adaptiveTitle")} description={t("gallery.primitives.adaptiveDescription")} onOpenChange={({ open }) => modalOpen.set(open)} footer={<Button onPress={() => modalOpen.set(false)}>{t("gallery.primitives.done")}</Button>}><Text class="text-sm text-foreground">{t("gallery.primitives.modalContents")}</Text></AdaptiveModalSheet>
  </View>;
}
