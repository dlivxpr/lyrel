import { signal, Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import { Button, Field, Input, Select, Surface, Switch } from "../ui";
import { deepFreeze } from "./frozen_state";

/** Field definition supported by `DeclarativeSchemaForm`. */
export type DeclarativeFieldSchema =
  | {
      readonly kind: "text";
      readonly key: string;
      readonly label: string;
      readonly description?: string;
      readonly placeholder?: string;
      readonly required?: boolean;
      readonly defaultValue?: string;
    }
  | {
      readonly kind: "number";
      readonly key: string;
      readonly label: string;
      readonly description?: string;
      readonly required?: boolean;
      readonly min?: number;
      readonly max?: number;
      readonly defaultValue?: number;
    }
  | {
      readonly kind: "boolean";
      readonly key: string;
      readonly label: string;
      readonly description?: string;
      readonly defaultValue?: boolean;
    }
  | {
      readonly kind: "select";
      readonly key: string;
      readonly label: string;
      readonly description?: string;
      readonly required?: boolean;
      readonly options: readonly { readonly value: string; readonly label: string }[];
      readonly defaultValue?: string;
    };

/** Declarative action button descriptor rendered below schema fields. */
export interface DeclarativeActionSchema {
  readonly id: string;
  readonly label: string;
  readonly variant?: "primary" | "secondary" | "outline" | "destructive";
  readonly disabled?: boolean;
}

/** Complete Layer 2 declarative Settings/Actions schema. */
export interface DeclarativePluginSchema {
  readonly title: string;
  readonly description?: string;
  readonly fields: readonly DeclarativeFieldSchema[];
  readonly actions?: readonly DeclarativeActionSchema[];
}

export interface DeclarativeSchemaFormProps {
  /** Schema definition provided by the remote or unsigned plugin. */
  schema: DeclarativePluginSchema;
  /** Controlled or initial field values. */
  initialValues?: Readonly<Record<string, string | number | boolean>>;
  /** Called when the user triggers a declarative action with validated values. */
  onAction?: (
    actionId: string,
    values: Readonly<Record<string, string | number | boolean>>,
  ) => void | Promise<void>;
  /** Optional stable test identifier. */
  testID?: string;
}

/**
 * Layer 2 declarative Settings & Actions form renderer built exclusively on `src/ui/`.
 * Validates required fields and numeric bounds before invoking `onAction`.
 */
export function DeclarativeSchemaForm(props: DeclarativeSchemaFormProps): JSX.Element {
  const seed: Record<string, string | number | boolean> = {};
  const fieldTextDrafts = new Map<string, ReturnType<typeof signal<string>>>();
  const fieldValueSignals = new Map<
    string,
    ReturnType<typeof signal<string | number | boolean>>
  >();
  const fieldErrorSignals = new Map<string, ReturnType<typeof signal<string | undefined>>>();

  for (const field of props.schema.fields) {
    const initial = props.initialValues?.[field.key];
    let initialVal: string | number | boolean;
    if (initial !== undefined) {
      initialVal = initial;
    } else if (field.defaultValue !== undefined) {
      initialVal = field.defaultValue;
    } else if (field.kind === "boolean") {
      initialVal = false;
    } else if (field.kind === "number") {
      initialVal = 0;
    } else {
      initialVal = "";
    }
    seed[field.key] = initialVal;
    fieldValueSignals.set(field.key, signal<string | number | boolean>(initialVal));
    fieldErrorSignals.set(field.key, signal<string | undefined>(undefined));
    if (field.kind === "text" || field.kind === "number") {
      fieldTextDrafts.set(field.key, signal<string>(String(initialVal ?? "")));
    }
  }

  const values: Record<string, string | number | boolean> = { ...seed };
  const pendingAction = signal<string | null>(null);
  const statusText = signal<string | null>(null);

  const setValue = (key: string, next: string | number | boolean) => {
    values[key] = next;
    fieldValueSignals.get(key)?.set(next);
    const errSig = fieldErrorSignals.get(key);
    if (errSig && errSig() !== undefined) {
      errSig.set(undefined);
    }
  };

  const validateAll = (): boolean => {
    let valid = true;
    for (const field of props.schema.fields) {
      const val = values[field.key];
      let err: string | undefined;
      if (field.kind === "text" && field.required && String(val ?? "").trim().length === 0) {
        err = t("plugins.runtime.schemaFieldRequired", { field: field.label });
      }
      if (field.kind === "select" && field.required && String(val ?? "").trim().length === 0) {
        err = t("plugins.runtime.schemaFieldRequired", { field: field.label });
      }
      if (field.kind === "number") {
        const rawText = typeof val === "string" ? val.trim() : "";
        const num = rawText === "" && typeof val === "string" ? Number.NaN : Number(val);
        if (!Number.isFinite(num)) {
          err = t("plugins.runtime.schemaNumberInvalid", { field: field.label });
        } else if (field.min !== undefined && num < field.min) {
          err = t("plugins.runtime.schemaNumberMin", {
            field: field.label,
            min: field.min,
          });
        } else if (field.max !== undefined && num > field.max) {
          err = t("plugins.runtime.schemaNumberMax", {
            field: field.label,
            max: field.max,
          });
        }
      }
      fieldErrorSignals.get(field.key)?.set(err);
      if (err !== undefined) {
        valid = false;
      }
    }
    return valid;
  };

  const triggerAction = async (action: DeclarativeActionSchema) => {
    if (pendingAction() !== null || action.disabled) return;
    if (!validateAll()) {
      statusText.set(t("plugins.runtime.schemaValidationFailed"));
      return;
    }
    pendingAction.set(action.id);
    statusText.set(null);
    try {
      await props.onAction?.(action.id, deepFreeze({ ...values }));
      statusText.set(t("plugins.runtime.schemaActionComplete", { action: action.label }));
    } catch (err) {
      statusText.set(err instanceof Error ? err.message : String(err));
    } finally {
      pendingAction.set(null);
    }
  };

  const baseId = () => props.testID ?? "plugin-schema-form";

  return (
    <Surface testID={baseId()} variant="card" bordered radius="md" class="gap-3 p-3">
      <View class="gap-0.5">
        <Text role="header" class="text-xs font-semibold text-foreground">
          {props.schema.title}
        </Text>
        {props.schema.description ? (
          <Text class="text-xs text-muted-foreground">{props.schema.description}</Text>
        ) : null}
      </View>

      <View class="gap-2.5">
        {props.schema.fields.map((field) => {
          const fieldId = `${baseId()}-field-${field.key}`;
          const valueSig = fieldValueSignals.get(field.key)!;
          const errorSig = fieldErrorSignals.get(field.key)!;
          if (field.kind === "boolean") {
            return (
              <Switch
                testID={fieldId}
                size="sm"
                checked={Boolean(valueSig())}
                onChange={({ checked }) => setValue(field.key, checked)}
              >
                {field.label}
              </Switch>
            );
          }
          if (field.kind === "select") {
            return (
              <Field
                label={field.label}
                description={field.description}
                error={errorSig()}
              >
                <Select
                  testID={fieldId}
                  size="sm"
                  value={String(valueSig() ?? "")}
                  accessibilityLabel={field.label}
                  items={field.options.map((opt) => ({ value: opt.value, title: opt.label }))}
                  onChange={({ value }) => setValue(field.key, value ?? "")}
                />
              </Field>
            );
          }
          if (field.kind === "number") {
            const draftSig = fieldTextDrafts.get(field.key)!;
            return (
              <Field
                label={field.label}
                description={field.description}
                error={errorSig()}
              >
                <Input
                  testID={fieldId}
                  size="sm"
                  value={draftSig()}
                  accessibilityLabel={field.label}
                  onChange={({ value }) => {
                    draftSig.set(value);
                    if (value.trim() === "") {
                      setValue(field.key, "");
                      return;
                    }
                    const parsed = Number(value);
                    setValue(field.key, Number.isFinite(parsed) ? parsed : value);
                  }}
                />
              </Field>
            );
          }
          const draftSig = fieldTextDrafts.get(field.key)!;
          return (
            <Field
              label={field.label}
              description={field.description}
              error={errorSig()}
            >
              <Input
                testID={fieldId}
                size="sm"
                value={draftSig()}
                placeholder={field.placeholder}
                accessibilityLabel={field.label}
                onChange={({ value }) => {
                  draftSig.set(value);
                  setValue(field.key, value);
                }}
              />
            </Field>
          );
        })}
      </View>

      {() =>
        props.schema.actions && props.schema.actions.length > 0 ? (
          <View class="flex-row flex-wrap items-center gap-2 pt-1">
            {props.schema.actions.map((action) => (
              <Button
                testID={`${baseId()}-action-${action.id}`}
                variant={action.variant ?? "primary"}
                size="sm"
                loading={pendingAction() === action.id}
                disabled={
                  action.disabled ||
                  (pendingAction() !== null && pendingAction() !== action.id)
                }
                onPress={() => void triggerAction(action)}
              >
                {action.label}
              </Button>
            ))}
          </View>
        ) : null
      }

      {() =>
        statusText() ? (
          <Text testID={`${baseId()}-status`} class="text-xs text-muted-foreground">
            {statusText()}
          </Text>
        ) : null
      }
    </Surface>
  );
}
