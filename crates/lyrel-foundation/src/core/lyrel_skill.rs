//! Embedded Lyrel usage guide and Host-abstracted skill management.
//!
//! Both `lyrel-cli` (`lyrel skill ...`) and `lyrel-app` (`Settings -> Skills`)
//! call this module so they share identical path resolution, status reporting,
//! idempotent installation/upgrade, foreign-file protection, and user-modification
//! separation on local and remote Hosts.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt::Write as _;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::core::agent_hooks::{HookAgent, HookTarget};
use crate::host::{Host, guard_off_ui};

pub const SKILL_NAME: &str = "lyrel";
pub const MANIFEST_FILE: &str = ".lyrel-skill.json";
const MANIFEST_SCHEMA: u32 = 1;
const MAX_READ_BYTES: u64 = 4 * 1024 * 1024;
const MAX_WALK_DEPTH: usize = 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EmbeddedSkillFile {
    pub path: &'static str,
    pub content: &'static str,
}

const EMBEDDED_FILES: &[EmbeddedSkillFile] = &[
    EmbeddedSkillFile {
        path: "SKILL.md",
        content: include_str!("../../../../skills/lyrel/SKILL.md"),
    },
    EmbeddedSkillFile {
        path: "references/commands.md",
        content: include_str!("../../../../skills/lyrel/references/commands.md"),
    },
    EmbeddedSkillFile {
        path: "references/delegation.md",
        content: include_str!("../../../../skills/lyrel/references/delegation.md"),
    },
];

/// Every file in the embedded Lyrel skill bundle, sourced directly from `skills/lyrel/`.
pub fn embedded_files() -> &'static [EmbeddedSkillFile] {
    EMBEDDED_FILES
}

/// The main `SKILL.md` guide embedded in the current binary.
pub fn embedded_guide() -> &'static str {
    EMBEDDED_FILES[0].content
}

/// Look up a specific file in the embedded bundle by relative path (e.g. `"SKILL.md"` or
/// `"references/commands.md"`).
pub fn embedded_file(rel_path: &str) -> Option<&'static str> {
    let normalized = rel_path.replace('\\', "/");
    EMBEDDED_FILES
        .iter()
        .find(|f| f.path == normalized)
        .map(|f| f.content)
}

/// Current package version bundled with this binary.
pub fn current_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

/// Deterministic SHA-256 digest covering all embedded files and their relative paths.
pub fn bundle_hash() -> String {
    let mut hasher = Sha256::new();
    for file in EMBEDDED_FILES {
        hasher.update(file.path.as_bytes());
        hasher.update(b"\0");
        hasher.update(file.content.as_bytes());
        hasher.update(b"\0");
    }
    hex_lower(&hasher.finalize())
}

fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hex_lower(&hasher.finalize())
}

fn hex_lower(digest: &[u8]) -> String {
    digest
        .iter()
        .fold(String::with_capacity(digest.len() * 2), |mut out, b| {
            let _ = write!(out, "{b:02x}");
            out
        })
}

/// Where the Lyrel usage guide is installed or inspected on the selected Host.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum LyrelSkillTarget {
    /// Default shared user location: `~/.agents/skills/lyrel`.
    Shared,
    /// Dedicated skills directory of one of the six supported agents.
    Agent(HookAgent),
    /// Explicit project-level shared location: `<project>/.agents/skills/lyrel`.
    Project(PathBuf),
}

impl LyrelSkillTarget {
    pub fn kind_slug(&self) -> &'static str {
        match self {
            LyrelSkillTarget::Shared => "shared",
            LyrelSkillTarget::Agent(agent) => agent.slug(),
            LyrelSkillTarget::Project(_) => "project",
        }
    }

    pub fn display_label(&self) -> String {
        match self {
            LyrelSkillTarget::Shared => "Shared (~/.agents/skills/lyrel)".to_string(),
            LyrelSkillTarget::Agent(agent) => agent.display_name().to_string(),
            LyrelSkillTarget::Project(dir) => format!("Project ({})", dir.display()),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LyrelSkillState {
    /// Target directory does not exist.
    NotInstalled,
    /// Managed by Lyrel and matches the current binary's embedded bundle.
    Installed,
    /// Managed by Lyrel with unmodified files, but from a different bundle version/hash.
    Outdated,
    /// Managed by Lyrel, but one or more managed files were modified or removed by the user.
    Modified,
    /// Target path exists but is not managed by Lyrel (no valid `.lyrel-skill.json` manifest).
    Foreign,
}

impl LyrelSkillState {
    pub fn as_str(self) -> &'static str {
        match self {
            LyrelSkillState::NotInstalled => "not_installed",
            LyrelSkillState::Installed => "installed",
            LyrelSkillState::Outdated => "outdated",
            LyrelSkillState::Modified => "modified",
            LyrelSkillState::Foreign => "foreign",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LyrelSkillStatus {
    pub target: LyrelSkillTarget,
    pub path: PathBuf,
    pub state: LyrelSkillState,
    pub installed_version: Option<String>,
    pub current_version: String,
    pub modified_files: Vec<String>,
    pub extra_files: Vec<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SetupOptions {
    pub dry_run: bool,
    pub force: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SetupAction {
    Installed,
    Updated,
    AlreadyUpToDate,
    WouldInstall,
    WouldUpdate,
}

impl SetupAction {
    pub fn as_str(self) -> &'static str {
        match self {
            SetupAction::Installed => "installed",
            SetupAction::Updated => "updated",
            SetupAction::AlreadyUpToDate => "already_up_to_date",
            SetupAction::WouldInstall => "would_install",
            SetupAction::WouldUpdate => "would_update",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SetupOutcome {
    pub target: LyrelSkillTarget,
    pub path: PathBuf,
    pub action: SetupAction,
    pub files_written: Vec<String>,
    pub preserved_files: Vec<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RemoveOptions {
    pub dry_run: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RemoveAction {
    Removed,
    RemovedManagedOnly,
    AlreadyAbsent,
    WouldRemove,
    WouldRemoveManagedOnly,
}

impl RemoveAction {
    pub fn as_str(self) -> &'static str {
        match self {
            RemoveAction::Removed => "removed",
            RemoveAction::RemovedManagedOnly => "removed_managed_only",
            RemoveAction::AlreadyAbsent => "already_absent",
            RemoveAction::WouldRemove => "would_remove",
            RemoveAction::WouldRemoveManagedOnly => "would_remove_managed_only",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoveOutcome {
    pub target: LyrelSkillTarget,
    pub path: PathBuf,
    pub action: RemoveAction,
    pub removed_files: Vec<String>,
    pub preserved_files: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct SkillManifest {
    schema: u32,
    managed_by: String,
    version: String,
    bundle_hash: String,
    files: BTreeMap<String, String>,
}

impl SkillManifest {
    fn current() -> Self {
        let files = EMBEDDED_FILES
            .iter()
            .map(|f| (f.path.to_string(), sha256_hex(f.content.as_bytes())))
            .collect();
        Self {
            schema: MANIFEST_SCHEMA,
            managed_by: SKILL_NAME.to_string(),
            version: current_version().to_string(),
            bundle_hash: bundle_hash(),
            files,
        }
    }
}

fn host_home(host: &dyn Host) -> io::Result<PathBuf> {
    let env = host.agent_environment()?;
    let keys = if host.separator() == '\\' {
        ["USERPROFILE", "HOME"]
    } else {
        ["HOME", "USERPROFILE"]
    };
    keys.into_iter()
        .find_map(|key| env.get(key).filter(|v| !v.is_empty()))
        .map(PathBuf::from)
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::Unsupported,
                "selected Host did not report HOME/USERPROFILE",
            )
        })
}

fn under(host: &dyn Host, base: &Path, parts: &[&str]) -> PathBuf {
    parts
        .iter()
        .fold(base.to_path_buf(), |acc, part| host.join(&acc, part))
}

fn join_rel(host: &dyn Host, base: &Path, rel: &str) -> PathBuf {
    rel.split('/')
        .filter(|part| !part.is_empty())
        .fold(base.to_path_buf(), |acc, part| host.join(&acc, part))
}

/// Resolve the concrete skill installation directory on `host` for `target`.
pub fn resolve_path(
    host: &dyn Host,
    launch_commands: Option<&HashMap<String, String>>,
    target: &LyrelSkillTarget,
) -> io::Result<PathBuf> {
    guard_off_ui();
    if !host.is_connected() {
        return Err(io::Error::new(
            io::ErrorKind::NotConnected,
            "selected Host is disconnected",
        ));
    }
    match target {
        LyrelSkillTarget::Shared => {
            let home = host_home(host)?;
            Ok(under(host, &home, &[".agents", "skills", SKILL_NAME]))
        }
        LyrelSkillTarget::Agent(agent) => {
            let home = host_home(host)?;
            let mut hook_target = HookTarget::remote(host, home);
            if let Some(commands) = launch_commands {
                hook_target = hook_target.with_launch_commands(commands);
            }
            let skills_root = hook_target.agent_skills_dir(*agent)?;
            Ok(host.join(&skills_root, SKILL_NAME))
        }
        LyrelSkillTarget::Project(project) => {
            if !host.is_absolute(project) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "project directory must be an absolute path on the selected Host",
                ));
            }
            Ok(under(host, project, &[".agents", "skills", SKILL_NAME]))
        }
    }
}

struct Inspection {
    status: LyrelSkillStatus,
    manifest: Option<SkillManifest>,
    unmodified_managed_files: Vec<String>,
    existing_modified_files: Vec<String>,
    subdirs: Vec<String>,
}

fn inspect(
    host: &dyn Host,
    launch_commands: Option<&HashMap<String, String>>,
    target: &LyrelSkillTarget,
) -> io::Result<Inspection> {
    let path = resolve_path(host, launch_commands, target)?;
    let version = current_version().to_string();

    let meta = match host.stat(&path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            return Ok(Inspection {
                status: LyrelSkillStatus {
                    target: target.clone(),
                    path,
                    state: LyrelSkillState::NotInstalled,
                    installed_version: None,
                    current_version: version,
                    modified_files: Vec::new(),
                    extra_files: Vec::new(),
                },
                manifest: None,
                unmodified_managed_files: Vec::new(),
                existing_modified_files: Vec::new(),
                subdirs: Vec::new(),
            });
        }
        Err(err) => return Err(err),
    };

    if !meta.is_dir || meta.is_symlink {
        return Ok(Inspection {
            status: LyrelSkillStatus {
                target: target.clone(),
                path,
                state: LyrelSkillState::Foreign,
                installed_version: None,
                current_version: version,
                modified_files: Vec::new(),
                extra_files: Vec::new(),
            },
            manifest: None,
            unmodified_managed_files: Vec::new(),
            existing_modified_files: Vec::new(),
            subdirs: Vec::new(),
        });
    }

    let manifest_path = host.join(&path, MANIFEST_FILE);
    let manifest = match host.read_file(&manifest_path, MAX_READ_BYTES) {
        Ok(bytes) => match serde_json::from_slice::<SkillManifest>(&bytes) {
            Ok(m) if m.schema == MANIFEST_SCHEMA && m.managed_by == SKILL_NAME => m,
            _ => {
                return Ok(Inspection {
                    status: LyrelSkillStatus {
                        target: target.clone(),
                        path,
                        state: LyrelSkillState::Foreign,
                        installed_version: None,
                        current_version: version,
                        modified_files: Vec::new(),
                        extra_files: Vec::new(),
                    },
                    manifest: None,
                    unmodified_managed_files: Vec::new(),
                    existing_modified_files: Vec::new(),
                    subdirs: Vec::new(),
                });
            }
        },
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            return Ok(Inspection {
                status: LyrelSkillStatus {
                    target: target.clone(),
                    path,
                    state: LyrelSkillState::Foreign,
                    installed_version: None,
                    current_version: version,
                    modified_files: Vec::new(),
                    extra_files: Vec::new(),
                },
                manifest: None,
                unmodified_managed_files: Vec::new(),
                existing_modified_files: Vec::new(),
                subdirs: Vec::new(),
            });
        }
        Err(err) => return Err(err),
    };

    // Walk all files and directories currently inside `path`.
    let mut disk_files = BTreeSet::new();
    let mut subdirs = Vec::new();
    let mut stack = vec![(path.clone(), String::new(), 0usize)];
    while let Some((dir, rel_dir, depth)) = stack.pop() {
        if depth > MAX_WALK_DEPTH {
            continue;
        }
        for entry in host.read_dir(&dir, None)? {
            let rel = if rel_dir.is_empty() {
                entry.name.clone()
            } else {
                format!("{rel_dir}/{}", entry.name)
            };
            if rel == MANIFEST_FILE {
                continue;
            }
            let entry_path = host.join(&dir, &entry.name);
            if entry.is_dir && !entry.is_symlink {
                subdirs.push(rel.clone());
                stack.push((entry_path, rel, depth + 1));
            } else {
                disk_files.insert(rel);
            }
        }
    }

    let mut unmodified_managed_files = Vec::new();
    let mut modified_files = Vec::new();
    let mut existing_modified_files = Vec::new();

    for (rel, expected_hash) in &manifest.files {
        if !disk_files.contains(rel) {
            modified_files.push(rel.clone());
            continue;
        }
        let file_path = join_rel(host, &path, rel);
        let bytes = host.read_file(&file_path, MAX_READ_BYTES)?;
        if sha256_hex(&bytes) == *expected_hash {
            unmodified_managed_files.push(rel.clone());
        } else {
            modified_files.push(rel.clone());
            existing_modified_files.push(rel.clone());
        }
    }

    let extra_files: Vec<String> = disk_files
        .iter()
        .filter(|rel| !manifest.files.contains_key(*rel))
        .cloned()
        .collect();

    let state = if !modified_files.is_empty() {
        LyrelSkillState::Modified
    } else if manifest.bundle_hash != bundle_hash() {
        LyrelSkillState::Outdated
    } else {
        LyrelSkillState::Installed
    };

    Ok(Inspection {
        status: LyrelSkillStatus {
            target: target.clone(),
            path,
            state,
            installed_version: Some(manifest.version.clone()),
            current_version: version,
            modified_files,
            extra_files,
        },
        manifest: Some(manifest),
        unmodified_managed_files,
        existing_modified_files,
        subdirs,
    })
}

/// Inspect the installation status of the embedded Lyrel skill at `target` on `host`.
pub fn status(
    host: &dyn Host,
    launch_commands: Option<&HashMap<String, String>>,
    target: &LyrelSkillTarget,
) -> io::Result<LyrelSkillStatus> {
    Ok(inspect(host, launch_commands, target)?.status)
}

/// Install or update the embedded Lyrel skill at `target` on `host`.
///
/// Idempotent: if already installed and up to date, performs no writes.
/// Protects foreign directories and (unless `options.force` is set) user-modified files.
pub fn setup(
    host: &dyn Host,
    launch_commands: Option<&HashMap<String, String>>,
    target: &LyrelSkillTarget,
    options: SetupOptions,
) -> io::Result<SetupOutcome> {
    let inspection = inspect(host, launch_commands, target)?;
    let path = inspection.status.path.clone();

    match inspection.status.state {
        LyrelSkillState::Foreign => {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                format!(
                    "refusing to overwrite foreign (non-Lyrel-managed) files at {}",
                    path.display()
                ),
            ));
        }
        LyrelSkillState::Modified if !options.force => {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                format!(
                    "refusing to overwrite user-modified files at {}: {} (pass --force to overwrite)",
                    path.display(),
                    inspection.status.modified_files.join(", ")
                ),
            ));
        }
        LyrelSkillState::Installed if !options.force => {
            return Ok(SetupOutcome {
                target: target.clone(),
                path,
                action: SetupAction::AlreadyUpToDate,
                files_written: Vec::new(),
                preserved_files: inspection.status.extra_files,
            });
        }
        _ => {}
    }

    let is_fresh = inspection.status.state == LyrelSkillState::NotInstalled;
    let planned_files: Vec<String> = EMBEDDED_FILES.iter().map(|f| f.path.to_string()).collect();

    if options.dry_run {
        return Ok(SetupOutcome {
            target: target.clone(),
            path,
            action: if is_fresh {
                SetupAction::WouldInstall
            } else {
                SetupAction::WouldUpdate
            },
            files_written: planned_files,
            preserved_files: inspection.status.extra_files,
        });
    }

    if let LyrelSkillTarget::Project(project_dir) = target {
        let meta = host.stat(project_dir).map_err(|err| {
            io::Error::new(
                err.kind(),
                format!(
                    "project directory {} is not accessible: {err}",
                    project_dir.display()
                ),
            )
        })?;
        if !meta.is_dir {
            return Err(io::Error::new(
                io::ErrorKind::NotADirectory,
                format!("{} is not a directory", project_dir.display()),
            ));
        }
    }

    // Remove any obsolete unmodified files from a previous manifest that are no longer in the bundle.
    if let Some(old_manifest) = &inspection.manifest {
        let current_set: BTreeSet<&str> = EMBEDDED_FILES.iter().map(|f| f.path).collect();
        for rel in &inspection.unmodified_managed_files {
            if !current_set.contains(rel.as_str()) && old_manifest.files.contains_key(rel) {
                let stale = join_rel(host, &path, rel);
                let _ = host.remove(&stale, false);
            }
        }
    }

    host.create_dir(&path, true)?;
    for file in EMBEDDED_FILES {
        let dest_file = join_rel(host, &path, file.path);
        if let Some(parent) = dest_file.parent()
            && parent != path
        {
            host.create_dir(parent, true)?;
        }
        host.write_file(&dest_file, file.content.as_bytes())?;
    }

    let manifest = SkillManifest::current();
    let manifest_bytes = serde_json::to_vec_pretty(&manifest)
        .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;
    host.write_file(&host.join(&path, MANIFEST_FILE), &manifest_bytes)?;

    Ok(SetupOutcome {
        target: target.clone(),
        path,
        action: if is_fresh {
            SetupAction::Installed
        } else {
            SetupAction::Updated
        },
        files_written: planned_files,
        preserved_files: inspection.status.extra_files,
    })
}

/// Remove the Lyrel-managed skill copy at `target` on `host`.
///
/// Idempotent when already absent. Refuses to touch foreign directories.
/// When user modifications or extra user files exist inside a Lyrel-managed copy,
/// removes only the unmodified Lyrel-managed files and manifest while preserving
/// user-modified and extra files.
pub fn remove(
    host: &dyn Host,
    launch_commands: Option<&HashMap<String, String>>,
    target: &LyrelSkillTarget,
    options: RemoveOptions,
) -> io::Result<RemoveOutcome> {
    let inspection = inspect(host, launch_commands, target)?;
    let path = inspection.status.path.clone();

    match inspection.status.state {
        LyrelSkillState::NotInstalled => {
            return Ok(RemoveOutcome {
                target: target.clone(),
                path,
                action: RemoveAction::AlreadyAbsent,
                removed_files: Vec::new(),
                preserved_files: Vec::new(),
            });
        }
        LyrelSkillState::Foreign => {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!(
                    "refusing to remove foreign (non-Lyrel-managed) files at {}",
                    path.display()
                ),
            ));
        }
        LyrelSkillState::Installed | LyrelSkillState::Outdated | LyrelSkillState::Modified => {}
    }

    let mut preserved_files = inspection.existing_modified_files;
    preserved_files.extend(inspection.status.extra_files);
    preserved_files.sort();

    let removed_files = inspection.unmodified_managed_files;
    let partial = !preserved_files.is_empty();

    if options.dry_run {
        return Ok(RemoveOutcome {
            target: target.clone(),
            path,
            action: if partial {
                RemoveAction::WouldRemoveManagedOnly
            } else {
                RemoveAction::WouldRemove
            },
            removed_files,
            preserved_files,
        });
    }

    for rel in &removed_files {
        let file_path = join_rel(host, &path, rel);
        host.remove(&file_path, false)?;
    }

    let manifest_path = host.join(&path, MANIFEST_FILE);
    host.remove(&manifest_path, false)?;

    // Clean up empty subdirectories deepest-first, then the skill directory itself.
    let mut subdirs = inspection.subdirs;
    subdirs.sort_by(|a, b| {
        b.matches('/')
            .count()
            .cmp(&a.matches('/').count())
            .then_with(|| b.cmp(a))
    });
    for rel_dir in subdirs {
        let dir_path = join_rel(host, &path, &rel_dir);
        let _ = host.remove(&dir_path, false);
    }
    let _ = host.remove(&path, false);

    Ok(RemoveOutcome {
        target: target.clone(),
        path,
        action: if partial {
            RemoveAction::RemovedManagedOnly
        } else {
            RemoveAction::Removed
        },
        removed_files,
        preserved_files,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::local::LocalHost;
    use std::sync::Arc;

    /// Wraps `LocalHost` while overriding `agent_environment()` so unit tests
    /// never mutate process-wide environment variables.
    struct IsolatedHost {
        inner: Arc<dyn Host>,
        env: BTreeMap<String, String>,
    }

    impl IsolatedHost {
        fn with_home(home: &Path) -> Self {
            let mut env = BTreeMap::new();
            let home_str = home.to_string_lossy().into_owned();
            env.insert("HOME".into(), home_str.clone());
            env.insert("USERPROFILE".into(), home_str);
            env.insert("LYREL_HOST_OS".into(), std::env::consts::OS.into());
            Self {
                inner: LocalHost::new(),
                env,
            }
        }
    }

    impl Host for IsolatedHost {
        fn id(&self) -> crate::host::HostId {
            self.inner.id()
        }
        fn is_connected(&self) -> bool {
            self.inner.is_connected()
        }
        fn separator(&self) -> char {
            self.inner.separator()
        }
        fn is_absolute(&self, p: &Path) -> bool {
            self.inner.is_absolute(p)
        }
        fn read_dir(&self, dir: &Path, root: Option<&Path>) -> io::Result<Vec<crate::host::Entry>> {
            self.inner.read_dir(dir, root)
        }
        fn stat(&self, p: &Path) -> io::Result<crate::host::Meta> {
            self.inner.stat(p)
        }
        fn read_file(&self, p: &Path, max_bytes: u64) -> io::Result<Vec<u8>> {
            self.inner.read_file(p, max_bytes)
        }
        fn write_file(&self, p: &Path, bytes: &[u8]) -> io::Result<crate::host::Meta> {
            self.inner.write_file(p, bytes)
        }
        fn create_dir(&self, p: &Path, recursive: bool) -> io::Result<()> {
            self.inner.create_dir(p, recursive)
        }
        fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
            self.inner.rename(from, to)
        }
        fn remove(&self, p: &Path, recursive: bool) -> io::Result<()> {
            self.inner.remove(p, recursive)
        }
        fn canonicalize(&self, p: &Path) -> io::Result<PathBuf> {
            self.inner.canonicalize(p)
        }
        fn agent_environment(&self) -> io::Result<BTreeMap<String, String>> {
            Ok(self.env.clone())
        }
        fn search(
            &self,
            roots: &[PathBuf],
            query: &str,
            limit: usize,
            max_dirs: usize,
            show_hidden: bool,
        ) -> io::Result<Vec<crate::host::SearchHit>> {
            self.inner
                .search(roots, query, limit, max_dirs, show_hidden)
        }
        fn search_content(
            &self,
            roots: &[PathBuf],
            query: &crate::host::ContentQuery,
            limits: &crate::host::ContentLimits,
        ) -> io::Result<crate::host::ContentResults> {
            self.inner.search_content(roots, query, limits)
        }
        fn create_file_new(&self, p: &Path) -> io::Result<()> {
            self.inner.create_file_new(p)
        }
        fn repo_root(&self, p: &Path) -> io::Result<Option<PathBuf>> {
            self.inner.repo_root(p)
        }
        fn git(&self, cwd: &Path, args: &[&str]) -> io::Result<crate::host::Output> {
            self.inner.git(cwd, args)
        }
        fn shells(&self) -> io::Result<crate::host::ShellInventory> {
            self.inner.shells()
        }
        fn watch(&self, dirs: &[PathBuf]) -> io::Result<crate::host::WatchSub> {
            self.inner.watch(dirs)
        }
    }

    #[test]
    fn embedded_bundle_includes_guide_and_references() {
        assert!(embedded_guide().contains("name: lyrel"));
        assert!(embedded_file("SKILL.md").is_some());
        assert!(embedded_file("references/commands.md").is_some());
        assert!(embedded_file("references/delegation.md").is_some());
        assert!(embedded_file("nonexistent.md").is_none());
        assert_eq!(bundle_hash().len(), 64);
    }

    #[test]
    fn resolves_default_shared_all_six_agents_and_project_paths() {
        let temp = tempfile::tempdir().unwrap();
        let host = IsolatedHost::with_home(temp.path());

        let shared = resolve_path(&host, None, &LyrelSkillTarget::Shared).unwrap();
        assert_eq!(
            shared,
            temp.path().join(".agents").join("skills").join("lyrel")
        );

        let project_root = temp.path().join("my-repo");
        let project = resolve_path(
            &host,
            None,
            &LyrelSkillTarget::Project(project_root.clone()),
        )
        .unwrap();
        assert_eq!(
            project,
            project_root.join(".agents").join("skills").join("lyrel")
        );

        let hermes_parts = if cfg!(windows) {
            vec!["AppData", "Local", "hermes", "skills", "lyrel"]
        } else {
            vec![".hermes", "skills", "lyrel"]
        };
        let expected_agents = [
            (HookAgent::OhMyPi, vec![".omp", "agent", "skills", "lyrel"]),
            (HookAgent::Kimi, vec![".kimi-code", "skills", "lyrel"]),
            (HookAgent::Pi, vec![".pi", "agent", "skills", "lyrel"]),
            (
                HookAgent::OpenCode,
                vec![".config", "opencode", "skills", "lyrel"],
            ),
            (HookAgent::Hermes, hermes_parts),
            (
                HookAgent::Antigravity,
                vec![".gemini", "config", "skills", "lyrel"],
            ),
        ];
        assert_eq!(expected_agents.len(), HookAgent::ALL.len());
        for (agent, parts) in expected_agents {
            let resolved = resolve_path(&host, None, &LyrelSkillTarget::Agent(agent)).unwrap();
            let expected = parts
                .iter()
                .fold(temp.path().to_path_buf(), |acc, p| acc.join(p));
            assert_eq!(resolved, expected, "path mismatch for {agent:?}");
        }
    }

    #[test]
    fn setup_status_remove_are_idempotent_and_support_dry_run() {
        let temp = tempfile::tempdir().unwrap();
        let host = IsolatedHost::with_home(temp.path());
        let target = LyrelSkillTarget::Shared;

        // Initially absent.
        let s0 = status(&host, None, &target).unwrap();
        assert_eq!(s0.state, LyrelSkillState::NotInstalled);

        // Dry-run install makes zero writes.
        let dry = setup(
            &host,
            None,
            &target,
            SetupOptions {
                dry_run: true,
                force: false,
            },
        )
        .unwrap();
        assert_eq!(dry.action, SetupAction::WouldInstall);
        assert!(!s0.path.exists());

        // Real install.
        let installed = setup(&host, None, &target, SetupOptions::default()).unwrap();
        assert_eq!(installed.action, SetupAction::Installed);
        assert!(installed.path.join("SKILL.md").is_file());
        assert!(installed.path.join("references/commands.md").is_file());
        assert!(installed.path.join("references/delegation.md").is_file());
        assert!(installed.path.join(MANIFEST_FILE).is_file());

        let s1 = status(&host, None, &target).unwrap();
        assert_eq!(s1.state, LyrelSkillState::Installed);
        assert_eq!(s1.installed_version.as_deref(), Some(current_version()));

        // Second setup is an idempotent no-op.
        let again = setup(&host, None, &target, SetupOptions::default()).unwrap();
        assert_eq!(again.action, SetupAction::AlreadyUpToDate);
        assert!(again.files_written.is_empty());

        // Dry-run remove makes zero deletes.
        let dry_rm = remove(&host, None, &target, RemoveOptions { dry_run: true }).unwrap();
        assert_eq!(dry_rm.action, RemoveAction::WouldRemove);
        assert!(installed.path.join("SKILL.md").is_file());

        // Real remove deletes everything cleanly.
        let removed = remove(&host, None, &target, RemoveOptions::default()).unwrap();
        assert_eq!(removed.action, RemoveAction::Removed);
        assert!(removed.preserved_files.is_empty());
        assert!(!installed.path.exists());

        // Second remove is an idempotent no-op.
        let rm_again = remove(&host, None, &target, RemoveOptions::default()).unwrap();
        assert_eq!(rm_again.action, RemoveAction::AlreadyAbsent);
    }

    #[test]
    fn protects_same_name_foreign_files_from_setup_and_remove() {
        let temp = tempfile::tempdir().unwrap();
        let host = IsolatedHost::with_home(temp.path());
        let target = LyrelSkillTarget::Shared;
        let foreign_dir = temp.path().join(".agents/skills/lyrel");
        std::fs::create_dir_all(&foreign_dir).unwrap();
        std::fs::write(foreign_dir.join("SKILL.md"), "# Third-party lyrel skill\n").unwrap();

        let st = status(&host, None, &target).unwrap();
        assert_eq!(st.state, LyrelSkillState::Foreign);

        let setup_err = setup(&host, None, &target, SetupOptions::default()).unwrap_err();
        assert_eq!(setup_err.kind(), io::ErrorKind::AlreadyExists);

        let remove_err = remove(&host, None, &target, RemoveOptions::default()).unwrap_err();
        assert_eq!(remove_err.kind(), io::ErrorKind::PermissionDenied);

        // Foreign file is completely untouched.
        assert_eq!(
            std::fs::read_to_string(foreign_dir.join("SKILL.md")).unwrap(),
            "# Third-party lyrel skill\n"
        );
    }

    #[test]
    fn separates_user_modifications_and_extra_files_on_remove() {
        let temp = tempfile::tempdir().unwrap();
        let host = IsolatedHost::with_home(temp.path());
        let target = LyrelSkillTarget::Shared;

        let installed = setup(&host, None, &target, SetupOptions::default()).unwrap();

        // User modifies SKILL.md and adds a custom note file.
        std::fs::write(installed.path.join("SKILL.md"), "# My custom guide\n").unwrap();
        std::fs::write(installed.path.join("my-notes.md"), "personal notes\n").unwrap();

        let st = status(&host, None, &target).unwrap();
        assert_eq!(st.state, LyrelSkillState::Modified);
        assert_eq!(st.modified_files, vec!["SKILL.md"]);
        assert_eq!(st.extra_files, vec!["my-notes.md"]);

        // Setup without --force refuses to overwrite user edit.
        assert!(setup(&host, None, &target, SetupOptions::default()).is_err());

        // Remove deletes ONLY unmodified managed files + manifest, preserving user files.
        let rm = remove(&host, None, &target, RemoveOptions::default()).unwrap();
        assert_eq!(rm.action, RemoveAction::RemovedManagedOnly);
        assert_eq!(
            rm.preserved_files,
            vec!["SKILL.md".to_string(), "my-notes.md".to_string()]
        );
        assert!(
            rm.removed_files
                .contains(&"references/commands.md".to_string())
        );
        assert!(
            rm.removed_files
                .contains(&"references/delegation.md".to_string())
        );

        assert!(!installed.path.join("references/commands.md").exists());
        assert!(!installed.path.join("references/delegation.md").exists());
        assert!(!installed.path.join(MANIFEST_FILE).exists());
        assert_eq!(
            std::fs::read_to_string(installed.path.join("SKILL.md")).unwrap(),
            "# My custom guide\n"
        );
        assert_eq!(
            std::fs::read_to_string(installed.path.join("my-notes.md")).unwrap(),
            "personal notes\n"
        );
    }

    #[test]
    fn uninstalling_selected_copy_preserves_other_copies() {
        let temp = tempfile::tempdir().unwrap();
        let host = IsolatedHost::with_home(temp.path());
        let shared = LyrelSkillTarget::Shared;
        let omp = LyrelSkillTarget::Agent(HookAgent::OhMyPi);

        let shared_out = setup(&host, None, &shared, SetupOptions::default()).unwrap();
        let omp_out = setup(&host, None, &omp, SetupOptions::default()).unwrap();
        assert_ne!(shared_out.path, omp_out.path);

        // Remove only the OMP copy.
        let rm = remove(&host, None, &omp, RemoveOptions::default()).unwrap();
        assert_eq!(rm.action, RemoveAction::Removed);
        assert!(!omp_out.path.exists());

        // Shared copy remains intact and Installed.
        assert_eq!(
            status(&host, None, &shared).unwrap().state,
            LyrelSkillState::Installed
        );
        assert!(shared_out.path.join("SKILL.md").is_file());
    }

    #[test]
    fn outdated_unmodified_copy_upgrades_cleanly() {
        let temp = tempfile::tempdir().unwrap();
        let host = IsolatedHost::with_home(temp.path());
        let target = LyrelSkillTarget::Shared;

        let installed = setup(&host, None, &target, SetupOptions::default()).unwrap();
        // Simulate an older version's manifest whose files match disk hashes.
        let manifest_path = installed.path.join(MANIFEST_FILE);
        let mut manifest: SkillManifest =
            serde_json::from_slice(&std::fs::read(&manifest_path).unwrap()).unwrap();
        manifest.version = "0.0.1".into();
        manifest.bundle_hash = "0".repeat(64);
        std::fs::write(
            &manifest_path,
            serde_json::to_vec_pretty(&manifest).unwrap(),
        )
        .unwrap();

        let st = status(&host, None, &target).unwrap();
        assert_eq!(st.state, LyrelSkillState::Outdated);
        assert_eq!(st.installed_version.as_deref(), Some("0.0.1"));

        let upgraded = setup(&host, None, &target, SetupOptions::default()).unwrap();
        assert_eq!(upgraded.action, SetupAction::Updated);
        assert_eq!(
            status(&host, None, &target).unwrap().state,
            LyrelSkillState::Installed
        );
    }
}
