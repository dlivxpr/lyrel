import { context, signal, Text, View, type JSX, type ViewRef } from "nsh";
import { t } from "nsh/i18n";
import { Icon } from "../icons";

/** Reactive state exposed by [`Field`] via context and optional render-prop. */
export interface FieldState {
  /** Whether the field currently has an error or explicit `invalid` state. */
  invalid: () => boolean;
  /** Whether the field is disabled or blocked while submitting. */
  disabled: () => boolean;
  /** Whether an async submission is currently in flight. */
  pending: () => boolean;
  /** Element reference of the active error or description line for `accessibilityDescribedBy`. */
  describedBy: () => ViewRef | null;
  /** Submit handler guarded against duplicate submission while `pending()` is true. */
  submit: () => void;
}

/** Context providing [`Field`] state to nested input and selection controls. */
export const FieldContext = context<FieldState | null>(null);

/** Props for the semantic [`Field`] form composite. */
export interface FieldProps {
  /** Visible field label. */
  label: string;
  /** Marks the field as required. */
  required?: boolean;
  /** Supporting helper description below the control. */
  description?: string;
  /** Inline validation error message. Implies `invalid={true}`. */
  error?: string | null;
  /** Explicit invalid state when no error text is supplied. */
  invalid?: boolean;
  /** Disables nested controls via context. */
  disabled?: boolean;
  /** Marks an async operation or submission as in progress. */
  loading?: boolean;
  /** Optional submit callback guarded against duplicate calls while pending. */
  onSubmit?: () => void | Promise<void>;
  /** Optional stable test identifier. */
  testID?: string;
  /** Optional layout-only classes (width, flex, margin). */
  class?: string;
  /** Control slot (plain elements or reactive render-prop receiving [`FieldState`]). */
  children?: JSX.Element | ((state: FieldState) => JSX.Element);
}

/**
 * Semantic form field composite coordinating label, required indicator,
 * control slot, helper description, inline error, pending status, and
 * duplicate-submit gating.
 */
export function Field(props: FieldProps): JSX.Element {
  const inFlight = signal(false);
  const descriptionRef = signal<ViewRef | null>(null);
  const errorRef = signal<ViewRef | null>(null);

  const isPending = () => Boolean(props.loading || inFlight());
  const hasError = () => Boolean(props.error && props.error.length > 0);
  const isInvalid = () => Boolean(props.invalid || hasError());
  const isDisabled = () => Boolean(props.disabled);
  const describedBy = () => (hasError() ? errorRef() : descriptionRef());

  const submit = () => {
    const handler = props.onSubmit;
    if (!handler || isPending() || isDisabled()) {
      return;
    }
    const result = handler();
    if (result && typeof result.then === "function") {
      inFlight.set(true);
      void Promise.resolve(result).finally(() => {
        inFlight.set(false);
      });
    }
  };

  const state: FieldState = {
    invalid: isInvalid,
    disabled: isDisabled,
    pending: isPending,
    describedBy,
    submit,
  };

  return (
    <FieldContext.Provider value={state}>
      <View testID={props.testID} class={`gap-1.5 ${props.class ?? ""}`}>
        <View class="flex-row items-center justify-between gap-2">
          <View class="flex-row items-center gap-1">
            <Text class="text-sm font-normal text-muted-foreground">{props.label}</Text>
            {() =>
              props.required ? (
                <Text class="text-sm font-normal text-muted-foreground" accessibilityElementsHidden>
                  *
                </Text>
              ) : null
            }
          </View>
          {() =>
            isPending() ? (
              <View class="flex-row items-center gap-1" role="status" accessibilityLabel={t("ui.pending")}>
                <Icon name="loader" size="sm" tone="muted-foreground" />
              </View>
            ) : null
          }
        </View>

        {typeof props.children === "function" ? props.children(state) : props.children}

        {() =>
          props.description ? (
            <Text
              ref={(node) => descriptionRef.set(node)}
              class="text-xs text-muted-foreground"
            >
              {props.description}
            </Text>
          ) : null
        }

        {() =>
          hasError() ? (
            <View
              ref={(node) => errorRef.set(node)}
              role="alert"
              class="flex-row items-center gap-1.5"
            >
              <Icon name="alert-circle" size="sm" tone="destructive" />
              <Text class="text-xs font-medium text-destructive">{props.error}</Text>
            </View>
          ) : null
        }
      </View>
    </FieldContext.Provider>
  );
}
