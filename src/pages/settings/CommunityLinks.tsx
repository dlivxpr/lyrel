import { openUrl, Text, View, type JSX } from "nsh";
import { Button, Icon } from "../../ui";

/**
 * Centered community action row (`Star`, `Sponsor`, `Community`) matching Paseo's
 * `components/community-links.tsx` at the bottom of Settings -> About.
 */
export function CommunityLinks(): JSX.Element {
  return (
    <View
      testID="community-links-row"
      class="flex-row flex-wrap items-center justify-center gap-1 pt-2"
    >
      <Button
        testID="community-links-github-star"
        variant="ghost"
        size="sm"
        onPress={() => void openUrl("https://github.com/getpaseo/paseo").catch(() => {})}
      >
        <View class="flex-row items-center gap-1.5">
          <Icon name="github" size="sm" tone="muted-foreground" />
          <Text class="text-sm text-muted-foreground">Star</Text>
        </View>
      </Button>
      <Button
        testID="community-links-sponsor"
        variant="ghost"
        size="sm"
        onPress={() => void openUrl("https://github.com/sponsors/boudra").catch(() => {})}
      >
        <View class="flex-row items-center gap-1.5">
          <Icon name="heart" size="sm" tone="muted-foreground" />
          <Text class="text-sm text-muted-foreground">Sponsor</Text>
        </View>
      </Button>
      <Button
        testID="community-links-discord"
        variant="ghost"
        size="sm"
        onPress={() => void openUrl("https://discord.gg/jz8T2uahpH").catch(() => {})}
      >
        <View class="flex-row items-center gap-1.5">
          <Icon name="discord" size="sm" tone="muted-foreground" />
          <Text class="text-sm text-muted-foreground">Community</Text>
        </View>
      </Button>
    </View>
  );
}
