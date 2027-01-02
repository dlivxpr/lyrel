import { Buffer } from "buffer";
import { mount, signal, Text, View, type JSX } from "nsh";
import { Button, Input } from "../controls";
import { Terminal, type TerminalRef } from "./Terminal";

function red2x2RgbaB64(): string {
  return Buffer.from([
    255, 0, 0, 255, 255, 0, 0, 255, 255, 0, 0, 255, 255, 0, 0, 255,
  ]).toString("base64");
}

export default function TerminalFixture(): JSX.Element {
  let termRef: TerminalRef | null = null;
  const sentData = signal<string[]>([]);
  const titles = signal<string[]>([]);
  const bells = signal(0);
  const lastSize = signal("0x0");
  const exportedText = signal("");

  const write = (seq: string) => {
    termRef?.write(seq);
  };

  return (
    <View testID="ui-terminal-fixture-root" class="flex-1 bg-background text-foreground">
      <View class="flex-row flex-wrap items-center gap-1 border-b border-border bg-muted p-1">
        <Text testID="ui-term-data">{JSON.stringify(sentData())}</Text>
        <Text testID="ui-term-titles">{titles().join("|")}</Text>
        <Text testID="ui-term-bells">{`bells:${bells()}`}</Text>
        <Text testID="ui-term-size">{lastSize()}</Text>
        <Text testID="ui-term-exported">{`exported:${exportedText()}`}</Text>

        <Button
          testID="btn-write-u1-image"
          size="sm"
          variant="outline"
          onPress={() => {
            const b64 = red2x2RgbaB64();
            write(
              `\x1b_Ga=T,f=32,s=2,v=2,i=42,U=1,c=4,r=2,q=2;${b64}\x1b\\` +
                `\x1b[1;1H\x1b[38;2;0;0;42m\u{10EEEE}\u{0305}\u{0305}\u{10EEEE}\u{10EEEE}\u{10EEEE}\x1b[0m CLEAN_U1\r\n` +
                `\x1b[38;2;0;0;42m\u{10EEEE}\u{030D}\u{0305}\u{10EEEE}\u{10EEEE}\u{10EEEE}\x1b[0m`,
            );
          }}
        >
          Write U1
        </Button>

        <Button
          testID="btn-delete-u1-image"
          size="sm"
          variant="outline"
          onPress={() => write("\x1b_Ga=d,d=I,i=42\x1b\\")}
        >
          Delete U1
        </Button>

        <Button
          testID="btn-write-direct-image"
          size="sm"
          variant="outline"
          onPress={() => {
            const b64 = red2x2RgbaB64();
            write(
              `\x1b[2;3H\x1b_Ga=T,f=32,s=2,v=2,i=7,p=1,x=1,y=0,w=1,h=2,c=3,r=2,q=2;${b64}\x1b\\`,
            );
          }}
        >
          Write Direct
        </Button>

        <Button
          testID="btn-delete-direct-image"
          size="sm"
          variant="outline"
          onPress={() => write("\x1b_Ga=d,d=A\x1b\\")}
        >
          Delete Direct
        </Button>

        <Button
          testID="btn-write-queries"
          size="sm"
          variant="outline"
          onPress={() =>
            write(
              "\x1b]2;RioTitle\x07\x07\x1b[c\x1b[6n\x1b_Gi=31,s=1,v=1,a=q,t=d,f=24;AAAA\x1b\\\x1b]11;?\x07",
            )
          }
        >
          Queries
        </Button>

        <Button
          testID="btn-enable-kitty-keys"
          size="sm"
          variant="outline"
          onPress={() => write("\x1b[>1u")}
        >
          Enable Kitty Keys
        </Button>

        <Button
          testID="btn-disable-kitty-keys"
          size="sm"
          variant="outline"
          onPress={() => write("\x1b[<u")}
        >
          Disable Kitty Keys
        </Button>

        <Button
          testID="btn-enable-dec1004"
          size="sm"
          variant="outline"
          onPress={() => write("\x1b[?1004h")}
        >
          Enable Focus
        </Button>

        <Button
          testID="btn-disable-dec1004"
          size="sm"
          variant="outline"
          onPress={() => write("\x1b[?1004l")}
        >
          Disable Focus
        </Button>

        <Button
          testID="btn-export-text"
          size="sm"
          variant="outline"
          onPress={() => {
            void termRef?.text().then((txt) => exportedText.set(txt));
          }}
        >
          Export Text
        </Button>

        <Button
          testID="btn-reset-term"
          size="sm"
          variant="outline"
          onPress={() => termRef?.reset()}
        >
          Reset
        </Button>

        <Button
          testID="btn-focus-term"
          size="sm"
          variant="outline"
          onPress={() => termRef?.focus()}
        >
          Focus Term
        </Button>

        <Button
          testID="btn-clear-data"
          size="sm"
          variant="outline"
          onPress={() => sentData.set([])}
        >
          Clear Data
        </Button>

        <Input
          testID="outside-blur-input"
          size="sm"
          value=""
          placeholder="Blur target"
          accessibilityLabel="Outside blur input"
          class="w-32"
        />
      </View>

      <Terminal
        ref={(ref) => {
          termRef = ref;
        }}
        testID="ui-terminal-surface"
        class="min-h-0 flex-1"
        scrollback={1000}
        onData={({ data }) => sentData.update((prev) => [...prev, data])}
        onResize={({ cols, rows }) => lastSize.set(`${cols}x${rows}`)}
        onTitleChange={({ title }) => titles.update((prev) => [...prev, title])}
        onBell={() => bells.update((n) => n + 1)}
      />
    </View>
  );
}

mount(() => <TerminalFixture />);
