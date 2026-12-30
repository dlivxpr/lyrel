import { cleanup, Storage, Text, View, signal, type JSX } from "nsh";
import { t } from "nsh/i18n";
import {
  HostRuntime,
  type AuthenticationAttemptDto,
  type AuthenticationMethodDto,
  type AuthenticationSourceDto,
  type HostApi,
} from "lyrel-native";
import { Badge, Button, Field, Input, Spinner, Surface } from "../ui";
import {
  findAuthenticationSource,
  isAuthenticationAttemptTerminal,
  normalizeAuthenticationAttemptState,
} from "./provider_auth_projection";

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
  let disposed = false;

  const clearAttemptPersistence = async (sourceId: string) => {
    if (props.hostId) await Storage.removeItem(attemptStorageKey(props.hostId, sourceId)).catch(() => undefined);
  };

  const setAttempt = (next: AuthenticationAttemptDto | null) => {
    attempt.set(next);
    const sourceId = next?.sourceId || source()?.id;
    if (!props.hostId || !sourceId || !next) return;
    if (isAuthenticationAttemptTerminal(next.state)) {
      void clearAttemptPersistence(sourceId);
      return;
    }
    void Storage.setItem(attemptStorageKey(props.hostId, sourceId), next.id).catch(() => undefined);
  };

  const load = async () => {
    if (!props.hostId) return;
    loading.set(true);
    error.set(null);
    notice.set(null);
    try {
      api = HostRuntime.getApi(props.hostId);
      if (typeof api.listAuthSources !== "function") {
        notice.set(t("settingsProviders.authUnsupportedBody"));
        return;
      }
      const result = await api.listAuthSources(true);
      if (disposed) return;
      if (result.error) {
        notice.set(isUnsupportedError(result.error.code) || isUnsupportedError(result.error.message)
          ? t("settingsProviders.authUnsupportedBody")
          : result.error.message);
        return;
      }
      const matched = findAuthenticationSource(result.sources, props.providerId);
      source.set((matched as AuthenticationSourceDto | null));
      if (!matched) return;

      stopAttemptUpdates = api.onAuthAttemptUpdate((event) => {
        if (event.hostId === props.hostId && event.attempt.sourceId === matched.id) {
          setAttempt(event.attempt);
        }
      });
      const persistedId = await Storage.getItem(attemptStorageKey(props.hostId, matched.id));
      if (!persistedId || disposed) return;
      const observed = await api.observeAuthAttempt(persistedId);
      if (disposed) return;
      if (observed.error) {
        await clearAttemptPersistence(matched.id);
        return;
      }
      setAttempt(observed.attempt ?? null);
    } catch (err) {
      if (!disposed) {
        if (isUnsupportedError(err)) notice.set(t("settingsProviders.authUnsupportedBody"));
        else error.set(String(err));
      }
    } finally {
      if (!disposed) loading.set(false);
    }
  };

  cleanup(() => {
    disposed = true;
    stopAttemptUpdates?.();
    stopAttemptUpdates = null;
    api?.dispose();
    api = null;
  });

  queueMicrotask(() => void load());

  const start = async (method: AuthenticationMethodDto) => {
    if (!api || !source() || submitting()) return;
    submitting.set(true);
    error.set(null);
    notice.set(null);
    try {
      const result = await api.startAuthAttempt({
        sourceId: source()!.id,
        methodId: method.id,
        isLocalClient: true,
      });
      if (result.error) {
        error.set(result.error.message);
      } else {
        setAttempt(result.attempt ?? null);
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
      else if (result.attempt) setAttempt(result.attempt);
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
        setAttempt({ ...current, state: "cancelled", message: t("settingsProviders.authCancelled") });
      }
    } catch (err) {
      error.set(String(err));
    } finally {
      submitting.set(false);
    }
  };

  return (
    <Surface testID={`provider-auth-section-${props.providerId}`} variant="muted" class="gap-2 border border-border/60 p-3">
      <View class="flex-row items-center justify-between gap-2">
        <Text role="header" class="text-xs font-semibold text-foreground">
          {t("settingsProviders.authHeading")}
        </Text>
        {source() ? (
          <Badge variant={source()!.status === "connected" ? "success" : "outline"} size="sm">
            {source()!.status}
          </Badge>
        ) : null}
      </View>
      {loading() ? <Spinner accessibilityLabel={t("ui.loading")} /> : null}
      {notice() ? <Text testID={`provider-auth-unsupported-${props.providerId}`} class="text-xs text-warning">{notice()}</Text> : null}
      {error() ? <Text testID={`provider-auth-error-${props.providerId}`} class="text-xs text-destructive">{error()}</Text> : null}
      {source() ? (
        <View class="gap-2">
          {source()!.description ? <Text class="text-xs text-muted-foreground">{source()!.description}</Text> : null}
          {source()!.accountLabel ? <Text class="text-xs text-muted-foreground">{source()!.accountLabel}</Text> : null}
          {source()!.methods.length > 0 && !attempt() ? (
            <View class="flex-row flex-wrap gap-1.5">
              {source()!.methods.map((method) => (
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
            </View>
          ) : null}
          {attempt() ? (
            <View testID={`provider-auth-attempt-${attempt()!.id}`} class="gap-2 border-t border-border/60 pt-2">
              <View class="flex-row flex-wrap items-center gap-1.5">
                <Badge variant={normalizeAuthenticationAttemptState(attempt()!.state) === "failed" ? "destructive" : "outline"} size="sm">
                  {normalizeAuthenticationAttemptState(attempt()!.state)}
                </Badge>
                {attempt()!.message ? <Text class="text-xs text-muted-foreground">{attempt()!.message}</Text> : null}
              </View>
              {attempt()!.error ? <Text class="text-xs text-destructive">{attempt()!.error}</Text> : null}
              {attempt()!.prompt ? (
                <View class="gap-2">
                  <Text class="text-xs text-foreground">{attempt()!.prompt!.message || attempt()!.prompt!.label}</Text>
                  {attempt()!.prompt!.url ? (
                    <Text testID="provider-auth-prompt-url" class="font-mono text-xs text-muted-foreground">{attempt()!.prompt!.url}</Text>
                  ) : null}
                  {attempt()!.prompt!.userCode ? (
                    <Text testID="provider-auth-user-code" class="font-mono text-sm font-semibold text-foreground">{attempt()!.prompt!.userCode}</Text>
                  ) : null}
                  {attempt()!.prompt!.kind !== "url" ? (
                    <Field label={attempt()!.prompt!.label}>
                      <Input
                        testID="provider-auth-prompt-input"
                        size="sm"
                        value={input()}
                        placeholder={attempt()!.prompt!.placeholder ?? undefined}
                        masked={attempt()!.prompt!.kind === "secret"}
                        onChange={({ value }) => input.set(value)}
                        accessibilityLabel={attempt()!.prompt!.label}
                      />
                    </Field>
                  ) : null}
                  {attempt()!.prompt!.kind !== "url" ? (
                    <Button testID="provider-auth-submit" variant="secondary" size="sm" disabled={submitting()} loading={submitting()} onPress={() => void submit()}>
                      {t("settingsProviders.authSubmit")}
                    </Button>
                  ) : null}
                </View>
              ) : null}
              {!isAuthenticationAttemptTerminal(attempt()!.state) ? (
                <Button testID="provider-auth-cancel" variant="outline" size="sm" disabled={submitting()} onPress={() => void cancel()}>
                  {t("settingsProviders.authCancel")}
                </Button>
              ) : null}
            </View>
          ) : null}
        </View>
      ) : null}
      {!source() && !loading() && !notice() && !error() ? (
        <Text class="text-xs text-muted-foreground">{t("settingsProviders.authUnavailable")}</Text>
      ) : null}
    </Surface>
  );
}
