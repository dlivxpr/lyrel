import { cleanup, effect, signal, Storage, Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import {
  HostRuntime,
  type AuthenticationAttemptDto,
  type AuthenticationMethodDto,
  type AuthenticationSourceDto,
  type HostApi,
} from "lyrel-native";
import { Badge, Button, Field, Input, Spinner, StatusPill, Surface } from "../ui";
import {
  findAuthenticationSource,
  isAuthenticationAttemptTerminal,
  normalizeAuthenticationAttemptState,
} from "../providers/auth_status_projection";

const ATTEMPT_STORAGE_PREFIX = "lyrel.provider-auth.attempt";

export interface ProviderAuthenticationSectionProps {
  hostId: string | null;
  providerId: string;
}

function attemptStorageKey(hostId: string, sourceId: string): string {
  return `${ATTEMPT_STORAGE_PREFIX}.${hostId}.${sourceId}`;
}

function isUnsupportedError(error: unknown): boolean {
  const text = String(error).toLowerCase();
  return text.includes("unsupported") || text.includes("not implemented") || text.includes("unknown request");
}

/** Provider detail auth surface backed only by the negotiated HostApi authentication methods. */
export function ProviderAuthenticationSection(
  props: ProviderAuthenticationSectionProps,
): JSX.Element {
  const source = signal<AuthenticationSourceDto | null>(null);
  const attempt = signal<AuthenticationAttemptDto | null>(null);
  const selectedMethodId = signal("");
  const input = signal("");
  const loading = signal(false);
  const submitting = signal(false);
  const error = signal<string | null>(null);
  const notice = signal<string | null>(null);
  let api: HostApi | null = null;
  let stopAttemptUpdates: (() => void) | null = null;
  let stopSourcesUpdates: (() => void) | null = null;
  let disposed = false;
  let loadSeq = 0;

  const teardownConnection = () => {
    stopAttemptUpdates?.();
    stopAttemptUpdates = null;
    stopSourcesUpdates?.();
    stopSourcesUpdates = null;
    api?.dispose();
    api = null;
  };

  const clearAttemptPersistence = async (hostId: string, sourceId: string) => {
    await Storage.removeItem(attemptStorageKey(hostId, sourceId)).catch(() => undefined);
  };

  const setAttempt = (hostId: string | null, next: AuthenticationAttemptDto | null) => {
    attempt.set(next);
    const sourceId = next?.sourceId || source()?.id;
    if (!hostId || !sourceId || !next) return;
    if (isAuthenticationAttemptTerminal(next.state)) {
      void clearAttemptPersistence(hostId, sourceId);
      return;
    }
    void Storage.setItem(attemptStorageKey(hostId, sourceId), next.id).catch(() => undefined);
  };

  const loadFor = async (hostId: string | null, providerId: string) => {
    const seq = ++loadSeq;
    teardownConnection();
    source.set(null);
    attempt.set(null);
    selectedMethodId.set("");
    input.set("");
    error.set(null);
    notice.set(null);

    if (!hostId || !providerId) {
      loading.set(false);
      return;
    }

    loading.set(true);
    try {
      const nextApi = HostRuntime.getApi(hostId);
      api = nextApi;
      if (typeof nextApi.listAuthSources !== "function") {
        notice.set(t("settingsProviders.authUnsupportedBody"));
        return;
      }
      const result = await nextApi.listAuthSources(true);
      if (disposed || seq !== loadSeq) return;
      if (result.error) {
        notice.set(
          isUnsupportedError(result.error.code) || isUnsupportedError(result.error.message)
            ? t("settingsProviders.authUnsupportedBody")
            : result.error.message,
        );
        return;
      }
      const matched = findAuthenticationSource(result.sources, providerId);
      source.set(matched as AuthenticationSourceDto | null);

      if (typeof nextApi.onAuthSourcesUpdate === "function") {
        stopSourcesUpdates = nextApi.onAuthSourcesUpdate((event) => {
          if (disposed || seq !== loadSeq || event.hostId !== hostId) return;
          const updated = findAuthenticationSource(event.sources, providerId);
          source.set(updated as AuthenticationSourceDto | null);
        });
      }

      if (!matched) return;

      stopAttemptUpdates = nextApi.onAuthAttemptUpdate((event) => {
        if (
          !disposed &&
          seq === loadSeq &&
          event.hostId === hostId &&
          event.attempt.sourceId === matched.id
        ) {
          setAttempt(hostId, event.attempt);
        }
      });
      const persistedId = await Storage.getItem(attemptStorageKey(hostId, matched.id));
      if (!persistedId || disposed || seq !== loadSeq) return;
      const observed = await nextApi.observeAuthAttempt(persistedId);
      if (disposed || seq !== loadSeq) return;
      if (observed.error) {
        await clearAttemptPersistence(hostId, matched.id);
        return;
      }
      setAttempt(hostId, observed.attempt ?? null);
    } catch (err) {
      if (!disposed && seq === loadSeq) {
        if (isUnsupportedError(err)) notice.set(t("settingsProviders.authUnsupportedBody"));
        else error.set(String(err));
      }
    } finally {
      if (!disposed && seq === loadSeq) loading.set(false);
    }
  };

  effect(() => {
    const hostId = props.hostId;
    const providerId = props.providerId;
    queueMicrotask(() => {
      if (!disposed) void loadFor(hostId, providerId);
    });
  });

  cleanup(() => {
    disposed = true;
    loadSeq += 1;
    teardownConnection();
  });

  const start = async (method: AuthenticationMethodDto) => {
    const currentSource = source();
    if (!api || !currentSource || submitting()) return;
    submitting.set(true);
    error.set(null);
    notice.set(null);
    try {
      const result = await api.startAuthAttempt({
        sourceId: currentSource.id,
        methodId: method.id,
        isLocalClient: true,
      });
      if (result.error) {
        error.set(result.error.message);
      } else {
        setAttempt(props.hostId, result.attempt ?? null);
        selectedMethodId.set(method.id);
      }
    } catch (err) {
      error.set(String(err));
    } finally {
      submitting.set(false);
    }
  };

  const submit = async () => {
    const current = attempt();
    const prompt = current?.prompt;
    if (!api || !current || !prompt || submitting()) return;
    submitting.set(true);
    error.set(null);
    try {
      const result = await api.submitAuthInput({
        attemptId: current.id,
        promptId: prompt.id,
        value: input(),
      });
      if (result.error) error.set(result.error.message);
      else if (result.attempt) setAttempt(props.hostId, result.attempt);
      input.set("");
    } catch (err) {
      error.set(String(err));
    } finally {
      submitting.set(false);
    }
  };

  const cancel = async () => {
    const current = attempt();
    if (!api || !current || submitting()) return;
    submitting.set(true);
    try {
      const result = await api.cancelAuthAttempt(current.id);
      if (result.error) error.set(result.error.message);
      else {
        setAttempt(props.hostId, {
          ...current,
          state: "cancelled",
          message: t("settingsProviders.authCancelled"),
        });
      }
    } catch (err) {
      error.set(String(err));
    } finally {
      submitting.set(false);
    }
  };

  const disconnect = async () => {
    const currentSource = source();
    if (!api || !currentSource || submitting()) return;
    if (typeof api.disconnectAuthSource !== "function") return;
    submitting.set(true);
    error.set(null);
    try {
      const result = await api.disconnectAuthSource(currentSource.id);
      if (result.error) {
        error.set(result.error.message);
      } else if (result.disconnected) {
        source.set({ ...currentSource, status: "disconnected", accountLabel: null });
        attempt.set(null);
      }
    } catch (err) {
      error.set(String(err));
    } finally {
      submitting.set(false);
    }
  };

  return (
    <Surface
      testID={`provider-auth-section-${props.providerId}`}
      variant="muted"
      class="gap-2 border border-border/60 p-3"
    >
      <View class="flex-row items-center justify-between gap-2">
        <Text role="header" class="text-xs font-semibold text-foreground">
          {t("settingsProviders.authHeading")}
        </Text>
        {() => {
          const src = source();
          if (!src) return null;
          return (
            <StatusPill
              size="sm"
              dot
              tone={
                src.status === "connected"
                  ? "success"
                  : src.status === "needs_attention"
                    ? "warning"
                    : "muted"
              }
            >
              {src.status}
            </StatusPill>
          );
        }}
      </View>

      {() => (loading() ? <Spinner accessibilityLabel={t("ui.loading")} /> : null)}

      {() =>
        notice() ? (
          <Text testID={`provider-auth-unsupported-${props.providerId}`} class="text-xs text-warning">
            {notice()}
          </Text>
        ) : null
      }

      {() =>
        error() ? (
          <Text testID={`provider-auth-error-${props.providerId}`} class="text-xs text-destructive">
            {error()}
          </Text>
        ) : null
      }

      {() => {
        const src = source();
        if (!src) {
          return !loading() && !notice() && !error() ? (
            <Text class="text-xs text-muted-foreground">{t("settingsProviders.authUnavailable")}</Text>
          ) : null;
        }
        const att = attempt();
        return (
          <View class="gap-2">
            {src.description ? <Text class="text-xs text-muted-foreground">{src.description}</Text> : null}
            {src.accountLabel ? <Text class="text-xs text-muted-foreground">{src.accountLabel}</Text> : null}
            {src.methods.length > 0 && !att ? (
              <View class="flex-row flex-wrap items-center gap-1.5">
                {src.methods.map((method) => (
                  <Button
                    testID={`provider-auth-start-${props.providerId}-${method.id}`}
                    variant="outline"
                    size="sm"
                    disabled={submitting()}
                    loading={submitting() && selectedMethodId() === method.id}
                    onPress={() => void start(method)}
                  >
                    {method.label || method.kind}
                  </Button>
                ))}
                {src.status === "connected" ? (
                  <Button
                    testID={`provider-auth-disconnect-${props.providerId}`}
                    variant="ghost"
                    size="sm"
                    disabled={submitting()}
                    onPress={() => void disconnect()}
                  >
                    {t("shell.settings.disconnectAction")}
                  </Button>
                ) : null}
              </View>
            ) : null}
            {att ? (
              <View testID={`provider-auth-attempt-${att.id}`} class="gap-2 border-t border-border/60 pt-2">
                <View class="flex-row flex-wrap items-center gap-1.5">
                  <Badge
                    variant={normalizeAuthenticationAttemptState(att.state) === "failed" ? "destructive" : "outline"}
                    size="sm"
                  >
                    {normalizeAuthenticationAttemptState(att.state)}
                  </Badge>
                  {att.message ? <Text class="text-xs text-muted-foreground">{att.message}</Text> : null}
                </View>
                {att.error ? <Text class="text-xs text-destructive">{att.error}</Text> : null}
                {att.prompt ? (
                  <View class="gap-2">
                    <Text class="text-xs text-foreground">{att.prompt.message || att.prompt.label}</Text>
                    {att.prompt.url ? (
                      <Text testID="provider-auth-prompt-url" class="font-mono text-xs text-muted-foreground">
                        {att.prompt.url}
                      </Text>
                    ) : null}
                    {att.prompt.userCode ? (
                      <Text testID="provider-auth-user-code" class="font-mono text-sm font-semibold text-foreground">
                        {att.prompt.userCode}
                      </Text>
                    ) : null}
                    {att.prompt.kind !== "url" ? (
                      <Field label={att.prompt.label}>
                        <Input
                          testID="provider-auth-prompt-input"
                          size="sm"
                          value={input()}
                          placeholder={att.prompt.placeholder ?? undefined}
                          masked={att.prompt.kind === "secret"}
                          onChange={({ value }) => input.set(value)}
                          accessibilityLabel={att.prompt.label}
                        />
                      </Field>
                    ) : null}
                    {att.prompt.kind !== "url" ? (
                      <Button
                        testID="provider-auth-submit"
                        variant="secondary"
                        size="sm"
                        disabled={submitting()}
                        loading={submitting()}
                        onPress={() => void submit()}
                      >
                        {t("settingsProviders.authSubmit")}
                      </Button>
                    ) : null}
                  </View>
                ) : null}
                {!isAuthenticationAttemptTerminal(att.state) ? (
                  <Button
                    testID="provider-auth-cancel"
                    variant="outline"
                    size="sm"
                    disabled={submitting()}
                    onPress={() => void cancel()}
                  >
                    {t("settingsProviders.authCancel")}
                  </Button>
                ) : null}
              </View>
            ) : null}
          </View>
        );
      }}
    </Surface>
  );
}
