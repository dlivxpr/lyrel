import { signal, Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import { Badge, Counter, Format } from "lyrel-native";
import { Gallery } from "../ui";

// Its count lives in Rust (`ext/lyrel-native/src/lib.rs`).
const counter = new Counter();

/** Preserved Slice 0 UI Gallery debug route with the `lyrel-native` smoke check footer. */
export function GalleryPage(): JSX.Element {
  const count = signal(counter.count);
  return (
    <Gallery
      footer={
        <View class="flex-row flex-wrap items-center justify-between gap-3 rounded-(--radius) border border-border bg-card px-4 py-3">
          <View class="gap-1">
            <Text class="text-xs font-medium text-muted-foreground">
              {t("gallery.controls.nativeSmoke")}
            </Text>
            <Text class="text-sm font-medium text-foreground">
              {count()
                ? t("app.counter.pressed", { times: Format.times(count()) })
                : t("app.counter.empty")}
            </Text>
          </View>
          <Badge label={t("app.counter.action")} onPress={() => count.set(counter.increment())} />
        </View>
      }
    />
  );
}
