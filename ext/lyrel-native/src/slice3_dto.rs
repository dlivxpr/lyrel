//! Typed DTOs, pure JSON parsers, Forge manifest exposure, and desktop native path guards
//! for Slice 3 (Explorer/FS, Git/Checkout, Diff, and multi-**Forge**).
//!
//! All types and parsers are `wasm32`-clean with zero panics.

use lyrel_protocol::forge_manifest::{FORGE_DEFINITIONS, ForgeDefinition};
use nsh_core::prelude::*;
use serde_json::Value;

use crate::diff_assembler::{
    DiffEntryDto, DiffFileBodyDto, DiffHighlightRunDto, DiffHunkDto, DiffLineDto, DiffSnapshotDto,
};
#[cfg(any(target_arch = "wasm32", target_os = "ios", target_os = "android", test))]
use crate::error::feature_unavailable_error;

/// Companion CLI sign-in recipe exposed from `lyrel-protocol::forge_manifest`.
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct ForgeSignInRecipeDto {
    /// Executable name (`gh`, `glab`, or `tea`).
    pub cli: String,
    /// Login subcommand arguments.
    pub login_args: Vec<String>,
    /// Self-hosted hostname/URL flag.
    pub host_flag: String,
    /// Human-readable command hint.
    pub command_hint: String,
}

/// Static **Forge** brand definition exposed from `lyrel-protocol::forge_manifest`.
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct ForgeDefinitionDto {
    /// Canonical brand ID (`github`, `gitlab`, `gitea`, `forgejo`, `codeberg`).
    pub id: String,
    /// Human-facing display name.
    pub display_name: String,
    /// Adapter family (`github`, `gitlab`, or `gitea`).
    pub adapter_family: String,
    /// Short **Change request** abbreviation (`PR` or `MR`).
    pub change_request_abbrev: String,
    /// Full lowercase **Change request** noun (`pull request` or `merge request`).
    pub change_request_noun: String,
    /// Prefix before **Change request** numbers (`#` or `!`).
    pub change_request_number_prefix: String,
    /// Prefix before issue numbers (`#`).
    pub issue_number_prefix: String,
    /// Icon identifier for client icon registries.
    pub icon_kind: String,
    /// Companion CLI sign-in recipe.
    pub sign_in: ForgeSignInRecipeDto,
    /// Known cloud hostnames safe for default communication.
    pub cloud_hosts: Vec<String>,
}

/// Converts the static `FORGE_DEFINITIONS` manifest into typed DTOs.
pub fn all_forge_definitions() -> Vec<ForgeDefinitionDto> {
    FORGE_DEFINITIONS.iter().map(convert_forge_def).collect()
}

fn convert_forge_def(def: &ForgeDefinition) -> ForgeDefinitionDto {
    ForgeDefinitionDto {
        id: def.id.to_owned(),
        display_name: def.display_name.to_owned(),
        adapter_family: def.adapter_family.to_owned(),
        change_request_abbrev: def.change_request_abbrev.to_owned(),
        change_request_noun: def.change_request_noun.to_owned(),
        change_request_number_prefix: def.change_request_number_prefix.to_owned(),
        issue_number_prefix: def.issue_number_prefix.to_owned(),
        icon_kind: def.icon_kind.to_owned(),
        sign_in: ForgeSignInRecipeDto {
            cli: def.sign_in.cli.to_owned(),
            login_args: def
                .sign_in
                .login_args
                .iter()
                .map(|s| (*s).to_owned())
                .collect(),
            host_flag: def.sign_in.host_flag.to_owned(),
            command_hint: def.sign_in.command_hint.to_owned(),
        },
        cloud_hosts: def.cloud_hosts.iter().map(|s| (*s).to_owned()).collect(),
    }
}

/// One directory entry returned by `file_explorer_request` in `"list"` mode.
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct FsEntryDto {
    /// Entry basename.
    pub name: String,
    /// Repo-relative normalized path.
    pub path: String,
    /// `"file"` or `"directory"`.
    pub kind: String,
    /// Byte length (`0` for directories).
    pub size: u64,
    /// Last modification timestamp string.
    pub modified_at: String,
}

/// Directory listing returned by `HostApi.fileExplorerList`.
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct FsListResultDto {
    /// Root working directory.
    pub cwd: String,
    /// Listed repo-relative directory path (`""` for root).
    pub path: String,
    /// Sorted entries (directories first, then files).
    pub entries: Vec<FsEntryDto>,
}

/// File contents & metadata returned by `HostApi.fileExplorerRead`.
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct FsFileReadResultDto {
    /// Root working directory.
    pub cwd: String,
    /// Repo-relative file path.
    pub path: String,
    /// `true` when `ifRevision` matched the file on disk.
    pub not_modified: bool,
    /// `true` for binary files.
    pub is_binary: bool,
    /// `"utf-8"`, `"base64"`, or `"binary"`.
    pub content_encoding: String,
    /// File text or base64 payload (omitted when `notModified` or unaccepted binary).
    pub content: Option<String>,
    /// Content revision hash token for optimistic concurrency.
    pub revision: String,
    /// Last modification timestamp string for optimistic concurrency.
    pub modified_at: String,
    /// Byte length of the file.
    pub size: u64,
    /// Detected MIME type.
    pub mime_type: String,
}

/// Outcome returned by `HostApi.fsFileWrite`.
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct FsFileWriteResultDto {
    /// Root working directory.
    pub cwd: String,
    /// Written repo-relative path.
    pub path: String,
    /// New revision hash token.
    pub revision: String,
    /// New modification timestamp string.
    pub modified_at: String,
    /// New byte length.
    pub size: u64,
}

/// Outcome returned by `HostApi.fsFileSubscribe` (reports whether multiplexed).
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct FsFileSubscribeResultDto {
    /// Daemon-assigned subscription ID.
    pub subscription_id: String,
    /// Normalized repo-relative path.
    pub path: String,
    /// Initial revision token, when the file exists.
    pub revision: Option<String>,
    /// Initial modification timestamp, when the file exists.
    pub modified_at: Option<String>,
    /// `true` when an existing `(serverId, cwd, path)` subscription was reused.
    pub reused: bool,
}

/// Short-lived opaque HTTP download token returned by `HostApi.fileDownloadToken`.
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct FileDownloadTokenDto {
    /// One-shot opaque download token.
    pub token: String,
    /// Relative daemon HTTP download URL (`/api/files/download?token=...`).
    pub url: String,
}

/// Completed upload descriptor returned by `HostApi.fileUpload`.
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct FileUploadResultDto {
    /// Server-assigned upload identifier.
    pub upload_id: String,
    /// Validated filename (`<= 255` UTF-8 bytes).
    pub file_name: String,
    /// Declared MIME type.
    pub mime_type: String,
    /// Persisted byte count.
    pub size: u64,
    /// Stored path under `$LYREL_HOME/uploads`.
    pub stored_path: String,
}

/// Outcome returned by `HostApi.diffSubscribe` (reports multiplexing reuse).
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct DiffSubscribeResultDto {
    /// Server-assigned subscription ID.
    pub subscription_id: String,
    /// Multiplexed binary slot byte (`0x40`–`0x42`).
    pub slot: u32,
    /// Initial revision number.
    pub revision: u64,
    /// Daemon compare aggregation key.
    pub compare_key: String,
    /// Base commit SHA.
    pub base_sha: String,
    /// Head commit SHA.
    pub head_sha: String,
    /// Merge-base commit SHA.
    pub merge_base_sha: String,
    /// `true` when diff exceeded total size ceiling.
    pub diff_too_large: bool,
    /// Paths omitted from body streaming.
    pub omitted: Vec<String>,
    /// Total changed entry count.
    pub entry_count: u32,
    /// `true` when an existing `(serverId, cwd, compare)` subscription was reused.
    pub reused: bool,
}

/// Input options for `HostApi.diffSubscribe`.
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct DiffSubscribeInputDto {
    /// Repository working directory.
    pub cwd: String,
    /// Base ref or sentinel (`"HEAD"`, `"INDEX"`, commit SHA, branch name).
    pub base: String,
    /// Head ref or sentinel (`"WORKTREE"`, `"INDEX"`, `"HEAD"`, commit SHA).
    pub head: String,
    /// Optional merge-base override.
    pub merge_base: Option<String>,
    /// Optional whitespace-ignoring flag.
    pub ignore_whitespace: Option<bool>,
    /// Optional syntax highlighting flag (defaults to `true`).
    pub highlight: Option<bool>,
    /// Consumer identity (typically `workspaceId`) for `(serverId, cwd)` refcount multiplexing.
    pub consumer_id: Option<String>,
}

/// Input options for `HostApi.fsFileWrite`.
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct FsFileWriteInputDto {
    /// Root working directory.
    pub cwd: String,
    /// Target repo-relative file path.
    pub path: String,
    /// File contents (`utf-8` string or `base64` string).
    pub content: String,
    /// Optional content encoding (`"utf-8"` or `"base64"`).
    pub content_encoding: Option<String>,
    /// Expected previous `modifiedAt` timestamp for optimistic locking.
    pub expected_modified_at: String,
    /// Optional expected previous content `revision` hash for optimistic locking.
    pub expected_revision: Option<String>,
}

/// Input options for `HostApi.createWorktreeFromForgeCheckout`.
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct CreateWorktreeFromForgeInputDto {
    /// Main repository root directory path.
    pub repo_root: String,
    /// **Change request** number (PR or MR).
    pub number: u64,
    /// Optional owning project ID.
    pub project_id: Option<String>,
    /// Optional preferred Git remote name.
    pub remote: Option<String>,
    /// Optional fetch remote override.
    pub fetch_remote: Option<String>,
    /// `"branch_off"` (default) or `"check_out"`.
    pub branch_action: Option<String>,
    /// Optional explicit new branch name.
    pub branch_name: Option<String>,
    /// Optional custom workspace title.
    pub title: Option<String>,
}

// ── Pure JSON Parsers ────────────────────────────────────────────────────────

fn payload_of(resp: &Value) -> &Value {
    resp.get("payload").unwrap_or(resp)
}

fn req_str(v: &Value, key: &str) -> String {
    v.get(key).and_then(Value::as_str).unwrap_or("").to_owned()
}

fn opt_str(v: &Value, key: &str) -> Option<String> {
    v.get(key).and_then(Value::as_str).map(ToOwned::to_owned)
}

fn opt_str_vec(v: &Value, key: &str) -> Vec<String> {
    v.get(key)
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(ToOwned::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

/// Parses `file_explorer_response` (`mode: "list"`).
pub fn parse_fs_list(resp: &Value) -> FsListResultDto {
    let p = payload_of(resp);
    let entries = p
        .get("entries")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .map(|e| FsEntryDto {
                    name: req_str(e, "name"),
                    path: req_str(e, "path"),
                    kind: req_str(e, "kind"),
                    size: e.get("size").and_then(Value::as_u64).unwrap_or(0),
                    modified_at: req_str(e, "modifiedAt"),
                })
                .collect()
        })
        .unwrap_or_default();
    FsListResultDto {
        cwd: req_str(p, "cwd"),
        path: req_str(p, "path"),
        entries,
    }
}

/// Parses `file_explorer_response` (`mode: "file"`).
pub fn parse_fs_file_read(resp: &Value) -> FsFileReadResultDto {
    let p = payload_of(resp);
    FsFileReadResultDto {
        cwd: req_str(p, "cwd"),
        path: req_str(p, "path"),
        not_modified: p
            .get("notModified")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        is_binary: p.get("isBinary").and_then(Value::as_bool).unwrap_or(false),
        content_encoding: opt_str(p, "contentEncoding").unwrap_or_else(|| "utf-8".to_owned()),
        content: opt_str(p, "content"),
        revision: req_str(p, "revision"),
        modified_at: req_str(p, "modifiedAt"),
        size: p.get("size").and_then(Value::as_u64).unwrap_or(0),
        mime_type: opt_str(p, "mimeType").unwrap_or_else(|| "application/octet-stream".to_owned()),
    }
}

/// Parses `fs.file.write.response`.
pub fn parse_fs_file_write(resp: &Value) -> FsFileWriteResultDto {
    let p = payload_of(resp);
    FsFileWriteResultDto {
        cwd: req_str(p, "cwd"),
        path: req_str(p, "path"),
        revision: req_str(p, "revision"),
        modified_at: req_str(p, "modifiedAt"),
        size: p.get("size").and_then(Value::as_u64).unwrap_or(0),
    }
}

/// Parses `fs.file.subscribe.response`.
pub fn parse_fs_file_subscribe(resp: &Value, reused: bool) -> FsFileSubscribeResultDto {
    let p = payload_of(resp);
    let version = p.get("version");
    FsFileSubscribeResultDto {
        subscription_id: req_str(p, "subscriptionId"),
        path: req_str(p, "path"),
        revision: version.and_then(|v| opt_str(v, "revision")),
        modified_at: version.and_then(|v| opt_str(v, "modifiedAt")),
        reused,
    }
}

/// Parses `file_download_token_response`.
pub fn parse_download_token(resp: &Value) -> FileDownloadTokenDto {
    let p = payload_of(resp);
    FileDownloadTokenDto {
        token: req_str(p, "token"),
        url: req_str(p, "url"),
    }
}

/// Parses `file.upload.response` emitted after streaming `0x10`–`0x12`.
pub fn parse_file_upload_result(resp: &Value) -> FileUploadResultDto {
    let p = payload_of(resp);
    FileUploadResultDto {
        upload_id: req_str(p, "uploadId"),
        file_name: req_str(p, "fileName"),
        mime_type: req_str(p, "mimeType"),
        size: p.get("size").and_then(Value::as_u64).unwrap_or(0),
        stored_path: req_str(p, "storedPath"),
    }
}

/// Parses `diff.subscribe.response`.
pub fn parse_diff_subscribe_result(resp: &Value, reused: bool) -> DiffSubscribeResultDto {
    let p = payload_of(resp);
    DiffSubscribeResultDto {
        subscription_id: req_str(p, "subscriptionId"),
        slot: p.get("slot").and_then(Value::as_u64).unwrap_or(0).min(255) as u32,
        revision: p.get("revision").and_then(Value::as_u64).unwrap_or(0),
        compare_key: req_str(p, "compareKey"),
        base_sha: req_str(p, "baseSha"),
        head_sha: req_str(p, "headSha"),
        merge_base_sha: req_str(p, "mergeBaseSha"),
        diff_too_large: p
            .get("diffTooLarge")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        omitted: opt_str_vec(p, "omitted"),
        entry_count: p
            .get("entryCount")
            .and_then(Value::as_u64)
            .unwrap_or(0)
            .min(u32::MAX as u64) as u32,
        reused,
    }
}

/// Parses `checkout.diff.get.response` into the same [`DiffSnapshotDto`] used by binary streams.
pub fn parse_checkout_diff_snapshot(resp: &Value) -> DiffSnapshotDto {
    let p = payload_of(resp);
    let entries = p
        .get("entries")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .map(|e| DiffEntryDto {
                    path: req_str(e, "path"),
                    old_path: opt_str(e, "oldPath"),
                    change: opt_str(e, "change").unwrap_or_else(|| "modified".to_owned()),
                    content: opt_str(e, "content").unwrap_or_else(|| "text".to_owned()),
                    additions: e
                        .get("additions")
                        .and_then(Value::as_u64)
                        .unwrap_or(0)
                        .min(u32::MAX as u64) as u32,
                    deletions: e
                        .get("deletions")
                        .and_then(Value::as_u64)
                        .unwrap_or(0)
                        .min(u32::MAX as u64) as u32,
                    body: e.get("body").and_then(Value::as_bool).unwrap_or(false),
                })
                .collect()
        })
        .unwrap_or_default();

    let files = p
        .get("files")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .map(|f| {
                    let hunks = f
                        .get("hunks")
                        .and_then(Value::as_array)
                        .map(|hs| {
                            hs.iter()
                                .map(|h| {
                                    let lines = h
                                        .get("lines")
                                        .and_then(Value::as_array)
                                        .map(|ls| {
                                            ls.iter()
                                                .map(|l| {
                                                    let runs = l
                                                        .get("runs")
                                                        .and_then(Value::as_array)
                                                        .map(|rs| {
                                                            rs.iter()
                                                                .map(|r| {
                                                                    let code = r
                                                                        .get("style")
                                                                        .and_then(Value::as_u64)
                                                                        .unwrap_or(0)
                                                                        .min(255)
                                                                        as u8;
                                                                    let style = lyrel_protocol::binary::diff::DiffHighlightStyle::from_wire_lossy(code);
                                                                    DiffHighlightRunDto {
                                                                        style: crate::diff_assembler::highlight_style_str(style).to_owned(),
                                                                        style_code: style as u32,
                                                                        length: r
                                                                            .get("length")
                                                                            .and_then(Value::as_u64)
                                                                            .unwrap_or(0)
                                                                            .min(u32::MAX as u64) as u32,
                                                                    }
                                                                })
                                                                .collect()
                                                        })
                                                        .unwrap_or_default();
                                                    DiffLineDto {
                                                        kind: opt_str(l, "kind").unwrap_or_else(|| "context".to_owned()),
                                                        content: req_str(l, "content"),
                                                        runs,
                                                    }
                                                })
                                                .collect()
                                        })
                                        .unwrap_or_default();
                                    DiffHunkDto {
                                        old_start: h.get("oldStart").and_then(Value::as_u64).unwrap_or(0).min(u32::MAX as u64) as u32,
                                        old_count: h.get("oldCount").and_then(Value::as_u64).unwrap_or(0).min(u32::MAX as u64) as u32,
                                        new_start: h.get("newStart").and_then(Value::as_u64).unwrap_or(0).min(u32::MAX as u64) as u32,
                                        new_count: h.get("newCount").and_then(Value::as_u64).unwrap_or(0).min(u32::MAX as u64) as u32,
                                        lines,
                                    }
                                })
                                .collect()
                        })
                        .unwrap_or_default();
                    DiffFileBodyDto {
                        path: req_str(f, "path"),
                        hunks,
                    }
                })
                .collect()
        })
        .unwrap_or_default();

    let (error_code, error_message) = match p.get("error").filter(|v| v.is_object()) {
        Some(err) => (opt_str(err, "code"), opt_str(err, "message")),
        None => (None, None),
    };

    DiffSnapshotDto {
        slot: 0,
        revision: p.get("revision").and_then(Value::as_u64).unwrap_or(0),
        base_revision: 0,
        base_sha: req_str(p, "baseSha"),
        head_sha: req_str(p, "headSha"),
        merge_base_sha: req_str(p, "mergeBaseSha"),
        entries,
        files,
        diff_too_large: p
            .get("diffTooLarge")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        omitted: opt_str_vec(p, "omitted"),
        error_code,
        error_message,
    }
}

/// Checks whether desktop native path actions (`openPath`, `revealPath`) are supported.
#[cfg(any(target_arch = "wasm32", target_os = "ios", target_os = "android", test))]
pub fn check_native_path_ops_supported(feature: &str, supported: bool) -> Result<(), String> {
    if supported {
        Ok(())
    } else {
        Err(feature_unavailable_error(
            feature,
            "native OS path operations are unavailable on this platform",
        ))
    }
}

/// Validates a single normalized path string's segments against traversal and banned secret names.
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
fn validate_path_segments(path_str: &str) -> Result<(), String> {
    use crate::error::coded_error;

    const BANNED_SECRET_NAMES: &[&str] = &[
        "local-credential",
        "daemon-keypair.json",
        "hub-relationship",
        "hub-credentials.json",
        "hosts.json",
        "terminal-worker",
        "keys",
        "auth",
        "secrets",
    ];

    let normalized = path_str.replace('\\', "/");
    for seg in normalized.split('/') {
        if seg == ".." {
            return Err(coded_error(
                "path_forbidden",
                "refusing forbidden path segment for native path action",
                false,
            ));
        }
        let lower = seg.to_ascii_lowercase();
        let stripped = lower.trim_start_matches('.');
        if stripped.starts_with("client-keypair.json")
            || stripped.starts_with("daemon-keypair.json")
            || BANNED_SECRET_NAMES.contains(&stripped)
        {
            return Err(coded_error(
                "path_forbidden",
                "refusing forbidden secret path for native path action",
                false,
            ));
        }
    }
    Ok(())
}

/// Strips Windows verbatim path prefixes (`\\?\` / `\\?\UNC\`) for OS shell openers.
#[cfg(target_os = "windows")]
fn strip_windows_verbatim_prefix(path: std::path::PathBuf) -> std::path::PathBuf {
    let raw = path.to_string_lossy();
    if let Some(rest) = raw.strip_prefix(r"\\?\UNC\") {
        std::path::PathBuf::from(format!(r"\\{rest}"))
    } else if let Some(rest) = raw.strip_prefix(r"\\?\") {
        std::path::PathBuf::from(rest)
    } else {
        path
    }
}

/// Validates and rejects sensitive `$LYREL_HOME` / `client-keypair.json*` paths (including
/// leading-dot variants, banned secret dirs/files, and symlink/reparse targets) for OS openers.
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
fn validate_desktop_path(path: &str) -> Result<std::path::PathBuf, String> {
    use crate::error::{CODE_INVALID_ARGUMENT, coded_error};

    let trimmed = path.trim();
    if trimmed.is_empty() {
        return Err(coded_error(
            CODE_INVALID_ARGUMENT,
            "path must not be empty",
            false,
        ));
    }
    validate_path_segments(trimmed)?;

    let pb = std::path::PathBuf::from(trimmed);
    // Inspect symlink target even when dangling so symlinks pointing to secrets are explicitly blocked.
    if let Ok(link_target) = std::fs::read_link(&pb) {
        let joined = if link_target.is_absolute() {
            link_target
        } else if let Some(parent) = pb.parent() {
            parent.join(link_target)
        } else {
            link_target
        };
        validate_path_segments(&joined.to_string_lossy())?;
    }

    let canon = match std::fs::canonicalize(&pb) {
        Ok(resolved) => resolved,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Err(coded_error(
                CODE_INVALID_ARGUMENT,
                format!("path does not exist: {trimmed}"),
                false,
            ));
        }
        Err(err) => {
            return Err(coded_error(
                CODE_INVALID_ARGUMENT,
                format!("failed to resolve path: {err}"),
                false,
            ));
        }
    };
    validate_path_segments(&canon.to_string_lossy())?;
    if !canon.exists() {
        return Err(coded_error(
            CODE_INVALID_ARGUMENT,
            format!("path does not exist: {trimmed}"),
            false,
        ));
    }

    #[cfg(target_os = "windows")]
    let final_path = strip_windows_verbatim_prefix(canon);
    #[cfg(not(target_os = "windows"))]
    let final_path = canon;

    Ok(final_path)
}

/// Opens a file/directory with the host OS default handler on desktop platforms.
/// Returns `ERR_FEATURE_UNAVAILABLE_ON_PLATFORM` on Web / iOS / Android.
pub fn open_native_path(path: &str) -> Result<bool, String> {
    #[cfg(any(target_arch = "wasm32", target_os = "ios", target_os = "android"))]
    {
        let _ = path;
        check_native_path_ops_supported("HostApi.openPath", false)?;
        Ok(false)
    }
    #[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
    {
        let target = validate_desktop_path(path)?;
        #[cfg(target_os = "windows")]
        let status = std::process::Command::new("explorer.exe")
            .arg(&target)
            .spawn()
            .map(|_| true)
            .map_err(|err| format!("failed to open path: {err}"));
        #[cfg(target_os = "macos")]
        let status = std::process::Command::new("open")
            .arg(&target)
            .spawn()
            .map(|_| true)
            .map_err(|err| format!("failed to open path: {err}"));
        #[cfg(target_os = "linux")]
        let status = std::process::Command::new("xdg-open")
            .arg(&target)
            .spawn()
            .map(|_| true)
            .map_err(|err| format!("failed to open path: {err}"));
        status
    }
}

/// Reveals a file/directory in the host OS file manager on desktop platforms.
/// Returns `ERR_FEATURE_UNAVAILABLE_ON_PLATFORM` on Web / iOS / Android.
pub fn reveal_native_path(path: &str) -> Result<bool, String> {
    #[cfg(any(target_arch = "wasm32", target_os = "ios", target_os = "android"))]
    {
        let _ = path;
        check_native_path_ops_supported("HostApi.revealPath", false)?;
        Ok(false)
    }
    #[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
    {
        let target = validate_desktop_path(path)?;
        #[cfg(target_os = "windows")]
        let status = std::process::Command::new("explorer.exe")
            .arg(format!("/select,{}", target.display()))
            .spawn()
            .map(|_| true)
            .map_err(|err| format!("failed to reveal path: {err}"));
        #[cfg(target_os = "macos")]
        let status = std::process::Command::new("open")
            .arg("-R")
            .arg(&target)
            .spawn()
            .map(|_| true)
            .map_err(|err| format!("failed to reveal path: {err}"));
        #[cfg(target_os = "linux")]
        let status = {
            let parent = target.parent().unwrap_or(&target);
            std::process::Command::new("xdg-open")
                .arg(parent)
                .spawn()
                .map(|_| true)
                .map_err(|err| format!("failed to reveal path: {err}"))
        };
        status
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::CODE_FEATURE_UNAVAILABLE_ON_PLATFORM;

    #[test]
    fn exposes_all_five_forge_definitions_with_correct_terminology() {
        let defs = all_forge_definitions();
        assert_eq!(defs.len(), 5);
        let github = defs.iter().find(|d| d.id == "github").expect("github");
        assert_eq!(github.change_request_abbrev, "PR");
        assert_eq!(github.change_request_number_prefix, "#");
        let gitlab = defs.iter().find(|d| d.id == "gitlab").expect("gitlab");
        assert_eq!(gitlab.change_request_abbrev, "MR");
        assert_eq!(gitlab.change_request_number_prefix, "!");
        let codeberg = defs.iter().find(|d| d.id == "codeberg").expect("codeberg");
        assert_eq!(codeberg.adapter_family, "gitea");
    }

    #[test]
    fn unavailable_platform_returns_stable_error_code() {
        let err = check_native_path_ops_supported("HostApi.revealPath", false)
            .expect_err("must return unavailable error");
        assert!(err.starts_with(CODE_FEATURE_UNAVAILABLE_ON_PLATFORM));
    }

    #[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
    #[test]
    fn desktop_path_guard_rejects_traversal_and_keypair() {
        assert!(validate_desktop_path("../secret").is_err());
        assert!(validate_desktop_path("/tmp/client-keypair.json").is_err());
        assert!(validate_desktop_path("/tmp/client-keypair.json.bak").is_err());
        assert!(validate_desktop_path("/tmp/.client-keypair.json").is_err());
        assert!(validate_desktop_path("/tmp/.client-keypair.json.bak").is_err());
        assert!(validate_desktop_path("/tmp/..client-keypair.json").is_err());
        for banned in [
            "/tmp/local-credential",
            "/tmp/daemon-keypair.json",
            "/tmp/.daemon-keypair.json",
            "/tmp/daemon-keypair.json.bak",
            "/tmp/hub-relationship",
            "/tmp/hub-credentials.json",
            "/tmp/hosts.json",
            "/tmp/terminal-worker",
            "/tmp/keys/id_ed25519",
            "/tmp/auth/token",
            "/tmp/secrets/api.env",
        ] {
            let err = validate_desktop_path(banned)
                .expect_err(&format!("expected banned path rejected: {banned}"));
            assert!(
                err.contains("path_forbidden"),
                "expected path_forbidden for {banned}, got {err}"
            );
        }
    }

    #[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
    #[test]
    fn desktop_path_guard_rejects_symlink_escape_to_secret() {
        let base =
            std::env::temp_dir().join(format!("lyrel_slice3_symlink_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let secret_dir = base.join("secrets");
        let ws_dir = base.join("ws");
        std::fs::create_dir_all(&secret_dir).expect("create secret dir");
        std::fs::create_dir_all(&ws_dir).expect("create ws dir");
        let secret_file = secret_dir.join("token.txt");
        std::fs::write(&secret_file, "top-secret").expect("write secret file");
        let link_path = ws_dir.join("innocent.txt");

        #[cfg(unix)]
        let created = std::os::unix::fs::symlink(&secret_file, &link_path).is_ok();
        #[cfg(windows)]
        let created = std::os::windows::fs::symlink_file(&secret_file, &link_path).is_ok();

        if created {
            let err = validate_desktop_path(&link_path.to_string_lossy())
                .expect_err("symlink pointing to secret must be rejected");
            assert!(
                err.contains("path_forbidden"),
                "expected path_forbidden for symlink escape, got {err}"
            );
        }
        let _ = std::fs::remove_dir_all(&base);
    }
}
