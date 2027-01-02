import { Clipboard, cleanup, mount, signal, Storage, Text, View, type JSX } from "nsh";
import { DesktopDaemon, HostRuntime, type HostApi, type TerminalInfoDto, type TerminalStreamEventDto } from "lyrel-native";
import { COMMAND_IDS, commandBus, GLOBAL_NON_OVERLAY_WHEN } from "../actions";
import { applyPresetTheme, Button, DockArea, type DockAreaLayout } from "../ui";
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
  reattachExisting?: boolean;
  forceMobileAccessory?: boolean;
  mockMode?: boolean;
  reducedMotion?: boolean;
  showToolbar?: boolean;
  preseededTerminals?: Array<{
    terminalId: string;
    title: string;
    workspaceId?: string;
    profileId?: string;
    alive?: boolean;
    replayOutput?: string;
  }>;
  customTerminalNewTabCommand?: boolean;
  daemonExecutable?: string;
  daemonHome?: string;
  useDockArea?: boolean;
  listTerminalsDelayMs?: number;
  secondPane?: boolean;
  mockCommandOutput?: {
    output: string | null;
    exitCode: number | null;
    running: boolean;
    truncated: boolean;
  };
}

export default function TerminalPaneFixture(): JSX.Element {
  const config = signal<TerminalFixtureConfig | null>(null);
  const lastLink = signal<string>("");
  const resizeLog = signal<string>("");
  const eventLog = signal<string>("");
  const clearInputCount = signal(0);
  const copyTriggeredCount = signal(0);
  const shortcutFiredCount = signal(0);
  const newTabCommandCount = signal(0);
  const createdCommands = signal<string[]>([]);
  const createdCwds = signal<string[]>([]);
  const sentInputs = signal<string[]>([]);
  const sentPalettes = signal<Array<{ terminalId: string; background?: string; foreground?: string; ansiCount: number }>>([]);
  const splitLog = signal<string[]>([]);
  const splitCwdLog = signal<string[]>([]);
  const lastTitle = signal<string>("none");
  const lastCwd = signal<string>("none");
  const focusAckCount = signal(0);
  const closeCount = signal(0);
  const clipboardSnapshot = signal<string>("unset");
  const paneMounted = signal(true);
  const daemonStopped = signal(false);
  const fixtureError = signal<string | null>(null);
  const dockActiveTab = signal<"term" | "other">("term");
  let startedDaemonHome: string | null = null;
  let emitMockCwdChange: ((nextCwd: string | null) => void) | null = null;
  let emitMockAttention: ((reason: "finished" | "needs_input") => void) | null = null;
  let emitMockProgramStatus:
    | ((opts: {
        targetIndex?: number;
        activityState: string;
        requiresAttention: boolean;
        attentionReason?: string | null;
        programApp?: string | null;
        blockedKind?: string | null;
        progress?: number | null;
        statusTitle?: string | null;
        statusMessage?: string | null;
      }) => void)
    | null = null;

  const createMockApi = (cfg: TerminalFixtureConfig): HostApi => {
    let seq = 0;
    const listeners = new Set<(ev: TerminalStreamEventDto) => void>();
    const replayById = new Map<string, string>();
    const terminals: TerminalInfoDto[] = (cfg.preseededTerminals ?? []).map((item) => {
      if (item.replayOutput) {
        replayById.set(item.terminalId, item.replayOutput);
      }
      return {
        terminalId: item.terminalId,
        title: item.title,
        cwd: cfg.cwd,
        workspaceId: item.workspaceId ?? cfg.workspaceId ?? null,
        profileId: item.profileId ?? "powershell",
        pid: 2000 + (++seq),
        alive: item.alive ?? true,
        rows: 24,
        cols: 80,
        createdAt: new Date().toISOString(),
        latestRevision: 5,
        activityState: "idle",
        requiresAttention: false,
      };
    });
    const emit = (ev: TerminalStreamEventDto) => {
      for (const cb of listeners) cb(ev);
    };
    emitMockCwdChange = (nextCwd: string | null) => {
      const target = terminals[terminals.length - 1];
      if (!target) return;
      const updated: TerminalInfoDto = { ...target, cwd: nextCwd };
      terminals[terminals.length - 1] = updated;
      const payload: Record<string, unknown> = {
        terminalId: updated.terminalId,
        removed: false,
        terminal: {
          terminalId: updated.terminalId,
          title: updated.title,
          alive: updated.alive,
          rows: updated.rows,
          cols: updated.cols,
          ...(nextCwd ? { cwd: nextCwd } : {}),
        },
      };
      emit({
        kind: "changed",
        hostId: "mock",
        terminalId: updated.terminalId,
        data: JSON.stringify(payload),
      });
    };
    emitMockProgramStatus = (opts) => {
      const idx = opts.targetIndex ?? 0;
      const target = terminals[idx];
      if (!target) return;
      const updated: TerminalInfoDto = {
        ...target,
        activityState: opts.activityState,
        requiresAttention: opts.requiresAttention,
        attentionReason: opts.attentionReason ?? null,
        programApp: opts.programApp ?? null,
        blockedKind: opts.blockedKind ?? null,
        progress: opts.progress ?? null,
        statusTitle: opts.statusTitle ?? null,
        statusMessage: opts.statusMessage ?? null,
      };
      terminals[idx] = updated;
      const termPayload: Record<string, unknown> = {
        terminalId: updated.terminalId,
        title: updated.title,
        alive: updated.alive,
        rows: updated.rows,
        cols: updated.cols,
        activityState: updated.activityState,
        requiresAttention: updated.requiresAttention,
        ...(updated.cwd ? { cwd: updated.cwd } : {}),
        ...(updated.attentionReason ? { attentionReason: updated.attentionReason } : {}),
        ...(updated.programApp ? { programApp: updated.programApp } : {}),
        ...(updated.blockedKind ? { blockedKind: updated.blockedKind } : {}),
        ...(typeof updated.progress === "number" ? { progress: updated.progress } : {}),
        ...(updated.statusTitle ? { statusTitle: updated.statusTitle } : {}),
        ...(updated.statusMessage ? { statusMessage: updated.statusMessage } : {}),
      };
      emit({
        kind: "changed",
        hostId: "mock",
        terminalId: updated.terminalId,
        data: JSON.stringify({
          terminalId: updated.terminalId,
          removed: false,
          terminal: termPayload,
        }),
      });
    };
    emitMockAttention = (reason) => {
      const target = terminals[0];
      if (!target) return;
      emit({
        kind: "attention",
        hostId: "mock",
        terminalId: target.terminalId,
        reason,
      });
    };
    const mock = {
      listTerminalProfiles: async () => [
        { id: "pwsh", label: "PowerShell 7", command: "pwsh.exe", args: ["-NoLogo"], shell: "powershell", builtin: true },
        { id: "powershell", label: "Windows PowerShell", command: "powershell.exe", args: ["-NoLogo"], shell: "powershell", builtin: true },
        { id: "cmd", label: "Command Prompt", command: "cmd.exe", args: [], shell: "cmd", builtin: true },
        { id: "zsh", label: "Zsh", command: "zsh", args: [], shell: "zsh", builtin: true },
        { id: "bash", label: "Bash", command: "bash", args: [], shell: "bash", builtin: true },
      ],
      listTerminals: async (_cwd?: string | null, workspaceId?: string | null) => {
        if (cfg.listTerminalsDelayMs && cfg.listTerminalsDelayMs > 0) {
          await new Promise((r) => setTimeout(r, cfg.listTerminalsDelayMs));
        }
        return workspaceId ? terminals.filter((t) => t.workspaceId === workspaceId) : [...terminals];
      },
      createTerminal: async (opts: { cwd?: string; command?: string; profileId?: string; rows?: number; cols?: number; name?: string; workspaceId?: string }) => {
        seq += 1;
        const cmd = opts.command || opts.profileId || "zsh";
        const launchCwd = opts.cwd ?? cfg.cwd;
        createdCommands.update((prev) => [...prev, cmd]);
        createdCwds.update((prev) => [...prev, launchCwd]);
        const info: TerminalInfoDto = {
          terminalId: `mock-term-${seq}`,
          title: opts.name || cmd,
          cwd: launchCwd,
          workspaceId: opts.workspaceId ?? cfg.workspaceId ?? null,
          profileId: opts.profileId ?? null,
          pid: 1000 + seq,
          alive: true,
          rows: opts.rows ?? 24,
          cols: opts.cols ?? 80,
          createdAt: new Date().toISOString(),
          latestRevision: 0,
          activityState: "idle",
          requiresAttention: false,
        };
        terminals.push(info);
        return info;
      },
      subscribeTerminal: async (terminalId: string) => {
        const terminal = terminals.find((t) => t.terminalId === terminalId) ?? terminals[0];
        const replayText =
          replayById.get(terminalId) ?? "alpha match one\r\nalpha match two\r\n";
        queueMicrotask(() => {
          emit({ kind: "replayBegin", hostId: "mock", terminalId, slot: 1, retainedHistoryLines: 2 });
          emit({
            kind: "output",
            hostId: "mock",
            terminalId,
            slot: 1,
            data: replayText,
          });
          emit({ kind: "replayComplete", hostId: "mock", terminalId, slot: 1 });
        });
        return { terminal, slot: 1, chunkedReplay: true };
      },
      unsubscribeTerminal: async () => {},
      sendTerminalInput: async (_terminalId: string, data: string) => {
        sentInputs.update((prev) => [...prev, data]);
      },
      sendTerminalPalette: async (
        terminalId: string,
        palette: { background?: string; foreground?: string; ansi?: unknown[] },
      ) => {
        sentPalettes.update((prev) => [
          ...prev,
          {
            terminalId,
            background: palette?.background,
            foreground: palette?.foreground,
            ansiCount: Array.isArray(palette?.ansi) ? palette.ansi.length : 0,
          },
        ]);
      },
      resizeTerminal: async () => {},
      focusTerminal: async () => {
        focusAckCount.update((n) => n + 1);
        return {
          terminalId: terminals[0]?.terminalId ?? "mock",
          state: "idle",
          requiresAttention: false,
        };
      },
      getTerminalCommandOutput: async () =>
        cfg.mockCommandOutput ?? {
          output: null,
          exitCode: null,
          running: false,
          truncated: false,
        },
      killTerminal: async (terminalId: string) => {
        const idx = terminals.findIndex((t) => t.terminalId === terminalId);
        const removed = idx >= 0 ? terminals.splice(idx, 1)[0] : terminals[0];
        return removed;
      },
      onTerminalEvent: (_filter: string, cb: (ev: TerminalStreamEventDto) => void) => {
        listeners.add(cb);
        return () => listeners.delete(cb);
      },
      dispose: () => listeners.clear(),
    };
    return mock as unknown as HostApi;
  };
  let mockApiInstance: HostApi | null = null;

  const stopCmd = commandBus.registerCommand({
    id: COMMAND_IDS.sidebarToggle,
    label: () => "Test Sidebar Toggle",
    shortcut: "mod+b",
    when: GLOBAL_NON_OVERLAY_WHEN,
    run: () => shortcutFiredCount.update((n) => n + 1),
  });
  let stopCustomNewTab: (() => void) | null = null;
  const stopKeymap = commandBus.bindKeymap();

  cleanup(() => {
    stopKeymap();
    stopCustomNewTab?.();
    stopCmd();
    commandBus.setContextFlag("terminal", false);
    if (startedDaemonHome) {
      try {
        DesktopDaemon.stop(startedDaemonHome, false);
      } catch {}
    }
  });

  void Storage.getItem(FIXTURE_KEY).then(async (raw) => {
    if (!raw) return;
    try {
      const parsed = JSON.parse(raw) as TerminalFixtureConfig;
      if (parsed.customTerminalNewTabCommand) {
        stopCustomNewTab = commandBus.registerCommand({
          id: COMMAND_IDS.terminalNewTab,
          label: () => "AppShell Terminal New Tab",
          shortcut: "mod+j",
          when: "!overlay && !browser_guest",
          keyOptions: { when: "always", overFocused: true },
          run: () => newTabCommandCount.update((n) => n + 1),
        });
      }
      if (parsed.daemonExecutable && parsed.daemonHome) {
        const probe = await DesktopDaemon.startManaged({
          home: parsed.daemonHome,
          executable: parsed.daemonExecutable,
          listen: "127.0.0.1:0",
          timeoutMs: 15_000,
        });
        startedDaemonHome = parsed.daemonHome;
        await HostRuntime.addHost({
          hostId: parsed.hostId,
          label: "Diag Host",
          url: `ws://${probe.listen as string}/ws`,
          transport: "directWs",
        });
        await HostRuntime.connect(parsed.hostId);
      }
      config.set(parsed);
    } catch (err) {
      fixtureError.set(String(err));
    }
  });

  return (
    <View testID="terminal-fixture-root" class="flex-1 bg-background text-foreground">
      <View class="flex-row flex-wrap items-center gap-2 border-b border-border bg-muted px-2 py-1">
        <Text testID="fixture-clear-input-count" class="text-xs text-muted-foreground tabular-nums">
          {`clear:${clearInputCount()}`}
        </Text>
        <Text testID="fixture-copy-count" class="text-xs text-muted-foreground tabular-nums">
          {`copy:${copyTriggeredCount()}`}
        </Text>
        <Text testID="fixture-shortcut-count" class="text-xs text-muted-foreground tabular-nums">
          {`shortcut:${shortcutFiredCount()}`}
        </Text>
        <Text testID="fixture-newtab-cmd-count" class="text-xs text-muted-foreground tabular-nums">
          {`newtab:${newTabCommandCount()}`}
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
        <Text testID="fixture-focus-ack-count" class="text-xs text-muted-foreground tabular-nums">
          {`focusAck:${focusAckCount()}`}
        </Text>
        <Text testID="fixture-commands-log" class="text-xs text-muted-foreground">
          {`commands:${createdCommands().join(",")}`}
        </Text>
        <Text testID="fixture-created-cwds-log" class="text-xs text-muted-foreground">
          {`createdCwds:${createdCwds().join(",")}`}
        </Text>
        <Text testID="fixture-inputs-log" class="text-xs text-muted-foreground">
          {`inputs:${JSON.stringify(sentInputs())}`}
        </Text>
        <Text testID="fixture-palettes-log" class="text-xs text-muted-foreground">
          {`palettes:${JSON.stringify(sentPalettes())}`}
        </Text>
        <Text testID="fixture-splits-log" class="text-xs text-muted-foreground">
          {`splits:${splitLog().join(",")}`}
        </Text>
        <Text testID="fixture-split-cwds-log" class="text-xs text-muted-foreground">
          {`splitCwds:${splitCwdLog().join(",")}`}
        </Text>
        <Text testID="fixture-title-log" class="text-xs text-muted-foreground">
          {`title:${lastTitle()}`}
        </Text>
        <Text testID="fixture-cwd-log" class="text-xs text-muted-foreground">
          {`cwd:${lastCwd()}`}
        </Text>
        <Text testID="fixture-close-count" class="text-xs text-muted-foreground tabular-nums">
          {`close:${closeCount()}`}
        </Text>
        <Text testID="fixture-clipboard-text" class="text-xs text-muted-foreground">
          {`clip:${clipboardSnapshot()}`}
        </Text>
        <Button
          testID="fixture-read-clipboard-btn"
          size="sm"
          variant="ghost"
          onPress={() => {
            void Clipboard.readText().then((txt) => clipboardSnapshot.set(txt));
          }}
        >
          ReadClipboard
        </Button>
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
        <Button
          testID="fixture-toggle-pane-btn"
          size="sm"
          variant="ghost"
          onPress={() => paneMounted.update((v) => !v)}
        >
          TogglePane
        </Button>
        <Button
          testID="fixture-dark-theme-btn"
          size="sm"
          variant="ghost"
          onPress={() => applyPresetTheme("dark")}
        >
          DarkTheme
        </Button>
        <Button
          testID="fixture-light-theme-btn"
          size="sm"
          variant="ghost"
          onPress={() => applyPresetTheme("light")}
        >
          LightTheme
        </Button>
        <Button
          testID="fixture-dock-other-btn"
          size="sm"
          variant="ghost"
          onPress={() => dockActiveTab.update((v) => (v === "term" ? "other" : "term"))}
        >
          SwitchTab
        </Button>
        <Button
          testID="fixture-emit-osc7-cwd-btn"
          size="sm"
          variant="ghost"
          onPress={() => emitMockCwdChange?.("C:\\Users\\dev\\repo\\packages\\web")}
        >
          EmitCwd
        </Button>
        <Button
          testID="fixture-emit-clear-cwd-btn"
          size="sm"
          variant="ghost"
          onPress={() => emitMockCwdChange?.(null)}
        >
          ClearCwd
        </Button>
        <Button
          testID="fixture-ps-working-btn"
          variant="ghost"
          size="sm"
          onPress={() =>
            emitMockProgramStatus?.({
              targetIndex: 0,
              activityState: "working",
              requiresAttention: false,
              programApp: "cargo",
              progress: 42,
              statusTitle: "Build",
              statusMessage: "Compiling workspace",
            })
          }
        >
          PSWork
        </Button>
        <Button
          testID="fixture-ps-blocked-perm-btn"
          variant="ghost"
          size="sm"
          onPress={() =>
            emitMockProgramStatus?.({
              targetIndex: 0,
              activityState: "idle",
              requiresAttention: true,
              attentionReason: "needs_input",
              programApp: "claude-code",
              blockedKind: "permission",
              progress: 60,
              statusTitle: "Tool approval",
              statusMessage: "Allow running cargo test?",
            })
          }
        >
          PSPerm
        </Button>
        <Button
          testID="fixture-ps-blocked-question-btn"
          variant="ghost"
          size="sm"
          onPress={() =>
            emitMockProgramStatus?.({
              targetIndex: 0,
              activityState: "idle",
              requiresAttention: true,
              attentionReason: "needs_input",
              programApp: "opencode",
              blockedKind: "question",
              statusTitle: "Select target",
              statusMessage: "Which workspace to deploy?",
            })
          }
        >
          PSQuest
        </Button>
        <Button
          testID="fixture-ps-blocked-auth-btn"
          variant="ghost"
          size="sm"
          onPress={() =>
            emitMockProgramStatus?.({
              targetIndex: 0,
              activityState: "idle",
              requiresAttention: true,
              attentionReason: "needs_input",
              programApp: "omp",
              blockedKind: "auth",
              statusTitle: "Login",
              statusMessage: "Re-authenticate provider session",
            })
          }
        >
          PSAuth
        </Button>
        <Button
          testID="fixture-ps-bg-tab-btn"
          variant="ghost"
          size="sm"
          onPress={() =>
            emitMockProgramStatus?.({
              targetIndex: 1,
              activityState: "idle",
              requiresAttention: true,
              attentionReason: "needs_input",
              programApp: "claude-code",
              blockedKind: "permission",
              progress: 85,
              statusTitle: "Background approval",
              statusMessage: "Approve background build",
            })
          }
        >
          PSBg
        </Button>
        <Button
          testID="fixture-ps-clear-btn"
          variant="ghost"
          size="sm"
          onPress={() =>
            emitMockProgramStatus?.({
              targetIndex: 0,
              activityState: "idle",
              requiresAttention: false,
            })
          }
        >
          PSClear
        </Button>
        <View
          testID="fixture-attn-finished-btn"
          focusable={false}
          class="rounded px-1.5 py-0.5"
          onPress={() => emitMockAttention?.("finished")}
        >
          <Text class="text-xs text-muted-foreground">AttnFin</Text>
        </View>
        <View
          testID="fixture-attn-needs-input-btn"
          focusable={false}
          class="rounded px-1.5 py-0.5"
          onPress={() => emitMockAttention?.("needs_input")}
        >
          <Text class="text-xs text-muted-foreground">AttnNeed</Text>
        </View>
        <Button
          testID="fixture-stop-daemon-btn"
          size="sm"
          variant="ghost"
          onPress={() => {
            if (startedDaemonHome) {
              try {
                DesktopDaemon.stop(startedDaemonHome, false);
              } catch {}
              startedDaemonHome = null;
            }
            daemonStopped.set(true);
          }}
        >
          StopDaemon
        </Button>
        {() =>
          daemonStopped() ? (
            <Text testID="fixture-daemon-stopped" class="text-xs text-muted-foreground">
              stopped
            </Text>
          ) : null
        }
      </View>

      {() => {
        const cfg = config();
        if (!cfg || !paneMounted()) {
          return (
            <View class="flex-1 items-center justify-center">
              <Text class="text-xs text-muted-foreground">
                {fixtureError() ? `Fixture error: ${fixtureError()}` : "Loading fixture…"}
              </Text>
            </View>
          );
        }
        const renderPane = () => (
          <TerminalPane
            hostId={cfg.hostId}
            cwd={cfg.cwd}
            workspaceId={cfg.workspaceId}
            initialTerminalId={cfg.initialTerminalId}
            initialProfileId={cfg.initialProfileId}
            autoCreateCommand={cfg.autoCreateCommand}
            autoCreateArgs={cfg.autoCreateArgs}
            autoCreate={cfg.autoCreate}
            reattachExisting={cfg.reattachExisting}
            forceMobileAccessory={cfg.forceMobileAccessory}
            showToolbar={cfg.showToolbar ?? true}
            reducedMotion={cfg.reducedMotion}
            onTitleChange={(title) => lastTitle.set(title)}
            onCwdChange={(cwd) => lastCwd.set(cwd ?? "null")}
            onClose={() => closeCount.update((n) => n + 1)}
            onSplitTerminal={(dir, inheritedCwd) => {
              splitLog.update((prev) => [...prev, dir]);
              splitCwdLog.update((prev) => [...prev, `${dir}:${inheritedCwd ?? ""}`]);
            }}
            disposeApi={cfg.mockMode ? false : undefined}
            getApi={
              cfg.mockMode
                ? () => {
                    if (!mockApiInstance) mockApiInstance = createMockApi(cfg);
                    return mockApiInstance;
                  }
                : undefined
            }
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
            onCopyTriggered={() => copyTriggeredCount.update((n) => n + 1)}
          />
        );
        if (cfg.useDockArea) {
          const layout = (): DockAreaLayout => ({
            center: {
              type: "tabs",
              id: 2,
              panels: ["term", "other"],
              activeIndex: dockActiveTab() === "term" ? 0 : 1,
            },
          });
          return (
            <DockArea
              testID="diag-dock-area"
              compact={false}
              class="min-h-0 flex-1 bg-background"
              layout={layout()}
              renderPanel={({ id }) => {
                if (id === "other") {
                  return (
                    <View class="flex-1 items-center justify-center bg-background">
                      <Text>Other Tab</Text>
                    </View>
                  );
                }
                return renderPane();
              }}
            />
          );
        }
        if (cfg.secondPane) {
          return (
            <View class="min-h-0 flex-1 flex-row gap-2">
              <View testID="fixture-primary-pane-host" class="min-h-0 flex-1">
                {renderPane()}
              </View>
              <View testID="fixture-second-pane-host" class="min-h-0 w-[320px]">
                <TerminalPane
                  hostId={cfg.hostId}
                  cwd={cfg.cwd}
                  workspaceId={cfg.workspaceId}
                  autoCreate={false}
                  reattachExisting={false}
                  showToolbar={false}
                  reducedMotion={cfg.reducedMotion}
                  disposeApi={false}
                  getApi={
                    cfg.mockMode
                      ? () => {
                          if (!mockApiInstance) mockApiInstance = createMockApi(cfg);
                          return mockApiInstance;
                        }
                      : undefined
                  }
                />
              </View>
            </View>
          );
        }
        return renderPane();
      }}
    </View>
  );
}

mount(() => <TerminalPaneFixture />);
