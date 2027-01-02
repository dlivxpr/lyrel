/**
 * Default + plugin-extensible fenced code block renderer for `TextView`.
 *
 * - Resolves plugin code block renderers case-insensitively by language name.
 * - Passes explicit `"streaming" | "complete"` phase.
 * - Gracefully falls back to the host fallback renderer or default monospace
 *   code block whenever a plugin renderer returns `null` / `undefined` or throws.
 * - Allocates zero persistent signals so it is safe inside recycled `List` rows.
 */
import { Scroll, Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import { Badge, Surface, type TextViewCodeBlock } from "../ui";
import {
  tryRenderPluginCodeBlock,
  type PluginCodeBlockPhase,
} from "./slots/index";

export interface PluginCodeBlockProps {
  /** Code block descriptor emitted by `TextView`. */
  value: TextViewCodeBlock;
  /** Whether the enclosing message is currently streaming or complete. */
  phase: PluginCodeBlockPhase;
  /** Optional host-level fallback renderer. */
  fallback?: (value: TextViewCodeBlock) => JSX.Element;
  /** Optional stable test identifier. */
  testID?: string;
}

/** Built-in semantic monospace code block fallback. */
export function DefaultCodeBlock(props: {
  value: TextViewCodeBlock;
  phase: PluginCodeBlockPhase;
  testID?: string;
}): JSX.Element {
  const langLabel = () => props.value.language?.trim() || t("plugins.interactionSlots.codeBlockPlain");

  return (
    <Surface
      testID={props.testID ?? "default-code-block"}
      variant="muted"
      bordered
      radius="md"
      class="gap-1.5 border border-border bg-muted/60 p-2.5"
    >
      <View class="flex-row items-center justify-between gap-2 border-b border-border/60 pb-1">
        <Badge variant="outline" size="sm">
          {langLabel()}
        </Badge>
        {props.phase === "streaming" ? (
          <Badge variant="info" size="sm">
            {t("plugins.interactionSlots.codeBlockStreaming")}
          </Badge>
        ) : null}
      </View>
      <Scroll horizontal>
        <Text class="font-mono text-xs text-foreground">{props.value.code}</Text>
      </Scroll>
    </Surface>
  );
}

/**
 * Renders a fenced code block via a matching plugin renderer (case-insensitive),
 * smoothly falling back to `props.fallback` or [`DefaultCodeBlock`] when no
 * plugin matches, or when every matching plugin returns `null`/`undefined`/throws.
 */
export function PluginCodeBlock(props: PluginCodeBlockProps): JSX.Element {
  const pluginRendered = tryRenderPluginCodeBlock({
    code: props.value.code,
    language: props.value.language,
    phase: props.phase,
    meta: props.value.meta,
  });

  if (pluginRendered !== null) {
    return (
      <View testID={props.testID ?? "plugin-code-block"} class="w-full">
        {pluginRendered}
      </View>
    );
  }

  if (props.fallback) {
    return props.fallback(props.value);
  }

  return (
    <DefaultCodeBlock
      value={props.value}
      phase={props.phase}
      testID={props.testID ? `${props.testID}-fallback` : "default-code-block"}
    />
  );
}
