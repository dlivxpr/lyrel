import { Text, View, type InputRef, type JSX } from "nsh";
import { t } from "nsh/i18n";
import type { BrowserProxyStatusDto } from "lyrel-native";
import { Button, Icon, IconButton, Input, Spinner, StatusPill, Tooltip } from "../ui";

export interface BrowserToolbarProps {
  canGoBack: boolean;
  canGoForward: boolean;
  loading: boolean;
  isRemoteHost: boolean;
  proxyStatus: BrowserProxyStatusDto | null;
  proxyBusy: boolean;
  urlDraft: string;
  devtoolsEnabled: boolean;
  elementAnnotationEnabled: boolean;
  screenshotEnabled: boolean;
  annotateCardOpen: boolean;
  screenshotState: "idle" | "pending" | "captured" | "failed";
  profilePopover: JSX.Element;
  viewportPopover: JSX.Element;
  onUrlInputRef: (node: InputRef | null) => void;
  onUrlFocus: () => void;
  onUrlChange: (value: string) => void;
  onNavigateSubmit: () => void;
  onBack: () => void;
  onForward: () => void;
  onReloadOrStop: () => void;
  onToggleProxy: () => void;
  onOpenDevTools: () => void;
  onToggleAnnotate: () => void;
  onTriggerScreenshot: () => void;
  onNewTab: () => void;
}

export function BrowserToolbar(props: BrowserToolbarProps): JSX.Element {
  return (
    <View
      class="flex-row items-center gap-1.5 border-b border-border bg-surface-0 px-2 py-1.5"
      style={{ minHeight: 38 }}
    >
      <View class="shrink-0 flex-row items-center gap-0.5">
        <View tooltip={<Tooltip placement="bottom">{t("browser.toolbar.back")}</Tooltip>}>
          <IconButton
            testID="browser-back-btn"
            icon="arrow-left"
            size="sm"
            variant="ghost"
            disabled={!props.canGoBack}
            accessibilityLabel={t("browser.toolbar.back")}
            onPress={() => props.onBack()}
          />
        </View>
        <View tooltip={<Tooltip placement="bottom">{t("browser.toolbar.forward")}</Tooltip>}>
          <IconButton
            testID="browser-forward-btn"
            icon="arrow-right"
            size="sm"
            variant="ghost"
            disabled={!props.canGoForward}
            accessibilityLabel={t("browser.toolbar.forward")}
            onPress={() => props.onForward()}
          />
        </View>
        <View
          tooltip={
            <Tooltip placement="bottom">
              {() => (props.loading ? t("browser.banners.dismiss") : t("browser.toolbar.reload"))}
            </Tooltip>
          }
        >
          <IconButton
            testID="browser-reload-btn"
            icon={props.loading ? "x" : "rotate-cw"}
            size="sm"
            variant="ghost"
            accessibilityLabel={
              props.loading ? t("browser.toolbar.stopLoading") : t("browser.toolbar.reload")
            }
            onPress={() => props.onReloadOrStop()}
          />
        </View>
      </View>

      {() => {
        const status = props.proxyStatus;
        if (!props.isRemoteHost && !status?.active) return null;
        if (status?.active && status.proxyUrl) {
          return (
            <Button
              testID="browser-proxy-pill"
              variant="ghost"
              size="sm"
              loading={props.proxyBusy}
              accessibilityLabel={t("browser.proxy.disconnect")}
              onPress={() => props.onToggleProxy()}
            >
              <StatusPill size="sm" dot tone="success">
                {t("browser.proxy.active", { url: status.proxyUrl })}
              </StatusPill>
            </Button>
          );
        }
        return (
          <Button
            testID="browser-proxy-pill"
            variant="ghost"
            size="sm"
            loading={props.proxyBusy}
            accessibilityLabel={t("browser.proxy.connect")}
            onPress={() => props.onToggleProxy()}
          >
            <StatusPill size="sm" dot tone={status?.error ? "destructive" : "muted"}>
              {status?.error
                ? t("browser.proxy.error", { error: status.error })
                : t("browser.proxy.inactive")}
            </StatusPill>
          </Button>
        );
      }}

      {/* Address bar */}
      <View class="min-w-0 flex-1 flex-row items-center gap-1">
        <View class="min-w-0 flex-1 flex-row items-center gap-1.5 rounded-md border border-border bg-surface-1 px-1.5 focus-within:border-border-focus">
          <View class="min-w-0 flex-1">
            <Input
              ref={(node) => props.onUrlInputRef(node)}
              testID="browser-url-input"
              size="sm"
              value={props.urlDraft}
              placeholder={t("browser.toolbar.urlPlaceholder")}
              accessibilityLabel={t("browser.toolbar.urlLabel")}
              autoCapitalize="none"
              autoCorrect={false}
              returnKeyType="go"
              class="border-0 bg-transparent px-1 focus:ring-0"
              onFocus={() => props.onUrlFocus()}
              onChange={({ value }) => props.onUrlChange(value)}
              onSubmit={() => props.onNavigateSubmit()}
            />
          </View>
          {() =>
            props.loading ? (
              <View testID="browser-url-loading" class="shrink-0 pr-1">
                <Spinner size="sm" accessibilityLabel={t("ui.loading")} />
              </View>
            ) : null
          }
        </View>
        <Button
          testID="browser-go-btn"
          variant="outline"
          size="sm"
          onPress={() => props.onNavigateSubmit()}
        >
          {t("browser.toolbar.go")}
        </Button>
      </View>

      {props.profilePopover}

      {/* Right toolbar controls: Viewport/Zoom + DevTools + Annotate + Screenshot + New Tab */}
      <View class="shrink-0 flex-row items-center gap-1">
        {props.viewportPopover}

        <View
          tooltip={
            <Tooltip placement="bottom">
              {props.devtoolsEnabled
                ? t("browser.toolbar.devtools")
                : t("browser.toolbar.devtoolsUnavailable")}
            </Tooltip>
          }
        >
          <IconButton
            testID="browser-devtools-btn"
            icon="wrench"
            size="sm"
            variant="ghost"
            disabled={!props.devtoolsEnabled}
            accessibilityLabel={t("browser.toolbar.devtools")}
            onPress={() => props.onOpenDevTools()}
          />
        </View>

        <View
          tooltip={
            <Tooltip placement="bottom">
              {props.elementAnnotationEnabled
                ? t("browser.toolbar.annotate")
                : t("browser.toolbar.annotateUnavailable")}
            </Tooltip>
          }
        >
          <IconButton
            testID="browser-annotate-btn"
            icon="mouse-pointer-2"
            size="sm"
            variant="ghost"
            selected={props.annotateCardOpen}
            disabled={!props.elementAnnotationEnabled}
            accessibilityLabel={t("browser.toolbar.annotate")}
            onPress={() => props.onToggleAnnotate()}
          />
        </View>

        {() =>
          props.screenshotEnabled ? (
            <View tooltip={<Tooltip placement="bottom">{t("browser.toolbar.screenshot")}</Tooltip>}>
              <Button
                testID="browser-screenshot-btn"
                variant="outline"
                size="sm"
                loading={props.screenshotState === "pending"}
                accessibilityLabel={t("browser.toolbar.screenshot")}
                onPress={() => props.onTriggerScreenshot()}
              >
                <View class="flex-row items-center gap-1.5">
                  <Icon name="camera" size="sm" tone="muted-foreground" />
                  <Text class="text-xs text-foreground">
                    {() =>
                      props.screenshotState === "captured"
                        ? t("browser.toolbar.screenshotCaptured")
                        : props.screenshotState === "failed"
                          ? t("browser.toolbar.screenshotFailed")
                          : t("browser.toolbar.screenshot")
                    }
                  </Text>
                </View>
              </Button>
            </View>
          ) : null
        }

        <View tooltip={<Tooltip placement="bottom">{t("browser.toolbar.newTab")}</Tooltip>}>
          <IconButton
            testID="browser-new-tab-btn"
            icon="plus"
            size="sm"
            variant="ghost"
            accessibilityLabel={t("browser.toolbar.newTab")}
            onPress={() => props.onNewTab()}
          />
        </View>
      </View>
    </View>
  );
}
