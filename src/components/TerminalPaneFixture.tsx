import { cleanup, mount, signal, Storage, Text, View, type JSX } from "nsh";
import { COMMAND_IDS, commandBus, GLOBAL_NON_OVERLAY_WHEN } from "../actions";
import { Button } from "../ui";
import { TerminalPane } from "./TerminalPane";

const FIXTURE_KEY = "lyrel.fixture.terminal.t11";

interface TerminalFixtureConfig {
  hostId: string;
  cwd: string;
  workspaceId?: string;
  initialTerminalId?: string;
  initialProfileId?: string;
  autoCreateCommand?: string;
  autoCreateArgs?: string[];
  autoCreate?: boolean;
  forceMobileAccessory?: boolean;
}

export default function TerminalPaneFixture(): JSX.Element {
  const config = signal<TerminalFixtureConfig | null>(null);
  const lastLink = signal<string>("");
  const resizeLog = signal<string>("");
  const eventLog = signal<string>("");
  const clearInputCount = signal(0);
  const shortcutFiredCount = signal(0);

  const stopCmd = commandBus.registerCommand({
    id: COMMAND_IDS.sidebarToggle,
    label: () => "Test Sidebar Toggle",
    shortcut: "mod+b",
    when: GLOBAL_NON_OVERLAY_WHEN,
    run: () => shortcutFiredCount.update((n) => n + 1),
  });
  const stopKeymap = commandBus.bindKeymap();

  cleanup(() => {
    stopKeymap();
    stopCmd();
    commandBus.setContextFlag("terminal", false);
  });

  void Storage.getItem(FIXTURE_KEY).then((raw) => {
    if (!raw) return;
    try {
      config.set(JSON.parse(raw) as TerminalFixtureConfig);
    } catch {
      // Ignore malformed fixture config.
    }
  });

  return (
    <View testID="terminal-fixture-root" class="flex-1 bg-background text-foreground">
      <View class="flex-row flex-wrap items-center gap-2 border-b border-border bg-muted px-2 py-1">
        <Text testID="fixture-clear-input-count" class="text-xs text-muted-foreground tabular-nums">
          {`clear:${clearInputCount()}`}
        </Text>
        <Text testID="fixture-shortcut-count" class="text-xs text-muted-foreground tabular-nums">
          {`shortcut:${shortcutFiredCount()}`}
        </Text>
        <Text testID="fixture-last-link" class="text-xs text-muted-foreground">
          {`link:${lastLink()}`}
        </Text>
        <Text testID="fixture-resize-log" class="text-xs text-muted-foreground">
          {`resize:${resizeLog()}`}
        </Text>
        <Text testID="fixture-event-log" class="text-xs text-muted-foreground">
          {`events:${eventLog()}`}
        </Text>
        <Button
          testID="fixture-trigger-shortcut-btn"
          size="sm"
          variant="outline"
          onPress={() => void commandBus.execute(COMMAND_IDS.sidebarToggle, "shortcut")}
        >
          Trigger Shortcut
        </Button>
        <Button
          testID="fixture-blur-terminal-btn"
          size="sm"
          variant="ghost"
          onPress={() => commandBus.setContextFlag("terminal", false)}
        >
          Blur
        </Button>
      </View>

      {() => {
        const cfg = config();
        if (!cfg) {
          return (
            <View class="flex-1 items-center justify-center">
              <Text class="text-xs text-muted-foreground">Loading fixture…</Text>
            </View>
          );
        }
        return (
          <TerminalPane
            hostId={cfg.hostId}
            cwd={cfg.cwd}
            workspaceId={cfg.workspaceId}
            initialTerminalId={cfg.initialTerminalId}
            initialProfileId={cfg.initialProfileId}
            autoCreateCommand={cfg.autoCreateCommand}
            autoCreateArgs={cfg.autoCreateArgs}
            autoCreate={cfg.autoCreate}
            forceMobileAccessory={cfg.forceMobileAccessory}
            onWorkspaceLinkJump={(link) => {
              const target = link.line
                ? `${link.path}:${link.line}${link.column ? `:${link.column}` : ""}`
                : link.path;
              lastLink.set(target);
            }}
            onResizeDispatched={(ev) => {
              resizeLog.update((prev) =>
                prev ? `${prev},${ev.intent}:${ev.rows}x${ev.cols}` : `${ev.intent}:${ev.rows}x${ev.cols}`,
              );
            }}
            onStreamEvent={(ev) => {
              eventLog.update((prev) => {
                const items = prev ? prev.split(",") : [];
                if (!items.includes(ev.kind)) items.push(ev.kind);
                return items.join(",");
              });
            }}
            onAccessoryClearInput={() => clearInputCount.update((n) => n + 1)}
          />
        );
      }}
    </View>
  );
}

mount(() => <TerminalPaneFixture />);
