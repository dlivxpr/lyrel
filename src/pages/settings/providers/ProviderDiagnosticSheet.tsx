import { cleanup, Clipboard, effect, openUrl, signal, Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import { HostRuntime, type AvailableProviderDto, type HostApi } from "lyrel-native";
import {
  AdaptiveModalSheet,
  Button,
  Icon,
  IconButton,
  Spinner,
  Surface,
} from "../../../ui";
import { formatProviderName } from "./provider_display";

export interface DiagnosticSheetProps {
  readonly hostId: string;
  readonly provider: AvailableProviderDto | null;
  readonly open: boolean;
  readonly onClose: () => void;
}

/** Provider troubleshooting diagnostic modal (`AdaptiveModalSheet`). */
export function DiagnosticSheet(props: DiagnosticSheetProps): JSX.Element {
  const diagnostic = signal<string | null>(null);
  const loading = signal(false);
  const copyFeedback = signal<string | null>(null);
  let fetchSeq = 0;
  let disposed = false;

  const fetchDiagnostic = async (providerId: string) => {
    const seq = ++fetchSeq;
    loading.set(true);
    copyFeedback.set(null);
    let api: HostApi | null = null;
    try {
      api = HostRuntime.getApi(props.hostId);
      const res = await api.getProviderDiagnostic(providerId);
      if (!disposed && seq === fetchSeq) {
        diagnostic.set(res.diagnostic || null);
      }
    } catch (err) {
      if (!disposed && seq === fetchSeq) {
        diagnostic.set(
          err instanceof Error ? err.message : t("settings.providers.diagnostic.failedToFetch"),
        );
      }
    } finally {
      api?.dispose();
      if (!disposed && seq === fetchSeq) loading.set(false);
    }
  };

  effect(() => {
    const isOpen = props.open;
    const providerId = props.provider?.provider ?? null;
    if (isOpen && providerId) {
      queueMicrotask(() => {
        if (!disposed) void fetchDiagnostic(providerId);
      });
    } else {
      fetchSeq += 1;
      queueMicrotask(() => {
        if (!disposed) {
          diagnostic.set(null);
          copyFeedback.set(null);
          loading.set(false);
        }
      });
    }
  });

  cleanup(() => {
    disposed = true;
    fetchSeq += 1;
  });

  const handleCopy = async () => {
    const text = diagnostic();
    if (!text) return;
    try {
      await Clipboard.writeText(text);
      copyFeedback.set(
        t("common.states.copiedLabel", {
          label: t("settings.providers.diagnostic.copyLabel"),
        }),
      );
    } catch {
      copyFeedback.set(t("settings.providers.diagnostic.copyFailed"));
    }
  };

  return (
    <AdaptiveModalSheet
      testID="provider-diagnostic-sheet"
      open={props.open}
      title={t("settings.providers.diagnostic.title")}
      subtitle={props.provider ? formatProviderName(props.provider) : undefined}
      maxWidth={540}
      height={420}
      headerActions={
        <View class="flex-row items-center gap-1">
          <IconButton
            testID="provider-diagnostic-copy-btn"
            icon="copy"
            size="sm"
            variant="ghost"
            disabled={!diagnostic()}
            accessibilityLabel={t("settings.providers.diagnostic.copyAccessibility")}
            onPress={() => void handleCopy()}
          />
          <IconButton
            testID="provider-diagnostic-refresh-btn"
            icon="rotate-cw"
            size="sm"
            variant="ghost"
            disabled={loading() || !props.provider}
            accessibilityLabel={
              loading()
                ? t("settings.providers.diagnostic.refreshingAccessibility")
                : t("settings.providers.diagnostic.refreshAccessibility")
            }
            onPress={() => {
              if (props.provider && !loading()) void fetchDiagnostic(props.provider.provider);
            }}
          />
        </View>
      }
      footer={
        <View class="flex-row items-center justify-between gap-2">
          <View class="min-w-0 flex-1">
            {() =>
              copyFeedback() ? (
                <Text testID="provider-diagnostic-copy-feedback" class="text-xs text-muted-foreground">
                  {copyFeedback()}
                </Text>
              ) : null
            }
          </View>
          <View class="flex-row items-center gap-2">
            {() =>
              props.provider?.docsUrl ? (
                <Button
                  testID="provider-diagnostic-docs-btn"
                  variant="outline"
                  size="sm"
                  onPress={() => {
                    if (props.provider?.docsUrl) {
                      void openUrl(props.provider.docsUrl).catch(() => {});
                    }
                  }}
                >
                  <View class="flex-row items-center gap-1">
                    <Text class="text-xs text-foreground">{t("settings.providers.detail.docs")}</Text>
                    <Icon name="external-link" size="xs" tone="muted-foreground" />
                  </View>
                </Button>
              ) : null
            }
            <Button
              testID="provider-diagnostic-done-btn"
              variant="secondary"
              size="sm"
              onPress={props.onClose}
            >
              {t("common.actions.close")}
            </Button>
          </View>
        </View>
      }
      onOpenChange={({ open }) => {
        if (!open) props.onClose();
      }}
    >
      {() => {
        if (loading() && !diagnostic()) {
          return (
            <Surface variant="card" class="flex-row items-center gap-2 border border-border p-4">
              <Spinner accessibilityLabel={t("settings.providers.diagnostic.running")} />
              <Text class="text-xs text-muted-foreground">
                {t("settings.providers.diagnostic.running")}
              </Text>
            </Surface>
          );
        }
        const text = diagnostic();
        if (!text) {
          return (
            <Surface variant="card" class="border border-border p-4">
              <Text class="text-xs text-muted-foreground">
                {t("settings.providers.diagnostic.none")}
              </Text>
            </Surface>
          );
        }
        return (
          <Surface
            testID="provider-diagnostic-content"
            variant="muted"
            class="border border-border p-3"
          >
            <Text class="font-mono text-xs text-foreground">
              {text}
            </Text>
          </Surface>
        );
      }}
    </AdaptiveModalSheet>
  );
}
