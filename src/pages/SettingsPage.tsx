import { colorScheme, locale, Scroll, setColorScheme, signal, Text, View, type JSX } from "nsh";
import { setLocale, t } from "nsh/i18n";
import { HostRuntime } from "lyrel-native";
import { COMMAND_IDS, commandBus } from "../actions";
import { currentRoute, isMultiWindowSupported, navigate, parseDeepLink } from "../router";
import {
  hostsMirror,
  refreshDirectoryMirror,
} from "../components/directory_state";
import { ProvidersSettingsSection } from "../components/ProvidersSettingsSection";
import { ArchivedWorkspacesDialog } from "../components/WorkspaceArchiveFlow";
import { AboutSettingsSection } from "../about";
import { BrowserDataSettingsSection } from "../browser";
import { DevicesGovernanceSection } from "../devices";
import { ConnectedHostsPanel, HubAndTriggersPanel } from "../hosts";
import { ExternalMcpSettingsSection } from "../mcp-server";
import { NotificationsSettingsSection } from "../notifications";
import { UsageSettingsSection } from "../usage";
import { SpeechSettingsSection } from "../voice";
import { PluginsSettingsSection } from "../plugins/ui";
import {
  Button,
  Field,
  Input,
  Separator,
  StatusPill,
  Surface,
} from "../ui";

/**
 * Shell Settings page covering appearance, language, Host/Daemon connections
 * (wired to single-writer `HostRuntime`), deep-link navigation tester, and
 * UI Gallery debug entry.
 */
export function SettingsPage(): JSX.Element {
  const hostLabel = signal("Local Daemon");
  const hostUrl = signal("ws://127.0.0.1:6789/ws");
  const hostError = signal<string | null>(null);
  const deepLinkInput = signal("");
  const deepLinkError = signal<string | null>(null);
  const busy = signal(false);
  const archivedOpen = signal(false);
  const activeHostId = () => hostsMirror().find((h) => h.state === "connected")?.hostId ?? null;

  const handleAddHost = async () => {
    const url = hostUrl().trim();
    const label = hostLabel().trim() || url;
    if (!url) {
      hostError.set(t("shell.settings.hostUrlPlaceholder"));
      return;
    }
    busy.set(true);
    hostError.set(null);
    try {
      const id = `host_${Date.now()}`;
      await HostRuntime.addHost({ hostId: id, label, url, transport: "directWs" });
      await refreshDirectoryMirror();
    } catch (err) {
      hostError.set(String(err));
    } finally {
      busy.set(false);
    }
  };

  const handleConnect = async (hostId: string) => {
    busy.set(true);
    hostError.set(null);
    try {
      await HostRuntime.connect(hostId);
      await refreshDirectoryMirror();
    } catch (err) {
      hostError.set(String(err));
    } finally {
      busy.set(false);
    }
  };

  const handleDisconnect = async (hostId: string) => {
    busy.set(true);
    hostError.set(null);
    try {
      await HostRuntime.disconnect(hostId);
      await refreshDirectoryMirror();
    } catch (err) {
      hostError.set(String(err));
    } finally {
      busy.set(false);
    }
  };

  const handleRemove = async (hostId: string) => {
    busy.set(true);
    hostError.set(null);
    try {
      await HostRuntime.removeHost(hostId, true);
      await refreshDirectoryMirror();
    } catch (err) {
      hostError.set(String(err));
    } finally {
      busy.set(false);
    }
  };

  const handleDeepLinkSubmit = () => {
    const parsed = parseDeepLink(deepLinkInput().trim());
    if (!parsed) {
      deepLinkError.set(t("shell.settings.deepLinkInvalid"));
      return;
    }
    deepLinkError.set(null);
    navigate(parsed);
  };

  return (
    <Scroll testID="settings-page" class="flex-1 bg-background">
      <View class="max-w-3xl gap-6 p-6">
        <View class="gap-1">
          <Text role="header" class="text-lg font-semibold text-foreground">
            {t("shell.settings.title")}
          </Text>
          <Text class="text-sm text-muted-foreground">
            {t("shell.settings.subtitle")}
          </Text>
        </View>

        {() => {
          const route = currentRoute();
          return route.kind === "settings" && route.section === "about" ? (
            <AboutSettingsSection />
          ) : null;
        }}

        {!isMultiWindowSupported() ? (
          <Surface variant="muted" class="p-3">
            <Text testID="settings-single-window-notice" class="text-xs text-muted-foreground">
              {t("shell.settings.singleWindowNotice")}
            </Text>
          </Surface>
        ) : null}

        <Surface variant="card" class="gap-3 p-4">
          <Text role="header" class="text-sm font-semibold text-foreground">
            {t("shell.settings.appearanceHeading")}
          </Text>
          <View class="flex-row flex-wrap items-center gap-2">
            <Button
              variant="outline"
              size="sm"
              selected={colorScheme() === "light"}
              onPress={() => setColorScheme("light")}
            >
              {t("gallery.controls.light")}
            </Button>
            <Button
              variant="outline"
              size="sm"
              selected={colorScheme() === "dark"}
              onPress={() => setColorScheme("dark")}
            >
              {t("gallery.controls.dark")}
            </Button>
            <Button
              variant="outline"
              size="sm"
              selected={!locale().toLowerCase().startsWith("zh")}
              onPress={() => setLocale("en")}
            >
              {t("gallery.controls.en")}
            </Button>
            <Button
              variant="outline"
              size="sm"
              selected={locale().toLowerCase().startsWith("zh")}
              onPress={() => setLocale("zh-CN")}
            >
              {t("gallery.controls.zhCN")}
            </Button>
          </View>
        </Surface>

        <Surface variant="card" class="gap-3 p-4">
          <Text role="header" class="text-sm font-semibold text-foreground">
            {t("shell.settings.hostsHeading")}
          </Text>

          <View class="flex-row flex-wrap items-end gap-2">
            <View class="min-w-40 flex-1">
              <Field label={t("shell.settings.hostLabelPlaceholder")}>
                <Input
                  testID="settings-host-label-input"
                  size="sm"
                  value={hostLabel()}
                  placeholder={t("shell.settings.hostLabelPlaceholder")}
                  onChange={({ value }) => hostLabel.set(value)}
                />
              </Field>
            </View>
            <View class="min-w-56 flex-1">
              <Field label={t("shell.settings.hostUrlPlaceholder")} error={hostError() ?? undefined}>
                <Input
                  testID="settings-host-url-input"
                  size="sm"
                  value={hostUrl()}
                  placeholder={t("shell.settings.hostUrlPlaceholder")}
                  onChange={({ value }) => hostUrl.set(value)}
                />
              </Field>
            </View>
            <Button
              testID="settings-add-host-btn"
              variant="primary"
              size="sm"
              loading={busy()}
              onPress={() => void handleAddHost()}
            >
              {t("shell.settings.addHostAction")}
            </Button>
          </View>

          <Separator />

          <View class="gap-2">
            {() => {
              const list = hostsMirror();
              if (list.length === 0) {
                return (
                  <Text class="text-xs text-muted-foreground">
                    {t("shell.sidebar.emptyHosts")}
                  </Text>
                );
              }
              return list.map((host) => (
                <View class="flex-row flex-wrap items-center justify-between gap-2 rounded-(--radius) border border-border bg-muted/40 px-3 py-2">
                  <View class="min-w-0 flex-1 gap-0.5">
                    <View class="flex-row items-center gap-2">
                      <Text class="text-sm font-medium text-foreground">{host.label}</Text>
                      <StatusPill
                        size="sm"
                        dot
                        tone={host.state === "connected" ? "success" : host.state === "error" ? "destructive" : "muted"}
                      >
                        {host.state}
                      </StatusPill>
                    </View>
                    <Text class="text-xs text-muted-foreground tabular-nums">{host.url}</Text>
                  </View>
                  <View class="flex-row items-center gap-1.5">
                    {host.state === "connected" ? (
                      <Button
                        variant="outline"
                        size="sm"
                        onPress={() => void handleDisconnect(host.hostId)}
                      >
                        {t("shell.settings.disconnectAction")}
                      </Button>
                    ) : (
                      <Button
                        variant="outline"
                        size="sm"
                        onPress={() => void handleConnect(host.hostId)}
                      >
                        {t("shell.settings.connectAction")}
                      </Button>
                    )}
                    <Button
                      variant="destructive"
                      size="sm"
                      onPress={() => void handleRemove(host.hostId)}
                    >
                      {t("shell.settings.removeHostAction")}
                    </Button>
                  </View>
                </View>
              ));
            }}
          </View>
        </Surface>

        <DevicesGovernanceSection />

        <ConnectedHostsPanel />

        <HubAndTriggersPanel />

        <ExternalMcpSettingsSection />

        <ProvidersSettingsSection />

        <UsageSettingsSection />

        <NotificationsSettingsSection />

        <SpeechSettingsSection />

        <PluginsSettingsSection
          initialTab={(() => {
            const route = currentRoute();
            return route.kind === "settings" && route.section === "plugins-directory"
              ? "directory"
              : "manage";
          })()}
        />

        <BrowserDataSettingsSection />

        {() => {
          const route = currentRoute();
          return route.kind === "settings" && route.section === "about" ? null : (
            <AboutSettingsSection />
          );
        }}

        <Surface variant="card" class="flex-row flex-wrap items-center justify-between gap-3 p-4">
          <View class="gap-1">
            <Text role="header" class="text-sm font-semibold text-foreground">
              {t("shell.archive.dialogTitle")}
            </Text>
            <Text class="text-xs text-muted-foreground">
              {t("shell.archive.dialogDesc")}
            </Text>
          </View>
          <Button
            testID="settings-open-archived-btn"
            variant="outline"
            size="sm"
            disabled={!activeHostId()}
            onPress={() => archivedOpen.set(true)}
          >
            {t("shell.archive.buttonLabel")}
          </Button>
        </Surface>

        <Surface variant="card" class="gap-3 p-4">
          <Text role="header" class="text-sm font-semibold text-foreground">
            {t("shell.settings.deepLinkHeading")}
          </Text>
          <View class="flex-row flex-wrap items-end gap-2">
            <View class="min-w-60 flex-1">
              <Field
                label={t("shell.settings.deepLinkHeading")}
                error={deepLinkError() ?? undefined}
              >
                <Input
                  testID="settings-deep-link-input"
                  size="sm"
                  value={deepLinkInput()}
                  placeholder={t("shell.settings.deepLinkPlaceholder")}
                  onChange={({ value }) => deepLinkInput.set(value)}
                />
              </Field>
            </View>
            <Button
              testID="settings-deep-link-open-btn"
              variant="outline"
              size="sm"
              onPress={handleDeepLinkSubmit}
            >
              {t("shell.settings.deepLinkOpen")}
            </Button>
          </View>
        </Surface>

        <Surface variant="card" class="flex-row flex-wrap items-center justify-between gap-3 p-4">
          <View class="gap-1">
            <Text role="header" class="text-sm font-semibold text-foreground">
              {t("shell.settings.galleryHeading")}
            </Text>
            <Text class="text-xs text-muted-foreground">
              {t("shell.settings.galleryDesc")}
            </Text>
          </View>
          <Button
            testID="settings-open-gallery-btn"
            variant="secondary"
            size="sm"
            onPress={() => void commandBus.execute(COMMAND_IDS.navGallery, "button")}
          >
            {t("shell.settings.openGallery")}
          </Button>
        </Surface>
      </View>

      <ArchivedWorkspacesDialog
        open={archivedOpen()}
        hostId={activeHostId()}
        onOpenChange={(open) => archivedOpen.set(open)}
        onRestored={() => void refreshDirectoryMirror()}
      />
    </Scroll>
  );
}
