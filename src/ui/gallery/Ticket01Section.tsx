import { signal, Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import { Alert } from "../Alert";
import { AdaptiveModalSheet } from "../AdaptiveModalSheet";
import { DraggableList } from "../DraggableList";
import { SettingsAddRow, SettingsCard, SettingsCollapsibleRow, SettingsDetailHeader, SettingsDetailRow, SettingsGroup, SettingsInfoTip, SettingsInput, SettingsItemRow, SettingsRow, SettingsSection, SettingsSelect, SettingsSwitch } from "../settings";
import { Button, SegmentedControl } from "../controls";

export function Ticket01Section(): JSX.Element {
  const segment = signal("general");
  const ordered = signal([{ id: "first", title: "First item" }, { id: "second", title: "Second item" }]);
  const modalOpen = signal(false);
  const selected = () => segment();
  const alertVariants = ["info", "success", "warning", "danger", "neutral"] as const;
  const alertDensities = ["xs", "sm", "md", "lg"] as const;
  return <View testID="gallery-ticket01" class="gap-3">
    <Text role="header" class="text-sm font-semibold text-foreground">{t("gallery.ticket01.title")}</Text>
    <SegmentedControl testID="gallery-segment-track" accessibilityLabel={t("gallery.ticket01.title")} value={selected()} onChange={({ value }) => segment.set(value)} fill items={[{ value: "general", label: t("gallery.ticket01.general"), tooltip: t("gallery.ticket01.generalTooltip") }, { value: "advanced", label: t("gallery.ticket01.advanced") }]} />
    <SegmentedControl testID="gallery-segment-pills" variant="pills" value={selected()} onChange={({ value }) => segment.set(value)} items={[{ value: "general", label: t("gallery.ticket01.general") }, { value: "advanced", label: t("gallery.ticket01.advanced"), disabled: true }]} />
    <SettingsGroup>
      <SettingsSection title={t("gallery.ticket01.settingsPrimitives")}>
        <SettingsCard title={t("gallery.ticket01.card")}>
          <SettingsRow title={t("gallery.ticket01.intrinsic")} description={t("gallery.ticket01.compactControl")} control={<Button size="sm">{t("gallery.ticket01.action")}</Button>} />
          <SettingsRow title={t("gallery.ticket01.fill")} controlLayout="fill" control={<Button>{t("gallery.ticket01.fillAction")}</Button>} />
          <SettingsRow title={t("gallery.ticket01.paired")} controlLayout="paired" control={<Button variant="outline">{t("gallery.ticket01.one")}</Button>}><Button variant="outline">{t("gallery.ticket01.two")}</Button></SettingsRow>
          <SettingsRow title={t("gallery.ticket01.stacked")} controlLayout="stacked" control={<Button variant="outline">{t("gallery.ticket01.controlBelow")}</Button>} />
          <SettingsSwitch label={t("gallery.ticket01.enabled")} checked />
          <SettingsSelect label={t("gallery.ticket01.select")} items={[{ value: "one", title: t("gallery.ticket01.one") }, { value: "two", title: t("gallery.ticket01.two") }]} defaultValue="one" />
          <SettingsInput label={t("gallery.ticket01.input")} defaultValue={t("gallery.ticket01.example")} />
          <SettingsDetailRow label={t("gallery.ticket01.status")} value={t("gallery.ticket01.ready")} />
          <SettingsItemRow title={t("gallery.ticket01.input")} detail={t("gallery.ticket01.example")} icon="folder" />
          <SettingsAddRow label={t("gallery.ticket01.action")} onPress={() => { }} />
          <SettingsCollapsibleRow title={t("gallery.ticket01.status")}><Text class="px-3 py-2 text-sm text-muted-foreground">{t("gallery.ticket01.infoTip")}</Text></SettingsCollapsibleRow>
        </SettingsCard>
        <SettingsDetailHeader title={t("gallery.ticket01.status")} description={t("gallery.ticket01.infoTip")} />
        <SettingsInfoTip>{t("gallery.ticket01.infoTip")}</SettingsInfoTip>
      </SettingsSection>
    </SettingsGroup>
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
