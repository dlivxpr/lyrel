import { Text, View, type JSX } from "nsh";
import { Icon, type IconName, type IconTone } from "../icons";

/** Props for the structured [`Empty`] state primitive. */
export interface EmptyProps {
  /** Optional single-family Lucide icon displayed above the title. */
  icon?: IconName;
  /** Optional semantic tone for the icon. Defaults to `"muted-foreground"`. */
  iconTone?: IconTone;
  /** Primary empty-state heading. */
  title: string;
  /** Optional short explanatory copy describing how to proceed. */
  description?: string;
  /** Optional action slot (typically a [`Button`]). */
  action?: JSX.Element;
  /** Optional stable test identifier. */
  testID?: string;
  /** Optional layout-only classes. */
  class?: string;
}

/**
 * Structured empty-state container using semantic theme tokens and Lucide icons.
 */
export function Empty(props: EmptyProps): JSX.Element {
  return (
    <View
      testID={props.testID}
      class={`items-center justify-center gap-2 px-6 py-8 ${props.class ?? ""}`}
    >
      {() =>
        props.icon ? (
          <View class="mb-1 size-10 items-center justify-center rounded-full border border-border bg-muted">
            <Icon name={props.icon} size="lg" tone={props.iconTone ?? "muted-foreground"} />
          </View>
        ) : null
      }
      <Text class="text-center text-sm font-semibold text-foreground">{props.title}</Text>
      {() =>
        props.description ? (
          <Text class="max-w-72 text-center text-xs text-muted-foreground">
            {props.description}
          </Text>
        ) : null
      }
      {() => (props.action ? <View class="mt-2">{props.action}</View> : null)}
    </View>
  );
}
