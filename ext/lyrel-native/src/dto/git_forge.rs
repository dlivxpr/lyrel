//! Typed DTOs, pure JSON parsers, and static **Forge** manifest exposure for Git checkout, diff, and multi-**Forge**.

use lyrel_protocol::forge_manifest::{FORGE_DEFINITIONS, ForgeDefinition};
use nsh_core::prelude::*;
use serde_json::Value;

use crate::diff_assembler::{
    DiffEntryDto, DiffFileBodyDto, DiffHighlightRunDto, DiffHunkDto, DiffLineDto, DiffSnapshotDto,
};
use crate::dto::{opt_str, opt_str_vec as opt_str_vec_inner, payload_of, req_str_lossy as req_str};

fn opt_str_vec(v: &Value, key: &str) -> Vec<String> {
    opt_str_vec_inner(v, key).unwrap_or_default()
}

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

/// Real-time `checkout_status_update` event forwarded by `HostRuntime.onCheckoutStatusUpdate`.
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct CheckoutStatusUpdateEventDto {
    /// Host identifier that emitted the event.
    pub host_id: String,
    /// Workspace identifier whose checkout status changed.
    pub workspace_id: String,
    /// Working directory path.
    pub cwd: String,
    /// Monotonic git runtime revision counter.
    pub revision: u64,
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

/// Parses `checkout_status_update` notification payload.
pub fn parse_checkout_status_update_event(
    host_id: &str,
    payload: &Value,
) -> Option<CheckoutStatusUpdateEventDto> {
    let p = payload_of(payload);
    let workspace_id = opt_str(p, "workspaceId").unwrap_or_default();
    let cwd = opt_str(p, "cwd").unwrap_or_default();
    if workspace_id.is_empty() && cwd.is_empty() {
        return None;
    }
    Some(CheckoutStatusUpdateEventDto {
        host_id: host_id.to_owned(),
        workspace_id,
        cwd,
        revision: p.get("revision").and_then(Value::as_u64).unwrap_or(0),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
