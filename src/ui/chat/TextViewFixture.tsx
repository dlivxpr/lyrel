import { mount, Scroll, View } from "nsh";
import { Window } from "nsh/desktop";
import { TextView } from "./TextView";

const SAMPLE_MARKDOWN = `
> [!NOTE]
> Note alert body

> [!TIP]
> Tip alert body

> [!IMPORTANT]
> Important alert body

> [!WARNING]
> Warning alert body

> [!CAUTION]
> Caution alert body

$$
E = mc^2
$$
`.trim();

function TextViewFixture() {
  return (
    <Scroll class="flex-1 bg-background" contentClass="p-4">
      <View class="gap-4">
        <TextView testID="tv-alerts-math" markdown={SAMPLE_MARKDOWN} />
      </View>
    </Scroll>
  );
}

mount(() => <Window id="text-view-fixture">{TextViewFixture}</Window>);
