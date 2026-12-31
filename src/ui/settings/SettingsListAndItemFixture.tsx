import { mount, signal, Text, View } from "nsh";
import { Window } from "nsh/desktop";
import { Button } from "../controls";
import { SettingsCard, SettingsListAndItem } from "./index";

function SettingsListAndItemFixture() {
  const openKey = signal<string | null>(null);

  return (
    <View class="flex-1 bg-background">
      <SettingsListAndItem
        testID="list-and-item-root"
        listKey="agent-profiles"
        title="Agent profiles"
        description="保存可快速选用的智能体设置，智能体与工作区配置可随时复用和共享，便于在多个会话之间快速切换默认参数。"
        descriptionTestID="fixture-list-description"
        listWidth="wide"
        action={{
          label: "New",
          icon: "plus",
          testID: "fixture-new-btn",
          onPress: () => openKey.set("new"),
        }}
        list={
          <SettingsCard testID="fixture-empty-card">
            <View class="gap-2 p-4">
              <Text testID="fixture-empty-cjk-text" class="w-full min-w-0 text-sm text-muted-foreground">
                暂无智能体配置。添加一个以便使用已保存的提供方和默认设置来启动对话。
              </Text>
              <Button
                testID="fixture-open-btn"
                variant="outline"
                size="sm"
                onPress={() => openKey.set("alpha")}
              >
                Open detail
              </Button>
            </View>
          </SettingsCard>
        }
        item={
          openKey()
            ? {
                key: openKey()!,
                page: (
                  <View testID="fixture-detail-body" class="gap-3">
                    <Text class="text-base font-medium text-foreground">
                      {`Detail: ${openKey()}`}
                    </Text>
                    <Button
                      testID="fixture-close-btn"
                      variant="ghost"
                      size="sm"
                      onPress={() => openKey.set(null)}
                    >
                      Close detail
                    </Button>
                  </View>
                ),
              }
            : null
        }
        onBack={() => openKey.set(null)}
      />
    </View>
  );
}

mount(() => <Window id="settings-list-and-item-fixture">{SettingsListAndItemFixture}</Window>);
