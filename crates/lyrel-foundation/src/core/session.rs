use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::ssh_spec::NativeSshSpec;

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub enum SessionAxis {
    Horizontal,
    Vertical,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum SessionPane {
    Leaf {
        #[serde(default)]
        cwd: Option<PathBuf>,
        #[serde(default)]
        pane_id: Option<u64>,
        /// The shell this pane was running. Without it a pane that has to be
        /// respawned — its daemon restarted, or this is a cold start — comes
        /// back on whatever the default shell is, which is how a bash pane
        /// turns into a PowerShell one.
        #[serde(default)]
        shell: Option<crate::shell_spec::ShellSpec>,
        #[serde(default)]
        ssh_spec: Option<Box<NativeSshSpec>>,
        #[serde(default)]
        #[serde(deserialize_with = "crate::core::cli_agent::deserialize_optional_agent")]
        agent: Option<crate::core::cli_agent::CLIAgent>,
        #[serde(default)]
        agent_session_id: Option<String>,
        #[serde(default)]
        agent_launch_argv: Option<Vec<String>>,
        #[serde(default, serialize_with = "serialize_boxed_durable_scope")]
        agent_session_scope: Option<Box<crate::host::session_operations::SessionScope>>,
    },
    Split {
        axis: SessionAxis,
        #[serde(default = "default_ratio")]
        ratio: f32,
        a: Box<SessionPane>,
        b: Box<SessionPane>,
    },
}

fn default_ratio() -> f32 {
    0.5
}

/// Durable-scope persistence for the boxed pane field: identical JSON to
/// [`crate::host::session_operations::serialize_durable_scope`], since `Box`
/// is transparent on the wire; the box only shrinks the in-memory enum.
fn serialize_boxed_durable_scope<S: serde::Serializer>(
    scope: &Option<Box<crate::host::session_operations::SessionScope>>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    scope
        .as_deref()
        .map(crate::host::session_operations::durable_scope)
        .serialize(serializer)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionTab {
    #[serde(default)]
    pub name: Option<String>,
    pub pane: SessionPane,
    #[serde(default)]
    pub presentation: crate::core::machine::TabPresentation,
    /// The pinned sidebar group the tab was in. Carried so a tab reopened
    /// with ⌘⇧T goes back where it was, when that group is still there.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<crate::core::group_key::GroupId>,
    /// The auto group the tab last resolved to, drawn until a probe answers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_auto: Option<crate::core::group_key::AutoKey>,
    #[serde(skip)]
    pub tree_id: Option<crate::core::machine::TabId>,
    /// Asleep in the tree: comes back as a placeholder holding `pane`, and
    /// nothing is spawned for it until it is woken. See
    /// [`Tab::hibernated`](crate::core::machine::Tab::hibernated).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub hibernated: bool,
    /// What a sleeping tab is called while nothing in it runs to say — read
    /// off the tree's pane records, the same way the switcher names a tab of
    /// a window it does not own.
    #[serde(skip)]
    pub asleep_view: Option<crate::core::tab_view::TabView>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Session {
    pub active: usize,
    pub tabs: Vec<SessionTab>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct WorkspaceId(uuid::Uuid);

impl WorkspaceId {
    pub fn new() -> Self {
        Self(uuid::Uuid::new_v4())
    }

    pub fn element_key(&self) -> u64 {
        self.0.as_u64_pair().0
    }
}

impl Default for WorkspaceId {
    fn default() -> Self {
        Self::new()
    }
}

impl std::fmt::Display for WorkspaceId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

impl std::str::FromStr for WorkspaceId {
    type Err = uuid::Error;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        s.parse().map(WorkspaceId)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum RemoteTarget {
    Profile {
        id: uuid::Uuid,
    },
    Alias {
        alias: String,
    },
    Direct {
        #[serde(default)]
        user: String,
        host: String,
        #[serde(default = "default_ssh_port")]
        port: u16,
    },
    Wsl {
        distro: String,
    },
    LocalStdio {
        program: String,
        args: Vec<String>,
    },
}

fn default_ssh_port() -> u16 {
    22
}

impl RemoteTarget {
    pub fn direct(user: impl Into<String>, host: impl Into<String>, port: u16) -> RemoteTarget {
        RemoteTarget::Direct {
            user: user.into(),
            host: host.into().to_ascii_lowercase(),
            port,
        }
    }

    pub fn parse_direct(input: &str) -> Option<RemoteTarget> {
        let q = crate::core::ssh_profile::parse_quick_connect(input)?;
        let port = q.port_or_default();
        Some(RemoteTarget::direct(
            q.user.unwrap_or_default(),
            q.host,
            port,
        ))
    }

    pub fn connection_key(&self) -> String {
        match self {
            RemoteTarget::Profile { id } => format!("ssh-profile:{id}"),
            RemoteTarget::Alias { alias } => format!("ssh-alias:{alias}"),
            RemoteTarget::Direct { user, host, port } => {
                format!("ssh-direct:{user}@{}:{port}", host.to_ascii_lowercase())
            }
            RemoteTarget::Wsl { distro } => format!("wsl:{distro}"),
            RemoteTarget::LocalStdio { program, args } => {
                format!("local-stdio:{program} {}", args.join(" "))
            }
        }
    }

    /// Whether the far end is served by a lyrel daemon this computer installed
    /// and can therefore restart. SSH machines and WSL distros both are; a
    /// `--stdio` program is whatever the user named, and stopping it is its
    /// workspace's business.
    pub fn hosts_our_server(&self) -> bool {
        match self {
            RemoteTarget::Profile { .. }
            | RemoteTarget::Alias { .. }
            | RemoteTarget::Direct { .. }
            | RemoteTarget::Wsl { .. } => true,
            RemoteTarget::LocalStdio { .. } => false,
        }
    }

    /// Whether this target can still be resolved into a connection. `Profile`
    /// is a bare config pointer and dangles once the profile is deleted;
    /// `Alias` dangles once the name leaves the ssh config (#485). The other
    /// targets carry everything they need. The alias half is injected because
    /// it belongs to the on-disk ssh config, which this crate cannot see.
    pub fn resolvable(
        &self,
        profiles: &[crate::core::ssh_profile::SshProfile],
        alias_known: impl Fn(&str) -> bool,
    ) -> bool {
        match self {
            RemoteTarget::Profile { id } => profiles.iter().any(|p| p.id == *id),
            RemoteTarget::Alias { alias } => alias_known(alias),
            RemoteTarget::Direct { .. }
            | RemoteTarget::Wsl { .. }
            | RemoteTarget::LocalStdio { .. } => true,
        }
    }

    pub fn host_id(&self) -> crate::host::HostId {
        crate::host::HostId::from_connection_key(&self.connection_key())
    }
}

impl std::fmt::Display for RemoteTarget {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RemoteTarget::Profile { id } => write!(f, "{id}"),
            RemoteTarget::Alias { alias } => write!(f, "{alias}"),
            RemoteTarget::Direct { user, host, port } => {
                if !user.is_empty() {
                    write!(f, "{user}@")?;
                }
                write!(f, "{host}")?;
                if *port != 22 {
                    write!(f, ":{port}")?;
                }
                Ok(())
            }
            RemoteTarget::Wsl { distro } => write!(f, "wsl:{distro}"),
            RemoteTarget::LocalStdio { program, .. } => {
                let name = std::path::Path::new(program)
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| program.clone());
                write!(f, "local:{name}")
            }
        }
    }
}

/// Who carried a workspace entry to its machine, remembered at creation and
/// refreshed on every open while the profile still exists: a `Profile`
/// target is just a config UUID, so once the profile is deleted this snapshot
/// is the only thing left that can name the entry (#485). It never drives a
/// connection — labels and the profile-deletion confirmation only.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct RouteSnapshot {
    pub name: String,
    #[serde(default)]
    pub user: String,
    pub host: String,
    #[serde(default = "default_ssh_port")]
    pub port: u16,
}

impl RouteSnapshot {
    pub fn of_profile(profile: &crate::core::ssh_profile::SshProfile) -> RouteSnapshot {
        RouteSnapshot {
            name: profile.name.clone(),
            user: profile.user.clone(),
            host: profile.host.clone(),
            port: profile.port,
        }
    }

    /// The profile's display name when it has one, else the endpoint.
    pub fn label(&self) -> String {
        let name = self.name.trim();
        if !name.is_empty() {
            return name.to_string();
        }
        self.endpoint()
    }

    pub fn endpoint(&self) -> String {
        let mut out = String::new();
        if !self.user.is_empty() {
            out.push_str(&self.user);
            out.push('@');
        }
        out.push_str(&self.host);
        if self.port != 22 {
            out.push(':');
            out.push_str(&self.port.to_string());
        }
        out
    }
}

/// Identity comes from `target` + `workspace` alone: `via` is a
/// label-serving snapshot that changes as profiles are renamed or deleted,
/// and two refs to the same remote workspace must compare (and hash) equal
/// no matter how stale either snapshot is.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RemoteRef {
    pub target: RemoteTarget,
    pub workspace: WorkspaceId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub via: Option<RouteSnapshot>,
}

impl PartialEq for RemoteRef {
    fn eq(&self, other: &Self) -> bool {
        self.target == other.target && self.workspace == other.workspace
    }
}

impl Eq for RemoteRef {}

impl std::hash::Hash for RemoteRef {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        std::hash::Hash::hash(&self.target, state);
        std::hash::Hash::hash(&self.workspace, state);
    }
}

impl RemoteRef {
    pub fn new(target: RemoteTarget, workspace: WorkspaceId) -> RemoteRef {
        RemoteRef {
            target,
            workspace,
            via: None,
        }
    }

    /// Refresh the remembered route from the profile it points at, while that
    /// profile still exists. Called on every (re-)open so a rename or a
    /// repoint lands before the profile can be deleted (#485).
    pub fn refresh_via(&mut self, profiles: &[crate::core::ssh_profile::SshProfile]) {
        if let RemoteTarget::Profile { id } = &self.target
            && let Some(profile) = profiles.iter().find(|p| p.id == *id)
        {
            self.via = Some(RouteSnapshot::of_profile(profile));
        }
    }

    /// The name this route can still answer to with no live config: the
    /// remembered route when there is one, the target's own spelling when
    /// that spelling is human-readable already (alias, endpoint, distro),
    /// and — for a profile reduced to a bare UUID, the symptom of #485 — the
    /// caller's placeholder rather than that UUID.
    pub fn route_label(&self, deleted_profile: &str) -> String {
        if let Some(via) = &self.via {
            return via.label();
        }
        match &self.target {
            RemoteTarget::Profile { .. } => deleted_profile.to_string(),
            other => other.to_string(),
        }
    }

    pub fn host_id(&self) -> crate::host::HostId {
        self.target.host_id()
    }

    pub fn store_key(&self) -> String {
        self.workspace.to_string()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WindowView {
    #[serde(default)]
    pub id: WorkspaceId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window: Option<crate::core::window_state::WindowState>,
    #[serde(default)]
    pub open: bool,
    #[serde(default)]
    pub last_active: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<RemoteRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subject: Option<String>,
    /// A reference mirrored off its machine's own listing at connect time —
    /// this client has never opened it. Launch restore skips these (its clock
    /// is another client's activity, not ours); opening one clears the mark.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub synced: bool,
    /// Slugs of the coding agents seen running in this workspace, most recent
    /// last. A remote workspace cannot be asked what is on its `PATH`, so
    /// this is what its quick-launch list is made of.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub seen_agents: Vec<String>,
    /// This workspace's right-panel tool layout (#348). Absent — every view
    /// written before the field existed — reads as the fresh-workspace
    /// default (Info only, collapsed), never as the old global config
    /// selection (#345). An emptied `order` is kept as written: the panel
    /// stays empty, and `last_used` is what reopening it resumes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_layout: Option<ToolLayoutState>,
    /// Persisted multi-tab strip for this window (workspace UUIDs, custom names,
    /// CWDs, routes, and active tab index) so restarts restore all tabs and
    /// their runtime-backed split trees.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tabs_state: Option<WindowTabsState>,
}

/// Persisted route descriptor for a single tab inside a window.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PersistedTabRoute {
    Local,
    Managed {
        host: String,
        port: u16,
        user: String,
        identity: PathBuf,
        known_hosts: PathBuf,
        #[serde(default)]
        runtime: String,
        #[serde(default)]
        state: String,
    },
    BareSsh {
        host: String,
        port: u16,
        user: String,
        identity: PathBuf,
        known_hosts: PathBuf,
    },
}

/// Persisted metadata for one tab inside a desktop window.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PersistedTab {
    pub workspace_uuid: uuid::Uuid,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub route: Option<PersistedTabRoute>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[serde(deserialize_with = "crate::core::cli_agent::deserialize_optional_agent")]
    pub agent: Option<crate::core::cli_agent::CLIAgent>,
}

/// Ordered multi-tab strip persisted inside a `WindowView`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WindowTabsState {
    #[serde(default)]
    pub active_tab: usize,
    #[serde(default)]
    pub tabs: Vec<PersistedTab>,
}

/// One browser page's durable identity, persisted in a workspace's tool
/// layout (#391). Live page state — the rendered title, scroll position, an
/// unsubmitted form, and an agent preview's originating pane — belongs to the
/// live window and is deliberately not here; the title kept is the last one
/// the page reported, a display hint for the tab label between restore and
/// the first live update.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WebTabState {
    /// The tab's stable instance id: durable across restarts, unique inside
    /// its workspace's strip. Sibling requests and restoration address the
    /// tab by this, never by position.
    pub id: String,
    /// Starting address used on restore. A blank page records its first
    /// submitted web address before subsequent navigations stay live-only.
    pub address: String,
    /// The Host the page belongs to. `None` is this machine; a remote binding
    /// keeps the tab on its owning Host (#382, forwarding is #392's seam).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<RemoteRef>,
    /// The last title the page reported, if any. A hint for the restored tab
    /// label only — the live page replaces it on the first update.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub title: String,
    /// The HTML preview file path on its Host, when this tab is an HTML
    /// preview (#420). Loopback ports and tokens are live-only and never
    /// persisted here.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub html_path: Option<String>,
}

/// The live identity of the pane that requested one preview (#393).
///
/// `workspace` is the machine-side workspace the pane lives in — for a
/// remote tab, the workspace id inside that machine's tree; the tab's
/// [`WebTabState::host`] is what turns it into a window. `pane` is the
/// daemon's pane id. `scratch` is an absolute directory on the pane's own
/// Host where an explicitly shared screenshot is written; it was chosen by
/// the requesting process on that Host, never by a web page.
///
/// This value is held only in the live window, never persisted: a numeric
/// pane id is meaningful only to the daemon incarnation that assigned it.
/// A restored preview therefore has no source at all, and the window binds
/// a fresh request to the live view and Host connection it actually found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreviewSourceState {
    /// The workspace the requesting pane lives in, as the owning machine
    /// spells it.
    pub workspace: WorkspaceId,
    /// The daemon pane id the preview belongs to.
    pub pane: u64,
    /// An absolute directory on that pane's Host for shared screenshots.
    pub scratch: String,
}

/// One entry of the Side Panel tab strip as persisted: either a built-in
/// single-instance tool (spelled by its config name, e.g. `"info"`) or one
/// web page (an object with its own durable id). The order of the variants
/// is the deserialization order: a web page is an object, a tool a bare
/// string, so untagged reading keeps both apart — and a v1 record whose
/// order was all tool strings reads through unchanged, which is the #391
/// migration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
#[allow(clippy::large_enum_variant)]
pub enum TabEntryState {
    /// A browser page. Tried first: it is an object, and untagged reading
    /// stops at the first variant that fits.
    Web(WebTabState),
    /// A built-in single-instance tool.
    Tool(crate::core::config::RightPanelTab),
}

/// Which strip entry was selected. Serialized as `{"web": "<tab id>"}` or
/// `{"tool": "<tool name>"}` — the two shapes cannot be confused, unlike an
/// untagged pair of bare strings. Deserialization also accepts a bare tool
/// string (`"files"`), which is what every v1 record has; that is the #391
/// migration path for the selection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TabSelectionState {
    Web(String),
    Tool(crate::core::config::RightPanelTab),
}

impl Default for TabSelectionState {
    /// A record without a selection reads as the fresh-workspace default.
    fn default() -> Self {
        Self::Tool(crate::core::config::RightPanelTab::default())
    }
}

impl Serialize for TabSelectionState {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        use serde::ser::SerializeMap;
        // One entry either way: the tag is the key, so a v1 build that does
        // not know web selections fails this field to its lenient default
        // instead of half-reading an object.
        let mut map = serializer.serialize_map(Some(1))?;
        match self {
            Self::Web(id) => map.serialize_entry("web", id)?,
            Self::Tool(tab) => map.serialize_entry("tool", tab)?,
        }
        map.end()
    }
}

impl<'de> Deserialize<'de> for TabSelectionState {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let value = serde_json::Value::deserialize(deserializer)?;
        if let Some(object) = value.as_object() {
            if let Some(id) = object.get("web").and_then(|raw| raw.as_str()) {
                return Ok(Self::Web(id.to_string()));
            }
            if let Some(raw) = object.get("tool") {
                return match crate::core::config::RightPanelTab::deserialize(raw) {
                    Ok(tab) => Ok(Self::Tool(tab)),
                    Err(_) => {
                        log::warn!("ignoring unknown tool in a workspace's selection: {raw}");
                        return Ok(Self::default());
                    }
                };
            }
            log::warn!("ignoring unlabeled workspace selection {value}: expected web or tool");
            return Ok(Self::default());
        }
        // A bare string is the v1 spelling of a tool selection.
        match crate::core::config::RightPanelTab::deserialize(&value) {
            Ok(tab) => Ok(Self::Tool(tab)),
            Err(e) => {
                log::warn!("ignoring unknown workspace selection {value}: {e}");
                Ok(Self::default())
            }
        }
    }
}

/// One workspace's right-panel tool layout, persisted in the Workspace Store
/// under the owning [`WindowView`] (#348). Versioned so a future layout shape
/// can migrate or be dropped instead of misread; tool search text, filters,
/// expansion and drafts are panel state and deliberately have no place here.
///
/// Version 2 (#391) mixes web pages into the strip order and can select one.
/// Version 3 (#382) makes the Browser a tool of its own: the tool entries
/// stay in strip position order and the page records are appended after
/// them, kept regardless of whether the Browser tool's tab is open; the
/// selection is a tool identity. A version 2 record still reads: its pages
/// become the Browser tool's list and the tool itself is synthesized at the
/// first old page position — which is the migration; a version 2 web
/// selection restores as the Browser tool. A version 1 record — open tools
/// only — still reads the same way it always has: each untagged entry
/// parses as the tool it names; the first write upgrades the record to the
/// newest version. An older build reading a newer record keeps the per-entry
/// tolerance the strip reader has always had, or — past the version it
/// knows — drops the layout rather than guessing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolLayoutState {
    /// The format version this build writes. A record newer than
    /// [`ToolLayoutState::CURRENT_VERSION`] reads as "no layout", which is
    /// the fresh-workspace default — never a crash and never a guess.
    pub version: u32,
    /// Strip entries, left to right. In a version 3 record the built-in
    /// tool entries — the Browser included — come in strip position order
    /// and the web page records follow them, appended; in a version 2
    /// record pages sit at their old strip positions among the tools; in a
    /// version 1 record every entry is a tool. Empty means every tool was
    /// closed; the record is kept (and restored) as written.
    #[serde(default, deserialize_with = "de_tab_entries")]
    pub order: Vec<TabEntryState>,
    /// The tool whose page was showing. Version 3 writes a tool identity;
    /// a version 2 record may name one page instead (`{"web": "<id>"}`),
    /// which restores as the Browser tool's list.
    #[serde(default)]
    pub active: TabSelectionState,
    /// The tool an emptied panel resumes when reopened.
    #[serde(default, deserialize_with = "crate::core::config::de_lenient")]
    pub last_used: crate::core::config::RightPanelTab,
    /// Whether the panel column was expanded.
    #[serde(default)]
    pub open: bool,
}

impl ToolLayoutState {
    pub const CURRENT_VERSION: u32 = 3;

    /// Whether this build can read the record: written by it or by an older
    /// one. Anything newer is left to its own build.
    pub fn readable(&self) -> bool {
        self.version <= Self::CURRENT_VERSION
    }
}

/// The strip order, read one entry at a time. [`de_lenient`] is
/// all-or-nothing per field, which here would mean one entry this build does
/// not know — written by a newer one — throwing away every good entry and
/// taking the whole views file into quarantine with them. Each entry stands
/// alone: an object names a web page, a string a built-in tool (which is how
/// a version 1 record migrates — every entry it has is a tool string); the
/// rest are logged and dropped. An `order` that is not a list at all falls
/// back to empty.
fn de_tab_entries<'de, D>(deserializer: D) -> Result<Vec<TabEntryState>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = serde_json::Value::deserialize(deserializer)?;
    let Some(entries) = value.as_array() else {
        log::warn!("ignoring tool layout order {value}: expected a list of strip entries");
        return Ok(Vec::new());
    };
    Ok(entries
        .iter()
        .filter_map(|raw| match TabEntryState::deserialize(raw) {
            Ok(entry) => Some(entry),
            Err(e) => {
                log::warn!("ignoring unknown entry in a workspace's layout order: {raw} ({e})");
                None
            }
        })
        .collect())
}

impl Default for WindowView {
    fn default() -> Self {
        Self {
            id: WorkspaceId::new(),
            window: None,
            open: true,
            last_active: now_secs(),
            host: None,
            label: None,
            subject: None,
            synced: false,
            seen_agents: Vec::new(),
            tool_layout: None,
            tabs_state: None,
        }
    }
}

impl WindowView {
    pub fn touch(&mut self) {
        self.last_active = now_secs();
    }

    pub fn on_remote(host: RemoteRef) -> WindowView {
        WindowView {
            host: Some(host),
            ..WindowView::default()
        }
    }

    pub fn is_remote(&self) -> bool {
        self.host.is_some()
    }

    /// Remember `slug` as running here, moving it to the end if it was
    /// already known. Answers whether anything changed.
    pub fn saw_agent(&mut self, slug: &str) -> bool {
        if self.seen_agents.last().is_some_and(|s| s == slug) {
            return false;
        }
        self.seen_agents.retain(|s| s != slug);
        self.seen_agents.push(slug.to_string());
        true
    }

    pub fn host_id(&self) -> crate::host::HostId {
        match &self.host {
            Some(r) => r.host_id(),
            None => crate::host::HostId::LOCAL,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct WindowViews {
    pub views: Vec<WindowView>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub active: Option<WorkspaceId>,
}

impl WindowViews {
    pub fn load() -> Option<Self> {
        let path = Self::path()?;
        let text = std::fs::read_to_string(&path).ok()?;
        match serde_json::from_str(crate::core::config::strip_bom(&text)) {
            Ok(loaded) => Some(loaded),
            Err(e) => {
                // The next `save` overwrites this file wholesale, so ignoring a
                // corrupt one quietly discards whatever it held. Keep a copy
                // aside first, the way `load_machine` does.
                log::warn!(
                    "failed to parse views at {}: {e}; quarantining it",
                    path.display()
                );
                crate::core::config::quarantine(&path);
                None
            }
        }
    }

    pub fn get(&self, id: WorkspaceId) -> Option<&WindowView> {
        self.views.iter().find(|w| w.id == id)
    }

    pub fn get_mut(&mut self, id: WorkspaceId) -> Option<&mut WindowView> {
        self.views.iter_mut().find(|w| w.id == id)
    }

    /// Every entry routing through `Profile { id }` — the set a profile
    /// deletion forgets (#485). The caller subtracts entries with a live or
    /// in-flight link before acting on the list.
    pub fn workspaces_via_profile(&self, id: uuid::Uuid) -> Vec<WorkspaceId> {
        self.views
            .iter()
            .filter(|w| matches!(&w.host, Some(h) if h.target == RemoteTarget::Profile { id }))
            .map(|w| w.id)
            .collect()
    }

    /// The workspaces `SelectWorkspace1`…`9`, the Workspaces menu and the
    /// switcher number, in the order the numbers keep: the order this client
    /// first had each one (#760). The list is append-only apart from
    /// deletions, so a number stays with its workspace however often it is
    /// switched to, closed or reopened — the MRU order it used to follow
    /// handed slot 1 to whichever one was used last.
    ///
    /// Synced references are left out: a machine's listing mirrored at
    /// connect time is not a workspace this client has had, and letting it in
    /// would hand the next nine slots to whatever another client made there.
    /// Opening one is what [`WindowViews::mark_claimed`] numbers it for.
    pub fn numbered(&self) -> impl Iterator<Item = &WindowView> {
        self.views.iter().filter(|w| !w.synced)
    }

    /// The entry for `id` stops being a synced reference and becomes this
    /// client's own. A synced entry is moved to the end first, so it takes
    /// the next free number rather than slotting in among — and shifting —
    /// the ones already handed out.
    pub fn mark_claimed(&mut self, id: WorkspaceId) {
        let Some(at) = self.views.iter().position(|w| w.id == id) else {
            return;
        };
        if self.views[at].synced {
            let mut view = self.views.remove(at);
            view.synced = false;
            self.views.push(view);
        }
    }

    pub fn open_views(&self) -> impl Iterator<Item = &WindowView> {
        self.views.iter().filter(|w| w.open)
    }

    pub fn workspace_to_restore(&self) -> Option<WorkspaceId> {
        let focused = self
            .active
            .filter(|id| self.get(*id).is_some_and(|w| w.open));
        focused
            .or_else(|| {
                self.open_views()
                    .max_by_key(|w| w.last_active)
                    .map(|w| w.id)
            })
            .or_else(|| {
                // Never a synced reference: its clock is another client's
                // activity, and "restore" landing on a workspace this client
                // has never opened would dial a machine unasked at launch.
                self.views
                    .iter()
                    .filter(|w| !w.synced)
                    .max_by_key(|w| w.last_active)
                    .map(|w| w.id)
            })
    }

    pub fn save(&self) {
        let Some(path) = Self::path() else {
            return;
        };
        if let Some(parent) = path.parent()
            && let Err(e) = std::fs::create_dir_all(parent)
        {
            log::warn!("failed to create views dir {}: {e}", parent.display());
            return;
        }
        let json = match serde_json::to_string_pretty(self) {
            Ok(j) => j,
            Err(e) => {
                log::warn!("failed to serialize views: {e}");
                return;
            }
        };
        if let Err(e) = crate::core::config::write_atomic(&path, json.as_bytes()) {
            log::warn!("failed to write views to {}: {e}", path.display());
        }
    }

    fn path() -> Option<PathBuf> {
        crate::core::config::config_path("views.json")
    }
}

fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use std::sync::{Mutex, MutexGuard};

    use super::*;

    static SESSION_FILE: Mutex<()> = Mutex::new(());

    fn lock_session_file() -> MutexGuard<'static, ()> {
        SESSION_FILE.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn pin_config_dir() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("lyrel-covtest-{}", std::process::id()));
        std::fs::create_dir_all(&dir).ok();
        crate::core::config::set_config_dir(dir.clone());
        dir
    }

    fn view() -> WindowView {
        WindowView::default()
    }

    fn remote_view(alias: &str) -> WindowView {
        WindowView::on_remote(RemoteRef::new(
            RemoteTarget::Alias {
                alias: alias.into(),
            },
            WorkspaceId::new(),
        ))
    }

    fn profile_view(id: uuid::Uuid) -> WindowView {
        WindowView::on_remote(RemoteRef::new(
            RemoteTarget::Profile { id },
            WorkspaceId::new(),
        ))
    }

    #[test]
    fn views_saved_before_the_snapshot_existed_still_load() {
        // #485 added `RemoteRef.via`; a views file written before it has no
        // such field and must deserialize with `None`.
        let id = uuid::Uuid::new_v4();
        let ws = uuid::Uuid::new_v4();
        let json = format!(
            r#"{{"views":[{{"id":"{ws}","open":true,"last_active":1700000000,"host":{{"target":{{"kind":"profile","id":"{id}"}},"workspace":"{ws}"}}}}]}}"#
        );
        let views: WindowViews = serde_json::from_str(&json).unwrap();
        let host = views.views[0].host.as_ref().unwrap();
        assert_eq!(host.target, RemoteTarget::Profile { id });
        assert_eq!(host.via, None);
    }

    #[test]
    fn remote_ref_with_a_snapshot_round_trips() {
        let mut host = RemoteRef::new(
            RemoteTarget::Profile {
                id: uuid::Uuid::new_v4(),
            },
            WorkspaceId::new(),
        );
        host.via = Some(RouteSnapshot {
            name: "lager".into(),
            user: "deploy".into(),
            host: "10.2.3.4".into(),
            port: 2222,
        });
        let back: RemoteRef = serde_json::from_str(&serde_json::to_string(&host).unwrap()).unwrap();
        assert_eq!(back, host, "equality ignores via, so compare it directly");
        assert_eq!(
            back.via.as_ref().unwrap().endpoint(),
            "deploy@10.2.3.4:2222"
        );
    }

    #[test]
    fn remote_ref_equality_ignores_the_snapshot() {
        let target = RemoteTarget::Profile {
            id: uuid::Uuid::new_v4(),
        };
        let ws = WorkspaceId::new();
        let bare = RemoteRef::new(target.clone(), ws);
        let mut remembered = RemoteRef::new(target, ws);
        remembered.via = Some(RouteSnapshot {
            name: "lager".into(),
            user: String::new(),
            host: "h".into(),
            port: 22,
        });
        // `claim_remote` finds existing entries by this equality; a refreshed
        // snapshot must never read as a different route and pile up entries.
        assert_eq!(bare, remembered);
    }

    #[test]
    fn route_label_never_lands_on_a_bare_profile_uuid() {
        // The symptom of #485, pinned: a profile entry whose config is gone
        // must never render its raw UUID as a name.
        let id = uuid::Uuid::new_v4();
        let bare = RemoteRef::new(RemoteTarget::Profile { id }, WorkspaceId::new());
        let label = bare.route_label("已删除的配置");
        assert_eq!(label, "已删除的配置");
        assert!(!label.contains(id.to_string().as_str()));

        let mut remembered = bare.clone();
        remembered.via = Some(RouteSnapshot {
            name: "lager".into(),
            user: "qhw".into(),
            host: "222.29.101.16".into(),
            port: 22,
        });
        assert_eq!(remembered.route_label("已删除的配置"), "lager");

        // Targets that spell themselves readably never need the placeholder.
        let alias = RemoteRef::new(
            RemoteTarget::Alias {
                alias: "build-box".into(),
            },
            WorkspaceId::new(),
        );
        assert_eq!(alias.route_label("已删除的配置"), "build-box");
    }

    #[test]
    fn snapshot_label_prefers_the_name_then_the_endpoint() {
        let named = RouteSnapshot {
            name: "lager".into(),
            user: "qhw".into(),
            host: "222.29.101.16".into(),
            port: 22,
        };
        assert_eq!(named.label(), "lager");
        let unnamed = RouteSnapshot {
            name: "  ".into(),
            ..named.clone()
        };
        assert_eq!(unnamed.label(), "qhw@222.29.101.16");
        assert_eq!(named.endpoint(), "qhw@222.29.101.16");
    }

    #[test]
    fn resolvable_covers_both_dangling_kinds() {
        let id = uuid::Uuid::new_v4();
        let mut profile = crate::core::ssh_profile::SshProfile::new("lager");
        profile.id = id;
        let profiles = std::slice::from_ref(&profile);

        let by_profile = RemoteTarget::Profile { id };
        assert!(by_profile.resolvable(profiles, |_| false));
        assert!(!by_profile.resolvable(&[], |_| true));

        let by_alias = RemoteTarget::Alias {
            alias: "build-box".into(),
        };
        assert!(by_alias.resolvable(&[], |a| a == "build-box"));
        assert!(!by_alias.resolvable(profiles, |_| false));

        // Self-contained targets never dangle.
        for target in [
            RemoteTarget::direct("me", "box.local", 22),
            RemoteTarget::Wsl {
                distro: "Ubuntu".into(),
            },
            RemoteTarget::LocalStdio {
                program: "lyrel-server".into(),
                args: vec![],
            },
        ] {
            assert!(target.resolvable(&[], |_| false), "{target}");
        }
    }

    #[test]
    fn workspaces_via_profile_counts_all_and_only_its_entries() {
        let doomed = uuid::Uuid::new_v4();
        let kept = uuid::Uuid::new_v4();
        let a = profile_view(doomed);
        let b = profile_view(doomed);
        let c = profile_view(kept);
        let d = remote_view("build-box");
        let e = view();
        let views = WindowViews {
            views: vec![a.clone(), b.clone(), c, d, e],
            ..WindowViews::default()
        };
        let got = views.workspaces_via_profile(doomed);
        assert_eq!(got.len(), 2, "one machine can hold several entries (#485)");
        assert!(got.contains(&a.id) && got.contains(&b.id));
    }

    #[test]
    fn views_round_trip_through_their_file() {
        let _file = lock_session_file();
        pin_config_dir();
        let mut entry = remote_view("build-box");
        entry.open = false;
        entry.last_active = 1_700_000_000;
        let id = entry.id;
        let host = entry.host.clone();
        WindowViews {
            active: Some(id),
            views: vec![entry],
        }
        .save();
        let loaded = WindowViews::load().expect("a saved views file should load back");
        let only = &loaded.views[0];
        assert_eq!(only.id, id, "identity must survive a restart");
        assert_eq!(
            only.host, host,
            "the remote pointer is the load-bearing half"
        );
        assert!(!only.open);
        assert_eq!(only.last_active, 1_700_000_000);
        assert_eq!(loaded.active, Some(id));
    }

    #[test]
    fn tool_layout_round_trips_on_its_workspace_and_older_builds_ignore_it() {
        use crate::core::config::RightPanelTab::{Info, Scm};
        let state = ToolLayoutState {
            version: ToolLayoutState::CURRENT_VERSION,
            order: vec![
                TabEntryState::Tool(Info),
                TabEntryState::Web(WebTabState {
                    id: "web-a".into(),
                    address: "http://127.0.0.1:3000".into(),
                    host: None,
                    title: String::new(),
                    html_path: None,
                }),
                TabEntryState::Tool(Scm),
            ],
            active: TabSelectionState::Web("web-a".into()),
            last_used: Scm,
            open: true,
        };
        let mut entry = view();
        entry.tool_layout = Some(state.clone());
        let json = serde_json::to_string(&entry).unwrap();

        let back: WindowView = serde_json::from_str(&json).unwrap();
        assert_eq!(
            back.tool_layout,
            Some(state),
            "the layout a workspace was left in survives a restart, web pages included"
        );

        // A build that predates the field skips it and keeps every record it
        // does know: rollback drops the layout, not the views file.
        let mut raw = serde_json::to_value(&entry).unwrap();
        raw.as_object_mut().unwrap().remove("tool_layout");
        let legacy: WindowView = serde_json::from_value(raw).unwrap();
        assert_eq!(legacy.tool_layout, None);
        assert_eq!(legacy.id, entry.id);
    }

    #[test]
    fn tool_layout_keeps_an_empty_order_and_last_used_as_written() {
        use crate::core::config::RightPanelTab::GitHub;
        let state = ToolLayoutState {
            version: ToolLayoutState::CURRENT_VERSION,
            order: Vec::new(),
            active: TabSelectionState::Tool(GitHub),
            last_used: GitHub,
            open: false,
        };
        let back: ToolLayoutState = serde_json::from_str(&serde_json::to_string(&state).unwrap())
            .expect("an emptied layout must not fail the views file");
        assert!(
            back.order.is_empty(),
            "an emptied order is retained, not replaced by a default tab set"
        );
        assert_eq!(back.active, TabSelectionState::Tool(GitHub));
        assert_eq!(back.last_used, GitHub, "the emptied panel's resume target");
        assert!(!back.open);
    }

    #[test]
    fn tool_layout_drops_unknown_entries_instead_of_the_whole_record() {
        use crate::core::config::RightPanelTab::{Files, GitHub, Info};
        // "pomodoro" is a tool a newer build wrote; this one keeps the entries
        // it knows and every field around them.
        let json = r#"{
            "version": 2,
            "order": ["files", "pomodoro", "github"],
            "active": "files",
            "last_used": "pomodoro",
            "open": true
        }"#;
        let state: ToolLayoutState = serde_json::from_str(json).unwrap();
        assert_eq!(
            state.order,
            [TabEntryState::Tool(Files), TabEntryState::Tool(GitHub)]
        );
        assert_eq!(state.active, TabSelectionState::Tool(Files));
        assert_eq!(
            state.last_used, Info,
            "an unknown tool falls back to Info, the way an invalid config value does"
        );
        assert!(state.open);
    }

    #[test]
    fn a_v1_tool_only_layout_migrates_to_v2_on_read() {
        use crate::core::config::RightPanelTab::{Files, Scm};
        // Every build since #348 writes this shape: an order of tool names, a
        // tool selection. #391 keeps it readable without a rewrite pass —
        // each untagged entry parses as the tool it names.
        let json = r#"{
            "version": 1,
            "order": ["files", "scm"],
            "active": "scm",
            "last_used": "files",
            "open": true
        }"#;
        let state: ToolLayoutState = serde_json::from_str(json).unwrap();
        assert!(state.readable(), "a v1 record is this build's to read");
        assert_eq!(
            state.order,
            [TabEntryState::Tool(Files), TabEntryState::Tool(Scm)]
        );
        assert_eq!(state.active, TabSelectionState::Tool(Scm));
        assert_eq!(state.last_used, Files);
        assert!(state.open);
    }

    #[test]
    fn web_tabs_round_trip_with_host_binding_and_selection() {
        use crate::core::config::RightPanelTab::Info;
        let remote = RemoteRef::new(
            RemoteTarget::Profile {
                id: uuid::Uuid::from_u128(0x391),
            },
            WorkspaceId::new(),
        );
        let state = ToolLayoutState {
            version: ToolLayoutState::CURRENT_VERSION,
            order: vec![
                TabEntryState::Tool(Info),
                TabEntryState::Web(WebTabState {
                    id: "web-local".into(),
                    address: "http://localhost:5173".into(),
                    host: None,
                    title: "Vite".into(),
                    html_path: None,
                }),
                TabEntryState::Web(WebTabState {
                    id: "web-remote".into(),
                    address: "http://127.0.0.1:8080".into(),
                    host: Some(remote),
                    title: String::new(),
                    html_path: Some("/remote/index.html".into()),
                }),
            ],
            active: TabSelectionState::Web("web-remote".into()),
            last_used: Info,
            open: true,
        };
        let json = serde_json::to_string(&state).unwrap();
        assert!(
            !json.contains("\"source\""),
            "a preview's live pane binding is never part of the saved layout: {json}"
        );
        let back: ToolLayoutState = serde_json::from_str(&json)
            .expect("web tabs keep their ids, order, addresses and Host bindings");
        assert_eq!(back, state);
        assert!(
            json.contains("\"web-local\""),
            "the stable instance id is the durable handle"
        );

        // A record written by the build that did persist an agent preview's
        // pane still reads: the remembered number is ignored, so restoration
        // has no source to send to until a fresh request binds one.
        let source_workspace = WorkspaceId::new();
        let legacy = format!(
            r#"{{"version":2,"order":[{{"id":"web-preview","address":"http://localhost:5173","source":{{"workspace":"{source_workspace}","pane":42,"scratch":"/tmp/lyrel-preview"}}}}],"active":{{"web":"web-preview"}},"last_used":"info","open":true}}"#
        );
        let restored: ToolLayoutState = serde_json::from_str(&legacy)
            .expect("a layout carrying an old preview source stays readable");
        assert!(matches!(
            &restored.order[0],
            TabEntryState::Web(tab)
                if tab.id == "web-preview" && tab.address == "http://localhost:5173"
        ));
        let rewritten = serde_json::to_string(&restored).unwrap();
        assert!(
            !rewritten.contains("\"source\""),
            "the next save drops the stale source: {rewritten}"
        );
    }

    #[test]
    fn a_web_selection_keeps_its_id_for_the_consumer_to_resolve() {
        // A v2 record whose selected web tab is not in the order (its tab was
        // destroyed by a newer build's rule, say) still yields the id: the UI
        // layer, not this schema, resolves a dangling selection to the
        // last-used tool — dropping the id here would be a guess about the
        // UI's resume rule.
        let json = r#"{
            "version": 2,
            "order": ["info"],
            "active": {"web": "web-gone"},
            "last_used": "info",
            "open": true
        }"#;
        let state: ToolLayoutState = serde_json::from_str(json).unwrap();
        assert_eq!(state.active, TabSelectionState::Web("web-gone".into()));
    }

    #[test]
    fn a_tool_selection_round_trips_through_its_labeled_form() {
        use crate::core::config::RightPanelTab::Files;
        let state = TabSelectionState::Tool(Files);
        let json = serde_json::to_string(&state).unwrap();
        assert_eq!(json, r#"{"tool":"files"}"#);
        let back: TabSelectionState = serde_json::from_str(&json).unwrap();
        assert_eq!(back, state);
    }

    #[test]
    fn tool_layout_newer_than_this_build_is_not_read() {
        let state = ToolLayoutState {
            version: ToolLayoutState::CURRENT_VERSION + 1,
            ..tool_layout_fixture()
        };
        assert!(
            !state.readable(),
            "a record from a newer build reads as no layout, not as a guess"
        );
        let current = tool_layout_fixture();
        assert!(current.readable());
    }

    fn tool_layout_fixture() -> ToolLayoutState {
        ToolLayoutState {
            version: ToolLayoutState::CURRENT_VERSION,
            order: vec![TabEntryState::Tool(
                crate::core::config::RightPanelTab::Info,
            )],
            active: TabSelectionState::Tool(crate::core::config::RightPanelTab::Info),
            last_used: crate::core::config::RightPanelTab::Info,
            open: false,
        }
    }

    #[test]
    fn a_corrupt_views_file_is_kept_aside_before_being_ignored() {
        let _file = lock_session_file();
        let dir = pin_config_dir();
        let path = dir.join("views.json");
        let aside = dir.join("views.json.corrupt");
        std::fs::remove_file(&aside).ok();
        std::fs::write(&path, "{ not json").unwrap();

        assert!(
            WindowViews::load().is_none(),
            "a corrupt file yields nothing rather than a guess"
        );
        assert_eq!(
            std::fs::read_to_string(&aside).as_deref().ok(),
            Some("{ not json"),
            "the next save overwrites views.json wholesale, so the old contents \
             must already be parked beside it"
        );

        std::fs::remove_file(&path).ok();
        std::fs::remove_file(&aside).ok();
    }

    #[test]
    fn an_empty_or_partial_file_decodes_to_defaults() {
        let empty: WindowViews = serde_json::from_str("{}").unwrap();
        assert!(empty.views.is_empty());
        assert!(empty.active.is_none());
        let partial: WindowViews = serde_json::from_str(r#"{"views":[{}]}"#).unwrap();
        assert_eq!(partial.views.len(), 1);
        assert!(!partial.views[0].is_remote());
    }

    #[test]
    fn connection_keys_match_the_contract_table() {
        let uuid = uuid::Uuid::parse_str("6a8f2a1e-1c1b-4f7a-9d3e-2b5c8e4a7f01").unwrap();
        assert_eq!(
            RemoteTarget::Profile { id: uuid }.connection_key(),
            "ssh-profile:6a8f2a1e-1c1b-4f7a-9d3e-2b5c8e4a7f01"
        );
        assert_eq!(
            RemoteTarget::Alias {
                alias: "devbox".into()
            }
            .connection_key(),
            "ssh-alias:devbox"
        );
        assert_eq!(
            RemoteTarget::direct("me", "box.local", 22).connection_key(),
            "ssh-direct:me@box.local:22"
        );
        assert_eq!(
            RemoteTarget::direct("me", "box.local", 2222).connection_key(),
            "ssh-direct:me@box.local:2222"
        );
        assert_eq!(
            RemoteTarget::Wsl {
                distro: "Ubuntu".into()
            }
            .connection_key(),
            "wsl:Ubuntu"
        );
    }

    #[test]
    fn every_machine_but_a_stdio_one_has_a_server_to_restart() {
        assert!(
            RemoteTarget::Profile {
                id: uuid::Uuid::nil()
            }
            .hosts_our_server()
        );
        assert!(
            RemoteTarget::Alias {
                alias: "devbox".into()
            }
            .hosts_our_server()
        );
        assert!(RemoteTarget::direct("me", "box.local", 22).hosts_our_server());
        assert!(
            RemoteTarget::Wsl {
                distro: "Ubuntu".into()
            }
            .hosts_our_server(),
            "a distribution's server is installed and launched from here, like an SSH one"
        );
        assert!(
            !RemoteTarget::LocalStdio {
                program: "lyrel-server".into(),
                args: vec!["--stdio".into()],
            }
            .hosts_our_server(),
            "a stdio program is whatever the user named, not a daemon of ours"
        );
    }

    #[test]
    fn direct_targets_normalize_and_reuse_the_quick_connect_parser() {
        assert_eq!(
            RemoteTarget::parse_direct("ssh://me@Box.Local"),
            Some(RemoteTarget::direct("me", "box.local", 22))
        );
        assert_eq!(
            RemoteTarget::parse_direct("me@box.local:2222"),
            Some(RemoteTarget::direct("me", "box.local", 2222))
        );
        let shouty = RemoteTarget::Direct {
            user: "me".into(),
            host: "BOX.LOCAL".into(),
            port: 22,
        };
        assert_eq!(
            shouty.host_id(),
            RemoteTarget::direct("me", "box.local", 22).host_id()
        );
        assert_eq!(RemoteTarget::parse_direct(""), None);
        assert_eq!(RemoteTarget::parse_direct("me@box:0"), None);
        assert_ne!(
            RemoteTarget::Alias {
                alias: "Devbox".into()
            }
            .connection_key(),
            RemoteTarget::Alias {
                alias: "devbox".into()
            }
            .connection_key()
        );
    }

    #[test]
    fn a_local_stdio_target_is_its_own_machine() {
        let a = RemoteTarget::LocalStdio {
            program: "/opt/lyrel-server".into(),
            args: vec!["--stdio".into()],
        };
        let b = RemoteTarget::LocalStdio {
            program: "/tmp/other-server".into(),
            args: vec!["--stdio".into()],
        };
        assert_eq!(a.connection_key(), "local-stdio:/opt/lyrel-server --stdio");
        assert_ne!(a.host_id(), b.host_id());
        assert!(
            !a.host_id().is_local(),
            "a routed target is never the local host"
        );
        assert_eq!(a.to_string(), "local:lyrel-server");
    }

    #[test]
    fn views_on_one_box_share_a_host_id() {
        let target = RemoteTarget::Alias {
            alias: "devbox".into(),
        };
        let a = WindowView::on_remote(RemoteRef::new(target.clone(), WorkspaceId::new()));
        let b = WindowView::on_remote(RemoteRef::new(target.clone(), WorkspaceId::new()));
        assert_ne!(
            a.host.as_ref().unwrap().workspace,
            b.host.as_ref().unwrap().workspace
        );
        assert_eq!(a.host_id(), b.host_id(), "same machine, one HostId");
        assert!(!a.host_id().is_local());

        let other = remote_view("other");
        assert_ne!(a.host_id(), other.host_id());

        assert_eq!(view().host_id(), crate::host::HostId::LOCAL);
        assert_eq!(
            a.host.as_ref().unwrap().store_key(),
            a.host.as_ref().unwrap().workspace.to_string()
        );
    }

    #[test]
    fn open_views_partition_by_flag() {
        let mut open_one = view();
        open_one.open = true;
        let mut closed = view();
        closed.open = false;
        let open_id = open_one.id;
        let all = WindowViews {
            active: None,
            views: vec![open_one, closed],
        };
        assert_eq!(
            all.open_views().map(|w| w.id).collect::<Vec<_>>(),
            vec![open_id]
        );
    }

    #[test]
    fn launch_restore_never_lands_on_a_synced_reference() {
        // A synced entry's clock is another client's activity; restoring it
        // would dial its machine unasked at launch.
        let mut synced = view();
        synced.open = false;
        synced.synced = true;
        synced.last_active = 999;
        let mut mine = view();
        mine.open = false;
        mine.last_active = 10;
        let mine_id = mine.id;

        let all = WindowViews {
            active: None,
            views: vec![synced, mine],
        };
        assert_eq!(all.workspace_to_restore(), Some(mine_id));

        let mut only_synced = view();
        only_synced.open = false;
        only_synced.synced = true;
        let all = WindowViews {
            active: None,
            views: vec![only_synced],
        };
        assert_eq!(
            all.workspace_to_restore(),
            None,
            "nothing of this client's own to restore starts fresh instead"
        );
    }

    #[test]
    fn launch_restores_the_focused_workspace_not_the_most_recently_touched() {
        let mut focused = view();
        focused.open = true;
        focused.last_active = 100;
        let mut busier = view();
        busier.open = true;
        busier.last_active = 900;
        let (focused_id, busier_id) = (focused.id, busier.id);

        let all = WindowViews {
            active: Some(focused_id),
            views: vec![focused, busier],
        };
        assert_eq!(all.workspace_to_restore(), Some(focused_id));
        assert_eq!(
            all.open_views().count(),
            2,
            "the others stay open in the store — launch detaches them, this does not"
        );

        let all = WindowViews {
            active: None,
            ..all
        };
        assert_eq!(all.workspace_to_restore(), Some(busier_id));

        let mut closed = view();
        closed.open = false;
        let closed_id = closed.id;
        let mut open_one = view();
        open_one.open = true;
        let open_id = open_one.id;
        let all = WindowViews {
            active: Some(closed_id),
            views: vec![closed, open_one],
        };
        assert_eq!(all.workspace_to_restore(), Some(open_id));

        let mut first_closed = view();
        first_closed.open = false;
        first_closed.last_active = 100;
        let mut closed_last = view();
        closed_last.open = false;
        closed_last.last_active = 900;
        let closed_last_id = closed_last.id;
        let all = WindowViews {
            active: None,
            views: vec![first_closed, closed_last],
        };
        assert_eq!(all.workspace_to_restore(), Some(closed_last_id));

        let all = WindowViews {
            active: Some(WorkspaceId::new()),
            ..all
        };
        assert_eq!(all.workspace_to_restore(), Some(closed_last_id));

        assert_eq!(WindowViews::default().workspace_to_restore(), None);
    }

    #[test]
    fn an_open_workspace_outranks_a_more_recently_touched_detached_one() {
        let mut open_one = view();
        open_one.open = true;
        open_one.last_active = 100;
        let open_id = open_one.id;
        let mut detached = view();
        detached.open = false;
        detached.last_active = 900;

        let all = WindowViews {
            active: None,
            views: vec![open_one, detached],
        };
        assert_eq!(all.workspace_to_restore(), Some(open_id));
    }

    fn numbers(views: &WindowViews) -> Vec<WorkspaceId> {
        views.numbered().map(|w| w.id).collect()
    }

    #[test]
    fn workspace_numbers_do_not_follow_use() {
        let (a, b, c) = (view(), view(), view());
        let (a_id, b_id, c_id) = (a.id, b.id, c.id);
        let mut views = WindowViews {
            views: vec![a, b, c],
            ..WindowViews::default()
        };
        // Using the third one, closing the first: the MRU order the numbers
        // used to follow would now be c, b, a (#760).
        views.get_mut(c_id).unwrap().last_active = u64::MAX;
        views.get_mut(a_id).unwrap().open = false;
        views.active = Some(c_id);
        assert_eq!(numbers(&views), vec![a_id, b_id, c_id]);
    }

    #[test]
    fn a_synced_reference_takes_no_number_until_it_is_opened() {
        let a = view();
        let mut synced = view();
        synced.synced = true;
        synced.open = false;
        let b = view();
        let (a_id, s_id, b_id) = (a.id, synced.id, b.id);
        let mut views = WindowViews {
            views: vec![a, synced, b],
            ..WindowViews::default()
        };
        assert_eq!(numbers(&views), vec![a_id, b_id]);

        // Opened, it takes the next number instead of pushing `b` along.
        views.mark_claimed(s_id);
        assert_eq!(numbers(&views), vec![a_id, b_id, s_id]);
        assert!(!views.get(s_id).unwrap().synced);

        // Claiming one that already has its number leaves it where it is.
        views.mark_claimed(a_id);
        assert_eq!(numbers(&views), vec![a_id, b_id, s_id]);
    }

    #[test]
    fn deleting_a_workspace_closes_the_gap_behind_it() {
        let (a, b, c) = (view(), view(), view());
        let (a_id, b_id, c_id) = (a.id, b.id, c.id);
        let mut views = WindowViews {
            views: vec![a, b, c],
            ..WindowViews::default()
        };
        views.views.retain(|w| w.id != b_id);
        assert_eq!(numbers(&views), vec![a_id, c_id]);
    }

    /// A remote workspace's quick-launch list is the agents seen running in
    /// it, so the list has to be in `views.json` with the rest of the
    /// workspace — an in-memory one would be empty after every restart.
    #[test]
    fn agents_seen_in_a_workspace_survive_a_restart() {
        let _file = lock_session_file();
        pin_config_dir();
        let mut entry = remote_view("build-box");
        assert!(entry.saw_agent("claude"));
        assert!(entry.saw_agent("codex"));
        assert!(!entry.saw_agent("codex"), "already the most recent");
        assert!(entry.saw_agent("claude"), "moves to the end");
        let id = entry.id;
        WindowViews {
            active: Some(id),
            views: vec![entry, view()],
        }
        .save();
        let loaded = WindowViews::load().expect("a saved views file should load back");
        assert_eq!(loaded.get(id).unwrap().seen_agents, vec!["codex", "claude"]);
        // A workspace that has seen nothing writes nothing for it.
        let text = std::fs::read_to_string(WindowViews::path().unwrap()).unwrap();
        assert_eq!(text.matches("seen_agents").count(), 1);
    }
}
