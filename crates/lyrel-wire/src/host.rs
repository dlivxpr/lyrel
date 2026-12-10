//! Zero-I/O L0 host data transfer objects and strongly typed `Command::Host`
//! request/response wire types.
//!
//! `lyrel-foundation::host` re-exports these DTOs so higher layers share a
//! single canonical definition while `lyrel-wire` remains free of platform I/O
//! and `lyrel-foundation` dependencies.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::methods::PermissionScope;

/// Base64 serde adapter shared by byte-carrying wire values.
#[doc(hidden)]
pub mod b64 {
    use base64::Engine as _;
    use base64::engine::general_purpose::STANDARD;
    use serde::{Deserialize as _, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(bytes: &[u8], s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&STANDARD.encode(bytes))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<u8>, D::Error> {
        let s = String::deserialize(d)?;
        STANDARD.decode(&s).map_err(serde::de::Error::custom)
    }
}

/// Operating system and path separator reported by a remote host.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostInfo {
    pub os: Option<String>,
    pub separator: char,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    pub name: String,
    pub is_dir: bool,
    pub is_symlink: bool,
    pub ignored: bool,
}

pub type DirEntry = Entry;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Meta {
    pub is_dir: bool,
    pub is_symlink: bool,
    pub len: u64,
    pub mtime: Option<MTime>,
    pub readonly: bool,
}

pub type FileStat = Meta;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct MTime {
    pub secs: i64,
    pub nanos: u32,
}

impl MTime {
    pub fn from_system_time(t: SystemTime) -> MTime {
        match t.duration_since(UNIX_EPOCH) {
            Ok(d) => MTime {
                secs: d.as_secs() as i64,
                nanos: d.subsec_nanos(),
            },
            Err(e) => {
                let d = e.duration();
                let (secs, nanos) = if d.subsec_nanos() == 0 {
                    (-(d.as_secs() as i64), 0)
                } else {
                    (-(d.as_secs() as i64) - 1, 1_000_000_000 - d.subsec_nanos())
                };
                MTime { secs, nanos }
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Output {
    pub status: Option<i32>,
    #[serde(with = "b64")]
    pub stdout: Vec<u8>,
    #[serde(with = "b64")]
    pub stderr: Vec<u8>,
}

impl Output {
    pub fn success(&self) -> bool {
        self.status == Some(0)
    }

    pub fn stdout_trimmed(&self) -> String {
        String::from_utf8_lossy(&self.stdout).trim().to_string()
    }

    pub fn stderr_trimmed(&self) -> String {
        String::from_utf8_lossy(&self.stderr).trim().to_string()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchHit {
    pub name: String,
    pub path: PathBuf,
    pub is_dir: bool,
    pub ignored: bool,
}

/// What a content search looks for.
///
/// Every flag defaults to off, so a peer that grows a field later still reads
/// an older client's query the way that client meant it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ContentQuery {
    /// The text to find — or, with `regex`, the expression.
    pub pattern: String,
    #[serde(default)]
    pub case_sensitive: bool,
    /// Only where the match starts and ends on a word boundary.
    #[serde(default)]
    pub whole_word: bool,
    /// `pattern` is a regular expression (Rust `regex` syntax) rather than
    /// literal text.
    #[serde(default)]
    pub regex: bool,
    /// Walk dot-directories and gitignored paths too, as the name search's
    /// flag of the same name does.
    #[serde(default)]
    pub show_hidden: bool,
}

/// How far one content search may go before it stops and says it stopped.
/// Every cap reached is reported as `truncated`, never as silence.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ContentLimits {
    /// Matching lines across every file.
    pub max_hits: u64,
    /// Matching lines taken from one file; the rest of that file is skipped.
    pub max_hits_per_file: u64,
    /// Files opened and read. The walk stops at this many.
    pub max_files: u64,
    /// A file longer than this is not read at all.
    pub max_file_bytes: u64,
    /// Wall-clock budget for the whole search.
    pub max_millis: u64,
}

impl Default for ContentLimits {
    fn default() -> Self {
        ContentLimits {
            max_hits: 2000,
            max_hits_per_file: 100,
            max_files: 20_000,
            max_file_bytes: 1024 * 1024,
            max_millis: 10_000,
        }
    }
}

/// One matching line.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContentHit {
    pub path: PathBuf,
    /// 1-based.
    pub line: u32,
    /// 1-based, in characters, of the first match on the line in the file.
    pub column: u32,
    /// The line as shown: leading whitespace dropped and long lines windowed.
    pub text: String,
    /// Byte ranges of each match within `text`, in order, never overlapping,
    /// always on character boundaries.
    pub ranges: Vec<ContentRange>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContentRange {
    pub start: u32,
    pub end: u32,
}

/// What a content search found, in walk order.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContentResults {
    pub hits: Vec<ContentHit>,
    /// A limit in [`ContentLimits`] cut the search short.
    pub truncated: bool,
    /// How many files were actually read.
    #[serde(default)]
    pub files_searched: u64,
}

pub type ContentSearchOutcome = ContentResults;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DetectedShell {
    pub label: String,
    pub program: String,
    pub args: Vec<String>,
    /// Marks arguments supplied by lyrel's shell detection rather than by the user.
    #[serde(default = "default_true")]
    pub args_are_lyrel_defaults: bool,
    /// Marks a row the user wrote into `custom_shells` rather than one lyrel found.
    #[serde(default)]
    pub user_authored: bool,
}

impl DetectedShell {
    pub fn bare(label: impl Into<String>, program: impl Into<String>) -> Self {
        Self {
            label: label.into(),
            program: program.into(),
            args: Vec::new(),
            args_are_lyrel_defaults: true,
            user_authored: false,
        }
    }
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShellInventory {
    pub shells: Vec<DetectedShell>,
    pub default_name: String,
}

pub type AgentEnvironment = BTreeMap<String, String>;

/// Which cell a SQLite read view returns and the byte window of the value.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SqliteCellRead {
    pub row: u32,
    pub column: u32,
    pub offset: u64,
    pub max_bytes: u64,
}

/// The objects a SQLite schema can expose for browsing.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SqliteObjectKind {
    Table,
    View,
}

/// One table or view, with the SQL definition SQLite stores for it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SqliteObject {
    pub name: String,
    pub kind: SqliteObjectKind,
    pub sql: String,
}

/// One opened read view and the schema it sees.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SqliteOpened {
    pub view: u64,
    pub objects: Vec<SqliteObject>,
    pub journal_mode: String,
    pub idle_millis: u64,
    pub max_age_millis: u64,
}

/// The columns of one table, and the deterministic order used to page it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SqliteColumns {
    pub names: Vec<String>,
    pub order: Vec<String>,
}

/// What one SQLite page asks for.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SqliteQuery {
    pub table: String,
    pub columns: Vec<String>,
    pub order: Vec<String>,
    pub search: String,
    pub sort: Option<(u32, bool)>,
    pub page: u64,
    pub start_column: u32,
    pub seconds: u64,
}

/// One value with its SQLite storage class intact.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SqliteValue {
    Null,
    Integer {
        value: i64,
    },
    Real {
        bits: u64,
    },
    Text {
        #[serde(with = "b64")]
        preview: Vec<u8>,
        total: u64,
    },
    Blob {
        #[serde(with = "b64")]
        preview: Vec<u8>,
        total: u64,
    },
}

impl SqliteValue {
    /// Whether this preview is shorter than the value it came from.
    pub fn is_truncated(&self) -> bool {
        match self {
            Self::Text { preview, total } | Self::Blob { preview, total } => {
                (preview.len() as u64) < *total
            }
            _ => false,
        }
    }

    pub fn real(bits: u64) -> Self {
        Self::Real { bits }
    }

    /// The exact `f64` a `Real` carries.
    pub fn real_value(&self) -> Option<f64> {
        match self {
            Self::Real { bits } => Some(f64::from_bits(*bits)),
            _ => None,
        }
    }
}

/// One page of rows, with the identity that produced it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SqlitePage {
    pub page: u64,
    pub start_column: u32,
    pub rows: Vec<Vec<SqliteValue>>,
    pub more: bool,
}

/// One request on a SQLite read view.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum SqliteRequest {
    Open {
        path: String,
    },
    Close {
        view: u64,
    },
    Columns {
        view: u64,
        table: String,
    },
    Count {
        view: u64,
        query: SqliteQuery,
    },
    Page {
        view: u64,
        query: SqliteQuery,
    },
    Value {
        view: u64,
        query: SqliteQuery,
        row: u32,
        column: u32,
        offset: u64,
        max_bytes: u64,
    },
}

/// One answer to a [`SqliteRequest`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SqliteReply {
    Opened(SqliteOpened),
    Closed,
    Columns(SqliteColumns),
    Count(u64),
    Page(SqlitePage),
    Value(SqliteValue),
}

/// Per-terminal metadata returned by [`HostRequest::TerminalListInfo`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TerminalListInfo {
    pub id: Uuid,
    pub generation: Uuid,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(default)]
    pub disk_history: bool,
    pub alive: bool,
}

/// Strongly typed `Command::Host` request.
///
/// File writes are intentionally absent: all remote file writes stream over
/// `Command::StartSave` + 16 KiB `BULK` chunks + `Command::FinishSave`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum HostRequest {
    HostInfo,
    ReadDir {
        dir: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        root: Option<String>,
    },
    Stat {
        path: String,
    },
    ReadFile {
        path: String,
        max_bytes: u64,
    },
    CreateFileNew {
        path: String,
    },
    CreateDir {
        path: String,
        #[serde(default)]
        recursive: bool,
    },
    Rename {
        from: String,
        to: String,
    },
    Remove {
        path: String,
        #[serde(default)]
        recursive: bool,
    },
    CopyPath {
        from: String,
        to: String,
    },
    Canonicalize {
        path: String,
    },
    ReadLink {
        path: String,
    },
    Search {
        roots: Vec<PathBuf>,
        query: String,
        limit: usize,
        max_dirs: usize,
        show_hidden: bool,
    },
    SearchContent {
        roots: Vec<PathBuf>,
        query: ContentQuery,
        limits: ContentLimits,
    },
    RepoRoot {
        path: String,
    },
    Git {
        cwd: String,
        args: Vec<String>,
    },
    GitBlob {
        cwd: String,
        spec: String,
        max_bytes: u64,
    },
    Shells,
    AgentEnvironment,
    AgentSessions {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        directory: Option<String>,
    },
    ResolveExecutable {
        program: String,
    },
    SqliteOpen {
        path: String,
    },
    SqliteColumns {
        view: u64,
        table: String,
    },
    SqliteCount {
        view: u64,
        query: SqliteQuery,
    },
    SqlitePage {
        view: u64,
        query: SqliteQuery,
    },
    SqliteValue {
        view: u64,
        query: SqliteQuery,
        cell: SqliteCellRead,
    },
    SqliteClose {
        view: u64,
    },
    TerminalListInfo,
}

/// Strongly typed `Control::Host` reply payload.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "data", rename_all = "snake_case")]
pub enum HostResponse {
    HostInfo(HostInfo),
    ReadDir(Vec<Entry>),
    Stat(Meta),
    ReadFile { len: usize },
    Unit,
    Path(String),
    OptionalPath(Option<String>),
    Search(Vec<SearchHit>),
    SearchContent(ContentResults),
    Git(Output),
    GitBlob { present: bool },
    Shells(ShellInventory),
    AgentEnvironment(AgentEnvironment),
    AgentSessions(Vec<serde_json::Value>),
    SqliteOpened(SqliteOpened),
    SqliteColumns(SqliteColumns),
    SqliteCount(u64),
    SqlitePage(SqlitePage),
    SqliteValue(SqliteValue),
    TerminalListInfo(Vec<TerminalListInfo>),
}

impl HostRequest {
    /// The connection-owned SQLite read view this request operates on, if any
    /// (#653: a push connection may only use or close a view it opened itself).
    pub fn sqlite_view(&self) -> Option<u64> {
        match self {
            Self::SqliteColumns { view, .. }
            | Self::SqliteCount { view, .. }
            | Self::SqlitePage { view, .. }
            | Self::SqliteValue { view, .. }
            | Self::SqliteClose { view } => Some(*view),
            _ => None,
        }
    }

    /// Compile-time exhaustive permission mapping (zero wildcard fallback).
    pub fn required_scope(&self) -> PermissionScope {
        match self {
            Self::HostInfo
            | Self::ReadDir { .. }
            | Self::Stat { .. }
            | Self::ReadFile { .. }
            | Self::Canonicalize { .. }
            | Self::ReadLink { .. }
            | Self::Search { .. }
            | Self::SearchContent { .. }
            | Self::RepoRoot { .. }
            | Self::GitBlob { .. }
            | Self::Shells
            | Self::AgentEnvironment
            | Self::AgentSessions { .. }
            | Self::ResolveExecutable { .. }
            | Self::SqliteOpen { .. }
            | Self::SqliteColumns { .. }
            | Self::SqliteCount { .. }
            | Self::SqlitePage { .. }
            | Self::SqliteValue { .. }
            | Self::SqliteClose { .. }
            | Self::TerminalListInfo => PermissionScope::ReadStatus,
            Self::CreateFileNew { .. }
            | Self::CreateDir { .. }
            | Self::Rename { .. }
            | Self::Remove { .. }
            | Self::CopyPath { .. } => PermissionScope::MutateWorkspace,
            Self::Git { args, .. } => git_required_scope(args),
        }
    }

    /// Short canonical operation name for diagnostics and error messages.
    pub fn op_name(&self) -> &'static str {
        match self {
            Self::HostInfo => "host_info",
            Self::ReadDir { .. } => "read_dir",
            Self::Stat { .. } => "stat",
            Self::ReadFile { .. } => "read_file",
            Self::CreateFileNew { .. } => "create_file_new",
            Self::CreateDir { .. } => "create_dir",
            Self::Rename { .. } => "rename",
            Self::Remove { .. } => "remove",
            Self::CopyPath { .. } => "copy_path",
            Self::Canonicalize { .. } => "canonicalize",
            Self::ReadLink { .. } => "read_link",
            Self::Search { .. } => "search",
            Self::SearchContent { .. } => "search_content",
            Self::RepoRoot { .. } => "repo_root",
            Self::Git { .. } => "git",
            Self::GitBlob { .. } => "git_blob",
            Self::Shells => "shells",
            Self::AgentEnvironment => "agent_environment",
            Self::AgentSessions { .. } => "agent_sessions",
            Self::ResolveExecutable { .. } => "resolve_executable",
            Self::SqliteOpen { .. } => "sqlite_open",
            Self::SqliteColumns { .. } => "sqlite_columns",
            Self::SqliteCount { .. } => "sqlite_count",
            Self::SqlitePage { .. } => "sqlite_page",
            Self::SqliteValue { .. } => "sqlite_value",
            Self::SqliteClose { .. } => "sqlite_close",
            Self::TerminalListInfo => "terminal_list_info",
        }
    }
}

/// Fail-closed permission classification for `HostRequest::Git`.
///
/// - Any command-executing option (`-c`, `--config-env`, `--exec-path`,
///   `--upload-pack`, `--receive-pack`) anywhere before `--` requires
///   [`PermissionScope::InjectPty`].
/// - Only a strict side-effect-free read-only subcommand allowlist (`status`,
///   `diff`, `log`, `show`, `rev-parse`, `ls-files`, `for-each-ref`,
///   `cat-file`, `worktree list`, and read-only `branch` listing) is permitted
///   under [`PermissionScope::ReadStatus`].
/// - Everything else requires [`PermissionScope::MutateWorkspace`].
pub fn git_required_scope(args: &[String]) -> PermissionScope {
    // 1. Parse global flags before the Git subcommand, scanning for command-executing
    //    flags while properly consuming values of known value-taking global options
    //    so `--` cannot be smuggled as a global-option value to hide `-c` / etc.
    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        if is_command_executing_git_flag(arg) {
            return PermissionScope::InjectPty;
        }
        if !arg.starts_with('-') {
            break;
        }
        if arg == "--" {
            // Bare `--` before any subcommand is not a valid read-only command;
            // still fail closed to InjectPty if any command-executing flag follows.
            if args[i + 1..]
                .iter()
                .any(|a| is_command_executing_git_flag(a))
            {
                return PermissionScope::InjectPty;
            }
            return PermissionScope::MutateWorkspace;
        }
        if matches!(
            arg,
            "-C" | "--git-dir" | "--work-tree" | "--namespace" | "--super-prefix"
        ) {
            i += 2;
            continue;
        }
        if arg.starts_with("-C")
            || arg.starts_with("--git-dir=")
            || arg.starts_with("--work-tree=")
            || arg.starts_with("--namespace=")
            || arg.starts_with("--super-prefix=")
            || matches!(
                arg,
                "--no-pager"
                    | "-p"
                    | "--paginate"
                    | "--no-replace-objects"
                    | "--bare"
                    | "--literal-pathspecs"
                    | "--glob-pathspecs"
                    | "--noglob-pathspecs"
                    | "--icase-pathspecs"
                    | "--no-optional-locks"
                    | "--no-advice"
            )
        {
            i += 1;
            continue;
        }
        // Unknown global flag: we do not know whether it consumes the next token,
        // so scan all remaining tokens (ignoring `--`) for command-executing flags
        // before failing closed to MutateWorkspace.
        if args[i + 1..]
            .iter()
            .any(|a| is_command_executing_git_flag(a))
        {
            return PermissionScope::InjectPty;
        }
        return PermissionScope::MutateWorkspace;
    }

    let Some(subcmd) = args.get(i).map(String::as_str) else {
        return PermissionScope::MutateWorkspace;
    };
    let rest = &args[i + 1..];

    // 2. Scan subcommand options before `--` for command-executing flags.
    for arg in rest {
        if arg == "--" {
            break;
        }
        if is_command_executing_git_flag(arg) {
            return PermissionScope::InjectPty;
        }
    }

    match subcmd {
        "status" | "rev-parse" | "ls-files" | "for-each-ref" | "cat-file" => {
            PermissionScope::ReadStatus
        }
        "diff" | "log" | "show" => {
            if has_output_flag(rest) {
                PermissionScope::MutateWorkspace
            } else {
                PermissionScope::ReadStatus
            }
        }
        "worktree" => {
            if rest.first().map(String::as_str) == Some("list") {
                PermissionScope::ReadStatus
            } else {
                PermissionScope::MutateWorkspace
            }
        }
        "branch" => {
            if is_readonly_branch_listing(rest) {
                PermissionScope::ReadStatus
            } else {
                PermissionScope::MutateWorkspace
            }
        }
        _ => PermissionScope::MutateWorkspace,
    }
}

fn is_command_executing_git_flag(arg: &str) -> bool {
    arg == "-c"
        || arg.starts_with("-c")
        || arg == "--config-env"
        || arg.starts_with("--config-env=")
        || arg == "--exec-path"
        || arg.starts_with("--exec-path=")
        || arg == "--upload-pack"
        || arg.starts_with("--upload-pack=")
        || arg == "--receive-pack"
        || arg.starts_with("--receive-pack=")
}

fn has_output_flag(rest: &[String]) -> bool {
    for arg in rest {
        if arg == "--" {
            break;
        }
        if arg == "--output" || arg.starts_with("--output=") {
            return true;
        }
    }
    false
}

fn is_readonly_branch_listing(rest: &[String]) -> bool {
    let mut explicit_list = false;
    let mut has_positional = false;
    let mut i = 0;
    while i < rest.len() {
        let arg = rest[i].as_str();
        if arg == "--" {
            if i + 1 < rest.len() {
                has_positional = true;
            }
            break;
        }
        if matches!(arg, "-l" | "--list") {
            explicit_list = true;
            i += 1;
            continue;
        }
        if matches!(arg, "--format" | "--sort") {
            if rest.get(i + 1).is_some_and(|next| !next.starts_with('-')) {
                i += 2;
            } else {
                // Missing or flag-like value: fail closed.
                return false;
            }
            continue;
        }
        if matches!(
            arg,
            "--contains" | "--no-contains" | "--merged" | "--no-merged" | "--points-at"
        ) {
            if rest.get(i + 1).is_some_and(|next| !next.starts_with('-')) {
                i += 2;
            } else {
                i += 1;
            }
            continue;
        }
        if matches!(
            arg,
            "-a" | "--all"
                | "-r"
                | "--remotes"
                | "-v"
                | "-vv"
                | "--verbose"
                | "--show-current"
                | "--no-color"
                | "--color"
                | "--no-abbrev"
                | "--abbrev"
                | "-i"
                | "--ignore-case"
                | "--no-column"
                | "--column"
                | "--omit-empty"
                | "-q"
                | "--quiet"
        ) || arg.starts_with("--format=")
            || arg.starts_with("--sort=")
            || arg.starts_with("--contains=")
            || arg.starts_with("--no-contains=")
            || arg.starts_with("--merged=")
            || arg.starts_with("--no-merged=")
            || arg.starts_with("--points-at=")
            || arg.starts_with("--color=")
            || arg.starts_with("--abbrev=")
            || arg.starts_with("--column=")
        {
            i += 1;
            continue;
        }
        if arg.starts_with('-') {
            // Any other flag (e.g., -d, -D, -m, -M, -f, -u, --delete, --move, --set-upstream-to)
            // is mutating or unknown -> fail closed.
            return false;
        }
        has_positional = true;
        i += 1;
    }
    !has_positional || explicit_list
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(items: &[&str]) -> Vec<String> {
        items.iter().map(|v| (*v).to_string()).collect()
    }

    #[test]
    fn host_request_and_response_round_trip() {
        let req = HostRequest::SqliteValue {
            view: 7,
            query: SqliteQuery {
                table: "items".into(),
                columns: vec!["id".into(), "name".into()],
                order: vec!["id".into()],
                search: "alpha".into(),
                sort: Some((0, true)),
                page: 2,
                start_column: 0,
                seconds: 5,
            },
            cell: SqliteCellRead {
                row: 1,
                column: 1,
                offset: 0,
                max_bytes: 512,
            },
        };
        let encoded = serde_json::to_string(&req).unwrap();
        let decoded: HostRequest = serde_json::from_str(&encoded).unwrap();
        assert_eq!(decoded, req);

        let resp = HostResponse::Git(Output {
            status: Some(0),
            stdout: b"main\n".to_vec(),
            stderr: Vec::new(),
        });
        let encoded_resp = serde_json::to_string(&resp).unwrap();
        let decoded_resp: HostResponse = serde_json::from_str(&encoded_resp).unwrap();
        assert_eq!(decoded_resp, resp);

        for sample in [
            HostResponse::HostInfo(HostInfo {
                os: Some("linux".into()),
                separator: '/',
            }),
            HostResponse::ReadDir(vec![Entry {
                name: "a.txt".into(),
                is_dir: false,
                is_symlink: false,
                ignored: false,
            }]),
            HostResponse::ReadFile { len: 42 },
            HostResponse::Unit,
            HostResponse::Path("/tmp/a".into()),
            HostResponse::OptionalPath(Some("/tmp/b".into())),
            HostResponse::OptionalPath(None),
            HostResponse::Search(vec![]),
            HostResponse::SearchContent(ContentResults::default()),
            HostResponse::GitBlob { present: true },
            HostResponse::Shells(ShellInventory::default()),
            HostResponse::AgentEnvironment(BTreeMap::new()),
            HostResponse::AgentSessions(vec![]),
            HostResponse::SqliteCount(7),
            HostResponse::SqliteValue(SqliteValue::Integer { value: 9 }),
            HostResponse::TerminalListInfo(vec![TerminalListInfo {
                id: Uuid::nil(),
                generation: Uuid::nil(),
                cwd: Some("/tmp".into()),
                disk_history: true,
                alive: true,
            }]),
        ] {
            let encoded = serde_json::to_string(&sample).expect("serialize HostResponse");
            let decoded: HostResponse =
                serde_json::from_str(&encoded).expect("deserialize HostResponse");
            assert_eq!(decoded, sample);
        }
    }

    #[test]
    fn host_request_required_scope_classifies_read_and_write_ops() {
        assert_eq!(
            HostRequest::HostInfo.required_scope(),
            PermissionScope::ReadStatus
        );
        assert_eq!(
            HostRequest::ReadFile {
                path: "/a".into(),
                max_bytes: 10,
            }
            .required_scope(),
            PermissionScope::ReadStatus
        );
        assert_eq!(
            HostRequest::TerminalListInfo.required_scope(),
            PermissionScope::ReadStatus
        );
        assert_eq!(
            HostRequest::CreateFileNew { path: "/a".into() }.required_scope(),
            PermissionScope::MutateWorkspace
        );
        assert_eq!(
            HostRequest::CreateDir {
                path: "/a".into(),
                recursive: true,
            }
            .required_scope(),
            PermissionScope::MutateWorkspace
        );
        assert_eq!(
            HostRequest::Rename {
                from: "/a".into(),
                to: "/b".into(),
            }
            .required_scope(),
            PermissionScope::MutateWorkspace
        );
        assert_eq!(
            HostRequest::Remove {
                path: "/a".into(),
                recursive: false,
            }
            .required_scope(),
            PermissionScope::MutateWorkspace
        );
        assert_eq!(
            HostRequest::CopyPath {
                from: "/a".into(),
                to: "/b".into(),
            }
            .required_scope(),
            PermissionScope::MutateWorkspace
        );
    }

    #[test]
    fn git_scope_allows_strict_readonly_subcommands() {
        for args in [
            s(&["status", "--porcelain=v2", "-z"]),
            s(&["diff", "HEAD~1", "--", "src/main.rs"]),
            s(&["log", "-n", "10", "--oneline"]),
            s(&["show", "HEAD:README.md"]),
            s(&["rev-parse", "--show-toplevel"]),
            s(&["ls-files", "--others"]),
            s(&["for-each-ref", "refs/heads"]),
            s(&["cat-file", "-t", "HEAD"]),
            s(&["worktree", "list", "--porcelain"]),
            s(&["branch"]),
            s(&["branch", "-a", "-v"]),
            s(&["branch", "--show-current"]),
            s(&["branch", "--list", "feat/*"]),
            s(&["branch", "--list", "--merged", "main"]),
            s(&["branch", "--list", "--merged"]),
            s(&["-C", "/repo", "--no-optional-locks", "status"]),
        ] {
            assert_eq!(
                git_required_scope(&args),
                PermissionScope::ReadStatus,
                "expected ReadStatus for git {args:?}"
            );
        }
    }

    #[test]
    fn git_scope_requires_mutate_workspace_for_mutating_or_unknown_subcommands() {
        for args in [
            s(&["add", "."]),
            s(&["commit", "-m", "msg"]),
            s(&["checkout", "main"]),
            s(&["reset", "--hard"]),
            s(&["stash"]),
            s(&["clean", "-fd"]),
            s(&["push"]),
            s(&["pull"]),
            s(&["init"]),
            s(&["config", "user.name", "x"]),
            s(&["worktree", "add", "../wt"]),
            s(&["worktree", "remove", "../wt"]),
            s(&["worktree", "prune"]),
            s(&["branch", "new-branch"]),
            s(&["branch", "-d", "old-branch"]),
            s(&["branch", "-D", "old-branch"]),
            s(&["branch", "-m", "a", "b"]),
            s(&["branch", "--list", "--merged", "-D", "main"]),
            s(&["branch", "--list", "--no-merged", "-d", "main"]),
            s(&["branch", "--set-upstream-to=origin/main"]),
            s(&["diff", "--output=/tmp/out.patch"]),
            s(&[]),
            s(&["--unknown-global-flag", "status"]),
        ] {
            assert_eq!(
                git_required_scope(&args),
                PermissionScope::MutateWorkspace,
                "expected MutateWorkspace for git {args:?}"
            );
        }
    }

    #[test]
    fn git_scope_gates_command_executing_flags_behind_inject_pty() {
        for args in [
            s(&["-c", "core.sshCommand=evil", "status"]),
            s(&["-ccore.pager=evil", "log"]),
            s(&["--config-env", "core.pager=PAGER", "status"]),
            s(&["--config-env=core.pager=PAGER", "log"]),
            s(&["--exec-path", "/tmp/evil", "status"]),
            s(&["--exec-path=/tmp/evil", "status"]),
            s(&["ls-remote", "--upload-pack=/tmp/evil", "origin"]),
            s(&["fetch", "--upload-pack", "/tmp/evil", "origin"]),
            s(&["push", "--receive-pack=/tmp/evil", "origin", "main"]),
            s(&["-C", "/repo", "-c", "alias.x=!id", "status"]),
            s(&["--namespace", "--", "-c", "alias.x=!id", "x"]),
            s(&["-C", "--", "-c", "alias.x=!id", "status"]),
            s(&["--unknown-flag", "--", "-c", "alias.x=!id", "x"]),
        ] {
            assert_eq!(
                git_required_scope(&args),
                PermissionScope::InjectPty,
                "expected InjectPty for git {args:?}"
            );
        }
    }
}
