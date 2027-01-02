import { effect, signal, Text, View, WebView, type JSX } from "nsh";
import { t } from "nsh/i18n";
import { Button, Empty, Icon, Surface } from "../ui";

function isHttpUrl(url: string): boolean {
  return /^https?:\/\//i.test(url.trim());
}

export interface BrowserUnsupportedCardProps {
  mode: "web" | "mobile" | "desktop-unavailable";
  currentUrl: string;
  externalOpening: boolean;
  externalOpenError: string | null;
  checkWebViewAvailable?: () => Promise<boolean>;
  onOpenExternal: (url: string) => void;
  testID?: string;
}

export function BrowserUnsupportedCard(props: BrowserUnsupportedCardProps): JSX.Element {
  if (props.mode === "web") {
    return (
      <View testID={props.testID ?? "browser-web-fallback"} class="flex-1 items-center justify-center p-6">
        <Surface variant="card" class="max-w-lg gap-4 p-6">
          <Empty
            icon="globe"
            title={t("browser.fallback.webHeading")}
            description={t("browser.fallback.webDesc")}
            action={
              <View class="items-center gap-2">
                {() =>
                  isHttpUrl(props.currentUrl) ? (
                    <Text class="text-xs text-muted-foreground tabular-nums">{props.currentUrl}</Text>
                  ) : null
                }
                <Button
                  testID="browser-web-open-url-btn"
                  variant="primary"
                  size="md"
                  loading={props.externalOpening}
                  onPress={() => props.onOpenExternal(props.currentUrl)}
                >
                  {t("browser.fallback.openNewBrowserTab")}
                </Button>
                {() =>
                  props.externalOpenError ? (
                    <Text class="text-xs text-destructive">{props.externalOpenError}</Text>
                  ) : null
                }
              </View>
            }
          />
        </Surface>
      </View>
    );
  }

  if (props.mode === "mobile") {
    const webViewReady = signal<boolean | null>(null);

    effect(() => {
      let cancelled = false;
      const check = props.checkWebViewAvailable ?? (() => WebView.available());
      void check()
        .then((ok) => {
          if (!cancelled) webViewReady.set(Boolean(ok));
        })
        .catch(() => {
          if (!cancelled) webViewReady.set(false);
        });
      return () => {
        cancelled = true;
      };
    });

    return (
      <View testID={props.testID ?? "browser-mobile-fallback"} class="flex-1 gap-3 p-4">
        <Surface variant="card" class="gap-3 p-4">
          <View class="flex-row items-center gap-2">
            <Icon name="globe" size="md" tone="primary" />
            <Text role="header" class="text-base font-semibold text-foreground">
              {t("browser.fallback.mobileHeading")}
            </Text>
          </View>
          <Text class="text-sm text-muted-foreground">
            {() =>
              webViewReady() === true
                ? t("browser.fallback.mobileDesc")
                : t("browser.fallback.mobileUnavailableDesc")
            }
          </Text>
          <View class="flex-row flex-wrap items-center justify-between gap-2">
            <Text class="min-w-0 flex-1 text-xs text-muted-foreground tabular-nums">
              {props.currentUrl}
            </Text>
            <Button
              testID="browser-mobile-open-url-btn"
              variant="primary"
              size="md"
              loading={props.externalOpening}
              onPress={() => props.onOpenExternal(props.currentUrl)}
            >
              {t("browser.fallback.openSystemBrowser")}
            </Button>
          </View>
          {() =>
            props.externalOpenError ? (
              <Text class="text-xs text-destructive">{props.externalOpenError}</Text>
            ) : null
          }
        </Surface>

        {() =>
          webViewReady() === true && isHttpUrl(props.currentUrl) ? (
            <View
              testID="browser-mobile-webview-preview"
              class="min-h-60 flex-1 overflow-hidden rounded-(--radius) border border-border bg-card"
            >
              <WebView src={props.currentUrl} class="flex-1" />
            </View>
          ) : null
        }
      </View>
    );
  }

  return (
    <View testID={props.testID ?? "browser-desktop-unavailable"} class="flex-1 items-center justify-center p-6">
      <Surface variant="card" class="max-w-lg gap-3 p-6">
        <Empty
          icon="globe"
          title={t("browser.fallback.desktopUnavailableHeading")}
          description={t("browser.fallback.desktopUnavailableDesc")}
        />
      </Surface>
    </View>
  );
}
