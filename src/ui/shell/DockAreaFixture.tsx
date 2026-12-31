import { mount, Text, View } from "nsh";
import { Window } from "nsh/desktop";
import { DockArea, type DockAreaLayout } from "./DockArea";

const DEFAULT_LAYOUT: DockAreaLayout = {
  center: {
    type: "tabs",
    panels: ["tab-a"],
    activeIndex: 0,
  },
};

const CUSTOM_LAYOUT: DockAreaLayout = {
  center: {
    type: "tabs",
    panels: ["tab-b"],
    activeIndex: 0,
  },
};

function DockAreaFixture() {
  return (
    <View class="flex-1 gap-4 bg-background p-4">
      <View class="h-48">
        <DockArea
          testID="dock-default"
          defaultLayout={DEFAULT_LAYOUT}
          renderTab={({ panel }) => (
            <Text testID={`default-tab-${panel}`} class="text-xs">
              Default Tab
            </Text>
          )}
          renderPanel={() => (
            <View class="flex-1 p-3">
              <Text class="text-sm text-foreground">Default Panel</Text>
            </View>
          )}
        />
      </View>

      <View class="h-48">
        <DockArea
          testID="dock-custom"
          defaultLayout={CUSTOM_LAYOUT}
          groupClass="min-h-0 min-w-0 flex-1 overflow-hidden bg-surface-0"
          tabBarClass="min-h-9 flex-row items-center gap-1 border-b border-border bg-surface-0 px-2"
          tabClass="flex-row items-center gap-1 rounded-md px-2 py-1 text-muted-foreground hover:bg-surface-hover selected:bg-surface-2 selected:text-foreground"
          contentClass="min-h-0 min-w-0 flex-1 bg-surface-0"
          dockClass="min-h-0 min-w-0 border-border bg-surface-0"
          renderTab={({ panel }) => (
            <Text testID={`custom-tab-${panel}`} class="text-xs">
              Custom Tab
            </Text>
          )}
          renderPanel={() => (
            <View class="flex-1 p-3">
              <Text class="text-sm text-foreground">Custom Panel</Text>
            </View>
          )}
        />
      </View>
    </View>
  );
}

mount(() => <Window id="dock-area-fixture">{DockAreaFixture}</Window>);
