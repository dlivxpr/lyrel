import { signal, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import { BrowserDataSettingsSection } from "../../browser";
import {
  autoExpandReasoning,
  chatDisplay,
  chatOutlineEnabled,
  defaultSendBehavior,
  sendShortcut,
  setAutoExpandReasoning,
  setChatDisplay,
  setChatOutlineEnabled,
  setDefaultSendBehavior,
  setSendShortcut,
  setTerminalScrollback,
  terminalScrollback,
  type ChatDisplayMode,
  type SendBehavior,
  type SendShortcut,
} from "../../store";
import {
  Input,
  SegmentedControl,
  SettingsCard,
  SettingsRow,
  SettingsSection,
  SettingsSelect,
  SettingsSwitch,
} from "../../ui";
import { EditorSection } from "./EditorSection";
import { FilesSection } from "./FilesSection";
import { OpenLocationSection } from "./OpenLocationSection";

export function ChatAndPanesSettingsSection(): JSX.Element {
  const scrollbackDraft = signal(String(terminalScrollback()));

  return (
    <View class="gap-6">
      <SettingsSection title={t("settingsChat.sendingHeading")}>
        <SettingsCard>
          <SettingsRow
            label={t("settingsChat.sendShortcutTitle")}
            description={t("settingsChat.sendShortcutDesc")}
            control={
              <SegmentedControl
                testID="settings-send-shortcut-segmented"
                size="sm"
                value={sendShortcut()}
                items={[
                  { value: "enter", label: "Enter" },
                  { value: "mod-enter", label: "Mod+Enter" },
                ]}
                onChange={({ value }) => {
                  if (value === "enter" || value === "mod-enter") {
                    setSendShortcut(value as SendShortcut);
                  }
                }}
              />
            }
          />
          <SettingsSelect
            testID="settings-default-send-behavior"
            size="sm"
            presentation="auto"
            label={t("settingsChat.defaultSendBehaviorTitle")}
            description={t("settingsChat.defaultSendBehaviorDesc")}
            value={defaultSendBehavior()}
            accessibilityLabel={t("settingsChat.defaultSendBehaviorTitle")}
            items={[
              { value: "queue", title: t("settingsChat.behaviorQueue") },
              { value: "steer", title: t("settingsChat.behaviorSteer") },
              { value: "interrupt", title: t("settingsChat.behaviorInterrupt") },
            ]}
            onChange={({ value }) => {
              if (value === "queue" || value === "steer" || value === "interrupt") {
                setDefaultSendBehavior(value as SendBehavior);
              }
            }}
          />
        </SettingsCard>
      </SettingsSection>

      <SettingsSection title={t("settings.appearance.detailLevel.title")}>
        <SettingsCard>
          <SettingsSwitch
            testID="settings-auto-expand-reasoning"
            label={t("settingsChat.autoExpandReasoningTitle")}
            description={t("settingsChat.autoExpandReasoningDesc")}
            checked={autoExpandReasoning()}
            accessibilityLabel={t("settingsChat.autoExpandReasoningTitle")}
            onChange={({ checked }) => setAutoExpandReasoning(checked)}
          />
          <SettingsSelect
            testID="settings-chat-display"
            size="sm"
            presentation="auto"
            label={t("settingsChat.chatDisplayTitle")}
            description={t("settingsChat.chatDisplayDesc")}
            value={chatDisplay()}
            accessibilityLabel={t("settingsChat.chatDisplayTitle")}
            items={[
              { value: "full", title: t("settingsChat.displayFull") },
              { value: "collapseToolCalls", title: t("settingsChat.displayCollapseToolCalls") },
              { value: "collapseTurns", title: t("settingsChat.displayCollapseTurns") },
            ]}
            onChange={({ value }) => {
              if (
                value === "full" ||
                value === "collapseToolCalls" ||
                value === "collapseTurns"
              ) {
                setChatDisplay(value as ChatDisplayMode);
              }
            }}
          />
          <SettingsSwitch
            testID="settings-chat-outline"
            label={t("settingsChat.chatOutlineTitle")}
            description={t("settingsChat.chatOutlineDesc")}
            checked={chatOutlineEnabled()}
            accessibilityLabel={t("settingsChat.chatOutlineTitle")}
            onChange={({ checked }) => setChatOutlineEnabled(checked)}
          />
        </SettingsCard>
      </SettingsSection>

      <OpenLocationSection />
      <EditorSection />

      <SettingsSection title={t("settings.sections.terminal")}>
        <SettingsCard>
          <SettingsRow
            label={t("settingsChat.scrollbackTitle")}
            description={t("settingsChat.scrollbackDesc")}
            control={
              <Input
                testID="settings-terminal-scrollback"
                size="sm"
                class="w-28"
                value={scrollbackDraft()}
                accessibilityLabel={t("settingsChat.scrollbackTitle")}
                onChange={({ value }) => {
                  scrollbackDraft.set(value);
                  const n = Number(value.trim());
                  if (value.trim().length > 0 && Number.isFinite(n) && n >= 0) {
                    setTerminalScrollback(n);
                  }
                }}
                onBlur={() => {
                  const n = Number(scrollbackDraft().trim());
                  if (Number.isFinite(n)) setTerminalScrollback(n);
                  scrollbackDraft.set(String(terminalScrollback()));
                }}
              />
            }
          />
        </SettingsCard>
      </SettingsSection>

      <FilesSection />
      <BrowserDataSettingsSection />
    </View>
  );
}
