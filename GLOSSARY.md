# Lyrel

Lyrel is a native, cross-platform Agentic Development Environment (ADE) that lets users run, monitor, orchestrate, and review coding agents across local and remote machines from desktop, mobile, web, and command-line clients. This glossary defines the canonical domain vocabulary inherited from Paseo (`v0.22.4`) and adapted to Lyrel; UI labels follow these terms without introducing synonyms.

## Projects and Workspaces

**Project**:
A stable record identifying one selected root directory on a **Host**. Its identity and default display name remain fixed even when mutable Git metadata updates; a normalized remote equivalence key may group logical **Projects** across multiple **Hosts**.
_Avoid_: Repo, Repository (as UI labels)

**Workspace**:
One concrete working directory on a **Daemon**, belonging to a single **Project**, with its own **Agent sessions**, **Terminals**, **Tabs**, and optional Git state. Multiple **Workspaces** may share the same directory or **Branch** without sharing **Workspace-owned state**.
_Avoid_: Folder, Directory (as UI labels)

**Workspace kind**:
The persisted, Git-derived classification of a **Workspace**: a plain directory, a local checkout, or a **Worktree**. It reflects the actual filesystem state rather than the create-time **Isolation** choice.
_Avoid_: Isolation (for persisted state)

**Isolation**:
The create-time choice for a new **Workspace**: working in the **Project** directory, creating a new **Worktree**, or attaching to an existing **Worktree**.
_Avoid_: Local (as a UI label), Workspace kind (for create-time intent)

**Worktree**:
A Git working tree reported for a repository, whether created and owned by Lyrel or created externally. Externally created **Worktrees** are discoverable as **Existing worktree** targets but are never removed by Lyrel.
_Avoid_: Checkout (as a product synonym)

**Branch**:
A Git branch checked out in a **Workspace** or selected as the base of a **Worktree**.
_Avoid_: Stream, Line

**Branch off / Check out**:
The action taken when creating a **New worktree** from a chosen **Branch** or **Change request**: **Branch off** starts a new branch from it, whereas **Check out** uses that branch directly.
_Avoid_: Clone, Fork (for Git branch creation)

**Archive workspace**:
Removing an active **Workspace** from daily views while archiving everything it owns. Ordinary directories stay intact; Lyrel-owned backing directories (such as managed **Worktrees**) are removed only when no other active **Workspace** references them and no unrecoverable work would be lost unless forced.
_Avoid_: Delete folder, Remove repo

**Directory-backed surface**:
A workspace surface whose contents are determined solely by the **Workspace** directory, so two **Workspaces** on the same directory observe identical state (such as Git status, Git diff, **Change request** status, and file explorer listings).
_Avoid_: Per-tab git state

**Workspace-owned state**:
State scoped strictly to a single **Workspace** identity that never leaks to another **Workspace** sharing the same directory (such as **Tabs**, **Agent sessions**, **Terminals**, review draft comments, composer attachments, and expanded tree paths).
_Avoid_: Directory-scoped state

**Last prompt**:
The timestamp of the most recent human-submitted prompt in a **Workspace**, including archived **Agent sessions**. Automated messages, agent-to-agent messages, scheduled triggers, and viewing a **Workspace** do not advance it.
_Avoid_: Last activity, Last modified

**Workspace status bucket**:
An aggregate activity indicator displayed for a **Workspace** row reflecting active **Agent sessions** and **Terminals** associated with that directory.
_Avoid_: Global badge

**Workspace label**:
A user-defined colored tag assigned to one or more **Workspaces** for grouping, filtering, and visual identification in the sidebar.
_Avoid_: Workspace tag, Category

## Hosts, Daemon, and Connectivity

**Daemon**:
The background Lyrel server process that owns projects, **Workspaces**, **Agent sessions**, persistence, automation, and connectivity on a machine.
_Avoid_: Backend, Server (in user-facing copy where Daemon is meant)

**Terminal worker**:
The detached companion process owned by a **Daemon** host that keeps **Terminal** pseudo-terminals and headless screen state alive across **Daemon** restarts, crashes, and upgrades.
_Avoid_: PTY server, Terminal thread

**Host**:
A client-side connection profile pointing to a **Daemon**, aggregating one or more transport candidates (such as direct local/TCP, SSH tunnel, or **Relay**).
_Avoid_: Connection (which refers to an individual transport candidate)

**Connected host**:
A remote **Daemon** registered inside another **Daemon** so agents and clients can discover and delegate **Workspaces** and **Agent sessions** across machines.
_Avoid_: Peer server, Sub-daemon

**Host badge**:
The label or icon on a **Workspace** row identifying which **Host** owns that **Workspace**, gated jointly by multi-host visibility, the global sidebar setting, and that **Host**'s own display mode.
_Avoid_: Status pill, Host tag

**Device**:
A desktop computer, phone, tablet, or browser running a Lyrel client connected to a **Host**.
_Avoid_: Client node, Endpoint

**Relay**:
An optional zero-knowledge transport bridge enabling end-to-end encrypted remote access between a **Device** and a **Daemon** without exposing open ports.
_Avoid_: Proxy server, Cloud tunnel

**Hub**:
An optional external control-plane service to which a **Daemon** explicitly enrolls via an outbound relationship to execute integration-triggered workflows under explicit **Principal** grants.
_Avoid_: Relay (separate transport and trust boundary)

**Principal**:
A durable authenticated identity (human **Device** or software service) to which a **Daemon** attaches additive semantic permissions.
_Avoid_: Role, User group

**Pairing invitation**:
An expiring, single-use credential exchange that enrolls a new **Device** **Principal** with issuer-selected permissions.
_Avoid_: Permanent invite link, Shared token

## Agents, Providers, and Conversations

**Agent session**:
One durable conversational execution instance of an agent inside a **Workspace**, bound to one **Provider**, one **Model**, one working directory, and one ordered timeline.
_Avoid_: Task, Job, Run, bare "Session" when disambiguation is needed

**Subagent**:
An **Agent session** spawned or managed as a child of a parent **Agent session**, whether orchestrated across Lyrel **Hosts** or imported from a **Provider**'s native subagent runtime.
_Avoid_: Child agent (in UI copy), Worker bot

**Background agent**:
A durable **Agent session** fixed at creation to remain hidden from default discovery, **Tabs**, the **Subagents track**, and **Workspace** attention summaries while remaining addressable by identity.
_Avoid_: Background shell, Internal helper

**Provider**:
A coding agent backend supported by Lyrel (such as Claude Code, Codex, Copilot, OpenCode, Pi, OMP, Antigravity, Mistral Vibe, Muse Code, or an ACP-compatible agent).
_Avoid_: Engine, Vendor bot

**Provider instance**:
A user-configured **Provider** derived from another **Provider** with its own display name, settings, and optional separate credentials directory.
_Avoid_: Provider profile, Provider isolation

**Custom command provider**:
A **Provider** defined by a user-supplied launch command speaking the ACP protocol, distinct from a bundled registry **Provider**.
_Avoid_: Custom ACP

**Agent profile**:
A named, reusable launch bundle containing **Provider**, **Model**, **Mode**, thinking setting, provider options, optional system prompt, and orchestration notes. Applying it populates **Agent controls** once without binding the **Agent session** to the bundle.
_Avoid_: Favourite, Bare "Profile"

**Model**:
A specific language model advertised by a **Provider** for an **Agent session**.
_Avoid_: Preset, Tier

**Mode**:
A **Provider**-specific operational mode (such as plan, default, or full-access) governing how an **Agent session** executes actions.
_Avoid_: Permission level, Role

**Composer**:
The complete prompt authoring surface for an **Agent session** or draft, comprising the **Composer input**, **Attachment tray**, **Composer toolbar**, **Agent controls**, and optional **Composer tracks**.
_Avoid_: Message box, Prompt bar

**Composer input**:
The text-editing control inside the **Composer** supporting mentions, slash commands, and drafts.
_Avoid_: Message input (except as internal component naming)

**Composer toolbar**:
The control row inside the **Composer** hosting **Agent controls**, attachment trigger, voice controls, and send/stop controls.
_Avoid_: Status bar

**Agent controls**:
The group of **Provider**, **Model**, **Mode**, thinking, and provider-native option selectors attached to an **Agent session** or draft.
_Avoid_: Agent status bar

**Attachment tray**:
The row inside the **Composer** displaying currently selected **Attachments** above the **Composer input**.
_Avoid_: Attachment bar

**Composer track**:
A contextual lane anchored to the foot of an **Agent session** pane: **Queue track** (messages waiting for the current turn to end), **Subagents track** (child **Agent sessions**), **Tasks track** (structured agent task checklist), or **Background processes track** (host-reported background processes or monitors).
_Avoid_: Dock bar, Tray

**Background processes track**:
The **Composer track** summarizing non-agent background processes or monitors reported for an **Agent session** by a **Host** when negotiated capabilities advertise process snapshots.
_Avoid_: Background work, Background shell (when confused with **Background agent** or **Service**)

**Attachment**:
External or local context bound to a prompt, including files, images, text snippets, **Forge** issues or **Change requests**, review drafts, copied chat history for a **Fork**, or **Plugin**-provided context.
_Avoid_: Upload (narrower than Attachment)

**Steer**:
A follow-up prompt admitted directly into an **Agent session**'s currently running turn rather than waiting in the **Queue track** or interrupting the turn.
_Avoid_: Delivery, Queued prompt

**Fork**:
Starting a new **Agent session** seeded with a curated copy of another **Agent session**'s conversation history (up to a completed turn or mid-run), leaving the source session running untouched.
_Avoid_: Branch (Git concept), Worktree (filesystem isolation)

## Surfaces, Automation, and Extensibility

**Tab**:
A UI surface representing one open item (such as an **Agent session**, **Terminal**, file, diff, browser, or **Plugin** panel) inside a **Workspace**.
_Avoid_: Agent session (when speaking of the domain model)

**Explorer sidebar**:
The right-hand **Workspace** dock that defaults to hosting the Files and Changes trees and can host additional supporting **Tabs** (such as **Change requests**, **Terminals**, diffs, or **Plugin** panels) alongside the primary pane.
_Avoid_: Side pane, File bar

**Focus mode**:
A distraction-free **Workspace** viewing state that hides chrome and sidebars to dedicate the viewport to the active pane.
_Avoid_: Zen mode, Fullscreen pane

**Browser profile**:
An isolated, named and color-coded persistent storage partition (cookies, sessions, and cache) used by in-app browser **Tabs**.
_Avoid_: Browser container, Browser account

**Side pane**:
An ordinary workspace pane placed beside primary work that participates in splits and closes like any other pane.
_Avoid_: Side panel

**Sheet**:
A compact-layout modal bottom sheet belonging to a single app-wide stack.
_Avoid_: Workspace sheet, Modal sheet

**Sheet tab**:
A compact-layout **Sheet** displaying a file or **Subagent** transiently over the **Workspace** without inserting it into the persistent **Tab** switcher.
_Avoid_: Floating tab

**Terminal**:
A **Workspace**-scoped interactive PTY shell hosted by a **Terminal worker** and rendered in a client pane.
_Avoid_: Console, Shell window

**Terminal profile**:
A named shell command template available when launching a new **Terminal** or **Workspace**.
_Avoid_: Bare "Profile"

**Command zone**:
A semantic boundary within a **Terminal**'s output separating one shell prompt, user command input, and its resulting output so the **Terminal** can report command completion and retrieve that command's output cleanly.
_Avoid_: Prompt block, Shell marker

**Program status**:
A structured operational state—such as working, blocked awaiting confirmation, completed, or errored, optionally with progress and context—reported directly by a program running inside a **Terminal**, taking precedence over shell-inferred command activity.
_Avoid_: Agent status, Terminal badge

**Workspace script**:
A named project command declared for a **Workspace**, typed either as a finite script or as a long-running **Service**.
_Avoid_: Service (when referring to both types together)

**Service**:
A long-running **Workspace script** that may bind a port and expose a health status summarized on its **Workspace** row.
_Avoid_: Script (for finite commands)

**Forge**:
A Git hosting service integrated with Lyrel (GitHub, GitLab, Gitea, Forgejo, or self-hosted equivalents).
_Avoid_: Git host provider

**Change request**:
The forge-neutral concept for a proposed branch-to-branch code change; UI copy uses the hosting **Forge**'s noun (**PR** for GitHub/Gitea/Forgejo, **MR** for GitLab).
_Avoid_: Using "MR" for GitHub/Gitea/Forgejo

**Schedule**:
A cron-based trigger that creates new **Agent sessions** automatically.
_Avoid_: Heartbeat (same-session trigger)

**Heartbeat**:
An ephemeral cron prompt delivered back into the same **Agent session** for reminders or ongoing monitoring.
_Avoid_: Background work, Schedule

**Workflow**:
A durable, subject-keyed automation state machine defined declaratively and executed by the **Daemon**.
_Avoid_: Script (for single shell commands)

**Plugin**:
A trusted extension contributing **Providers**, **Hooks**, **Usage sources**, tunnel providers, worktree managers, authentication sources, backend RPCs, or client UI surfaces to Lyrel.
_Avoid_: Add-on, Widget

**Hook**:
A **Plugin**-registered lifecycle handler attached before or after a **Daemon** operation (such as creating or opening an **Agent session**, creating a **Worktree**, creating a **Terminal**, or running a command).
_Avoid_: Middleware, Callback (generic)

**Code block renderer**:
A **Plugin** contribution that renders fenced Markdown code blocks of specified languages in an **Agent session** timeline.
_Avoid_: Syntax highlighter (general)

**Usage source**:
A **Plugin** or built-in integration that discovers **Provider** accounts and retrieves quota or balance metrics.
_Avoid_: Billing scraper

**Usage report**:
The normalized usage snapshot for one **Usage source** account, identified by a **Report ID**, containing optional quota windows, balances, and descriptive details.
_Avoid_: Quota card (UI presentation)

**Report ID**:
The stable, **Daemon**-composed opaque identifier for one **Usage source** account.
_Avoid_: Account ID (may collide across sources)

**Check usage**:
The host-wide toggle governing whether a **Daemon** performs account discovery and vendor quota requests for **Usage sources**.
_Avoid_: Usage sync (ambiguous)

**Stale-write conflict**:
A conflict raised when project configuration on disk changed since the client loaded the revision it is attempting to save.
_Avoid_: Bare "Conflict"

**Git merge conflict**:
A conflict produced by Git when merging or rebasing diverged histories.
_Avoid_: Bare "Conflict"
