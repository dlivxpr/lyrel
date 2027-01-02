import { mount, Text, View } from "nsh";
import { Window } from "nsh/desktop";
import { BrandMark } from "./BrandMark";
import { FileIcon } from "./FileIcon";
import { Icon } from "./Icon";
import { ProviderIcon } from "./ProviderIcon";

const CASES: readonly { id: string; provider: string; svg?: string }[] = [
  { id: "builtin-claude", provider: "claude" },
  { id: "builtin-unknown", provider: "unknown-provider" },
  {
    id: "custom-valid",
    provider: "custom-valid",
    svg: '<svg viewBox="0 0 24 24"><circle cx="12" cy="12" r="8"/></svg>',
  },
  { id: "bad-script", provider: "bad-script", svg: "<svg><script>alert(1)</script></svg>" },
  { id: "bad-script-compact", provider: "bad-script-compact", svg: "<svg><script/></svg>" },
  {
    id: "bad-onload",
    provider: "bad-onload",
    svg: '<svg onload="alert(1)"><path d="M0 0h1"/></svg>',
  },
  {
    id: "bad-foreign-object",
    provider: "bad-foreign-object",
    svg: "<svg><foreignObject/></svg>",
  },
  { id: "bad-style", provider: "bad-style", svg: "<svg><style>path{fill:red}</style></svg>" },
  {
    id: "bad-javascript-url",
    provider: "bad-javascript-url",
    svg: '<svg><a href="javascript:alert(1)"/></svg>',
  },
  {
    id: "bad-external-href",
    provider: "bad-external-href",
    svg: '<svg><use href="https://evil.example/icon.svg"/></svg>',
  },
  {
    id: "bad-external-xlink",
    provider: "bad-external-xlink",
    svg: '<svg xmlns:xlink="http://www.w3.org/1999/xlink"><image xlink:href="icon.png"/></svg>',
  },
  { id: "bad-malformed", provider: "bad-malformed", svg: "<svg><path" },
];

function IconsFixture() {
  const reported: string[] = [];

  return (
    <View class="flex-1 gap-2 bg-background p-4">
      <BrandMark testID="brand-mark-badge" variant="badge" size="lg" accessibilityLabel="Lyrel badge" />
      <BrandMark testID="brand-mark-mono" variant="mark" size="md" tone="foreground" accessibilityLabel="Lyrel mark" />
      <Icon testID="icon-check" name="check" size="md" tone="success" accessibilityLabel="Done" />
      <FileIcon testID="file-rs" fileName="ext/lyrel-native/src/lib.rs" size="md" accessibilityLabel="Rust file" />
      <FileIcon testID="file-folder" fileName="src" isFolder size="md" accessibilityLabel="Folder" />

      {CASES.map((entry) => (
        <View class="flex-row items-center gap-2">
          <ProviderIcon
            testID={`provider-${entry.id}`}
            provider={entry.provider}
            svg={entry.svg}
            size="md"
            onFallback={({ reason }) => reported.push(`${entry.id}:${reason}`)}
          />
          <Text testID={`label-${entry.id}`} class="text-xs text-foreground">
            {entry.id}
          </Text>
        </View>
      ))}
    </View>
  );
}

mount(() => <Window id="icons-fixture">{IconsFixture}</Window>);
