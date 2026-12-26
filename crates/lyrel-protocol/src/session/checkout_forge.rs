//! Checkout, Diff, Git & Forge Session RPC domain (`37` inbound / `37` outbound).
//!
//! Includes `diff.unsubscribe.request` and `unsubscribe_checkout_diff_request`, which
//! intentionally have no paired response messages on the wire.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::validation::WireDecodeError;

/// Exact Paseo `v0.22.4` inbound wire tags owned by [`CheckoutForgeInbound`].
pub const INBOUND_TAGS: &[&str] = &[
    "diff.subscribe.request",
    "diff.unsubscribe.request",
    "checkout_status_request",
    "checkout.diff.get.request",
    "subscribe_checkout_diff_request",
    "unsubscribe_checkout_diff_request",
    "checkout_commit_request",
    "checkout_merge_request",
    "checkout_merge_from_base_request",
    "checkout_pull_request",
    "checkout_push_request",
    "checkout.refresh.request",
    "checkout.discard_changes.request",
    "checkout_pr_create_request",
    "checkout_pr_merge_request",
    "checkout.forge.set_auto_merge.request",
    "checkout.github.set_auto_merge.request",
    "checkout.commits.list.request",
    "checkout.worktrees.list.request",
    "checkout.commits.file_diff.request",
    "checkout.forge.get_check_details.request",
    "checkout.github.get_check_details.request",
    "checkout_pr_status_request",
    "pull_request_timeline_request",
    "checkout_switch_branch_request",
    "checkout.rename_branch.request",
    "stash_save_request",
    "stash_pop_request",
    "stash_list_request",
    "validate_branch_request",
    "branch_suggestions_request",
    "forge.search.request",
    "github_search_request",
    "directory_suggestions_request",
    "paseo_worktree_list_request",
    "paseo_worktree_archive_request",
    "create_paseo_worktree_request",
];

/// Exact Paseo `v0.22.4` outbound wire tags owned by [`CheckoutForgeOutbound`].
pub const OUTBOUND_TAGS: &[&str] = &[
    "diff.subscribe.response",
    "checkout_status_response",
    "checkout_status_update",
    "checkout.diff.get.response",
    "subscribe_checkout_diff_response",
    "checkout_diff_update",
    "checkout_commit_response",
    "checkout_merge_response",
    "checkout_merge_from_base_response",
    "checkout_pull_response",
    "checkout_push_response",
    "checkout.refresh.response",
    "checkout.discard_changes.response",
    "checkout_pr_create_response",
    "checkout_pr_merge_response",
    "checkout.forge.set_auto_merge.response",
    "checkout.github.set_auto_merge.response",
    "checkout.commits.list.response",
    "checkout.worktrees.list.response",
    "checkout.commits.file_diff.response",
    "checkout.forge.get_check_details.response",
    "checkout.github.get_check_details.response",
    "checkout_pr_status_response",
    "pull_request_timeline_response",
    "checkout_switch_branch_response",
    "checkout.rename_branch.response",
    "stash_save_response",
    "stash_pop_response",
    "stash_list_response",
    "validate_branch_response",
    "branch_suggestions_response",
    "forge.search.response",
    "github_search_response",
    "directory_suggestions_response",
    "paseo_worktree_list_response",
    "paseo_worktree_archive_response",
    "create_paseo_worktree_response",
];

/// Request payload for `diff.subscribe.request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiffSubscribeRequest {
    /// Correlating request identifier.
    pub request_id: String,
    /// Repository working directory.
    pub cwd: String,
    /// Base git ref or SHA.
    pub base: String,
    /// Head git ref or SHA.
    pub head: String,
    /// Optional merge-base override.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub merge_base: Option<String>,
    /// Optional whitespace-ignoring toggle.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ignore_whitespace: Option<bool>,
    /// Optional syntax highlighting toggle.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub highlight: Option<bool>,
}

/// Fire-and-forget request carrying only `subscriptionId` (no response frame).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubscriptionIdOnly {
    /// Active subscription identifier to tear down.
    pub subscription_id: String,
}

/// Request payload scoped to `cwd` and `requestId`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckoutCwdRequest {
    /// Repository working directory.
    pub cwd: String,
    /// Correlating request identifier.
    pub request_id: String,
}

/// Request payload carrying `cwd`, `compare`, and `requestId`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckoutDiffRequest {
    /// Repository working directory.
    pub cwd: String,
    /// Compare target object.
    pub compare: Value,
    /// Correlating request identifier.
    pub request_id: String,
    /// Optional client-supplied subscription identifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subscription_id: Option<String>,
}

/// Request payload for `checkout_commit_request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckoutCommitRequest {
    /// Repository working directory.
    pub cwd: String,
    /// Optional commit message.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    /// Optional stage-all flag.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub add_all: Option<bool>,
    /// Correlating request identifier.
    pub request_id: String,
}

/// Request payload for `checkout.discard_changes.request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckoutDiscardChangesRequest {
    /// Repository working directory.
    pub cwd: String,
    /// Paths to discard.
    pub paths: Vec<String>,
    /// Correlating request identifier.
    pub request_id: String,
}

/// Request payload for `checkout_switch_branch_request` / `checkout.rename_branch.request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckoutBranchRequest {
    /// Repository working directory.
    pub cwd: String,
    /// Target or new branch name.
    pub branch: String,
    /// Correlating request identifier.
    pub request_id: String,
}

/// Open request payload capturing required `requestId` plus remaining properties.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GenericCheckoutRequest {
    /// Correlating request identifier.
    pub request_id: String,
    /// Remaining request properties preserved losslessly.
    #[serde(flatten)]
    pub extra: std::collections::BTreeMap<String, Value>,
}

/// Inbound Session RPC variants for the `CheckoutForge` domain (`37` variants).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "type")]
pub enum CheckoutForgeInbound {
    /// `diff.subscribe.request`
    #[serde(rename = "diff.subscribe.request")]
    DiffSubscribeRequest(DiffSubscribeRequest),
    /// `diff.unsubscribe.request` (no response frame)
    #[serde(rename = "diff.unsubscribe.request")]
    DiffUnsubscribeRequest(SubscriptionIdOnly),
    /// `checkout_status_request`
    #[serde(rename = "checkout_status_request")]
    CheckoutStatusRequest(CheckoutCwdRequest),
    /// `checkout.diff.get.request`
    #[serde(rename = "checkout.diff.get.request")]
    CheckoutDiffGetRequest(CheckoutDiffRequest),
    /// `subscribe_checkout_diff_request`
    #[serde(rename = "subscribe_checkout_diff_request")]
    SubscribeCheckoutDiffRequest(CheckoutDiffRequest),
    /// `unsubscribe_checkout_diff_request` (no response frame)
    #[serde(rename = "unsubscribe_checkout_diff_request")]
    UnsubscribeCheckoutDiffRequest(SubscriptionIdOnly),
    /// `checkout_commit_request`
    #[serde(rename = "checkout_commit_request")]
    CheckoutCommitRequest(CheckoutCommitRequest),
    /// `checkout_merge_request`
    #[serde(rename = "checkout_merge_request")]
    CheckoutMergeRequest(GenericCheckoutRequest),
    /// `checkout_merge_from_base_request`
    #[serde(rename = "checkout_merge_from_base_request")]
    CheckoutMergeFromBaseRequest(GenericCheckoutRequest),
    /// `checkout_pull_request`
    #[serde(rename = "checkout_pull_request")]
    CheckoutPullRequest(CheckoutCwdRequest),
    /// `checkout_push_request`
    #[serde(rename = "checkout_push_request")]
    CheckoutPushRequest(CheckoutCwdRequest),
    /// `checkout.refresh.request`
    #[serde(rename = "checkout.refresh.request")]
    CheckoutRefreshRequest(CheckoutCwdRequest),
    /// `checkout.discard_changes.request`
    #[serde(rename = "checkout.discard_changes.request")]
    CheckoutDiscardChangesRequest(CheckoutDiscardChangesRequest),
    /// `checkout_pr_create_request`
    #[serde(rename = "checkout_pr_create_request")]
    CheckoutPrCreateRequest(GenericCheckoutRequest),
    /// `checkout_pr_merge_request`
    #[serde(rename = "checkout_pr_merge_request")]
    CheckoutPrMergeRequest(GenericCheckoutRequest),
    /// `checkout.forge.set_auto_merge.request`
    // COMPAT(checkoutForgeSetAutoMerge): added in v0.20.x, remove after 2027-01-17.
    #[serde(rename = "checkout.forge.set_auto_merge.request")]
    CheckoutForgeSetAutoMergeRequest(GenericCheckoutRequest),
    /// `checkout.github.set_auto_merge.request`
    // COMPAT(checkoutGithubSetAutoMerge): remove after 2027-01-17.
    #[serde(rename = "checkout.github.set_auto_merge.request")]
    CheckoutGithubSetAutoMergeRequest(GenericCheckoutRequest),
    /// `checkout.commits.list.request`
    #[serde(rename = "checkout.commits.list.request")]
    CheckoutCommitsListRequest(CheckoutCwdRequest),
    /// `checkout.worktrees.list.request`
    #[serde(rename = "checkout.worktrees.list.request")]
    CheckoutWorktreesListRequest(CheckoutCwdRequest),
    /// `checkout.commits.file_diff.request`
    #[serde(rename = "checkout.commits.file_diff.request")]
    CheckoutCommitFileDiffRequest(GenericCheckoutRequest),
    /// `checkout.forge.get_check_details.request`
    // COMPAT(forgeCheckDetails): remove after 2027-01-17.
    #[serde(rename = "checkout.forge.get_check_details.request")]
    CheckoutForgeGetCheckDetailsRequest(GenericCheckoutRequest),
    /// `checkout.github.get_check_details.request`
    // COMPAT(githubCheckDetails): remove after 2027-01-17.
    #[serde(rename = "checkout.github.get_check_details.request")]
    CheckoutGithubGetCheckDetailsRequest(GenericCheckoutRequest),
    /// `checkout_pr_status_request`
    #[serde(rename = "checkout_pr_status_request")]
    CheckoutPrStatusRequest(CheckoutCwdRequest),
    /// `pull_request_timeline_request`
    #[serde(rename = "pull_request_timeline_request")]
    PullRequestTimelineRequest(GenericCheckoutRequest),
    /// `checkout_switch_branch_request`
    #[serde(rename = "checkout_switch_branch_request")]
    CheckoutSwitchBranchRequest(CheckoutBranchRequest),
    /// `checkout.rename_branch.request`
    #[serde(rename = "checkout.rename_branch.request")]
    CheckoutRenameBranchRequest(CheckoutBranchRequest),
    /// `stash_save_request`
    #[serde(rename = "stash_save_request")]
    StashSaveRequest(GenericCheckoutRequest),
    /// `stash_pop_request`
    #[serde(rename = "stash_pop_request")]
    StashPopRequest(GenericCheckoutRequest),
    /// `stash_list_request`
    #[serde(rename = "stash_list_request")]
    StashListRequest(GenericCheckoutRequest),
    /// `validate_branch_request`
    #[serde(rename = "validate_branch_request")]
    ValidateBranchRequest(GenericCheckoutRequest),
    /// `branch_suggestions_request`
    #[serde(rename = "branch_suggestions_request")]
    BranchSuggestionsRequest(GenericCheckoutRequest),
    /// `forge.search.request`
    // COMPAT(forgeSearch): remove after 2027-01-17.
    #[serde(rename = "forge.search.request")]
    ForgeSearchRequest(GenericCheckoutRequest),
    /// `github_search_request`
    // COMPAT(githubSearchRpc): remove after 2027-01-17.
    #[serde(rename = "github_search_request")]
    GithubSearchRequest(GenericCheckoutRequest),
    /// `directory_suggestions_request`
    #[serde(rename = "directory_suggestions_request")]
    DirectorySuggestionsRequest(GenericCheckoutRequest),
    /// `paseo_worktree_list_request`
    #[serde(rename = "paseo_worktree_list_request")]
    PaseoWorktreeListRequest(GenericCheckoutRequest),
    /// `paseo_worktree_archive_request`
    #[serde(rename = "paseo_worktree_archive_request")]
    PaseoWorktreeArchiveRequest(GenericCheckoutRequest),
    /// `create_paseo_worktree_request`
    #[serde(rename = "create_paseo_worktree_request")]
    CreatePaseoWorktreeRequest(GenericCheckoutRequest),
}

impl CheckoutForgeInbound {
    /// Returns the exact wire `"type"` tag for this message.
    pub const fn wire_type(&self) -> &'static str {
        match self {
            Self::DiffSubscribeRequest(_) => "diff.subscribe.request",
            Self::DiffUnsubscribeRequest(_) => "diff.unsubscribe.request",
            Self::CheckoutStatusRequest(_) => "checkout_status_request",
            Self::CheckoutDiffGetRequest(_) => "checkout.diff.get.request",
            Self::SubscribeCheckoutDiffRequest(_) => "subscribe_checkout_diff_request",
            Self::UnsubscribeCheckoutDiffRequest(_) => "unsubscribe_checkout_diff_request",
            Self::CheckoutCommitRequest(_) => "checkout_commit_request",
            Self::CheckoutMergeRequest(_) => "checkout_merge_request",
            Self::CheckoutMergeFromBaseRequest(_) => "checkout_merge_from_base_request",
            Self::CheckoutPullRequest(_) => "checkout_pull_request",
            Self::CheckoutPushRequest(_) => "checkout_push_request",
            Self::CheckoutRefreshRequest(_) => "checkout.refresh.request",
            Self::CheckoutDiscardChangesRequest(_) => "checkout.discard_changes.request",
            Self::CheckoutPrCreateRequest(_) => "checkout_pr_create_request",
            Self::CheckoutPrMergeRequest(_) => "checkout_pr_merge_request",
            Self::CheckoutForgeSetAutoMergeRequest(_) => "checkout.forge.set_auto_merge.request",
            Self::CheckoutGithubSetAutoMergeRequest(_) => "checkout.github.set_auto_merge.request",
            Self::CheckoutCommitsListRequest(_) => "checkout.commits.list.request",
            Self::CheckoutWorktreesListRequest(_) => "checkout.worktrees.list.request",
            Self::CheckoutCommitFileDiffRequest(_) => "checkout.commits.file_diff.request",
            Self::CheckoutForgeGetCheckDetailsRequest(_) => {
                "checkout.forge.get_check_details.request"
            }
            Self::CheckoutGithubGetCheckDetailsRequest(_) => {
                "checkout.github.get_check_details.request"
            }
            Self::CheckoutPrStatusRequest(_) => "checkout_pr_status_request",
            Self::PullRequestTimelineRequest(_) => "pull_request_timeline_request",
            Self::CheckoutSwitchBranchRequest(_) => "checkout_switch_branch_request",
            Self::CheckoutRenameBranchRequest(_) => "checkout.rename_branch.request",
            Self::StashSaveRequest(_) => "stash_save_request",
            Self::StashPopRequest(_) => "stash_pop_request",
            Self::StashListRequest(_) => "stash_list_request",
            Self::ValidateBranchRequest(_) => "validate_branch_request",
            Self::BranchSuggestionsRequest(_) => "branch_suggestions_request",
            Self::ForgeSearchRequest(_) => "forge.search.request",
            Self::GithubSearchRequest(_) => "github_search_request",
            Self::DirectorySuggestionsRequest(_) => "directory_suggestions_request",
            Self::PaseoWorktreeListRequest(_) => "paseo_worktree_list_request",
            Self::PaseoWorktreeArchiveRequest(_) => "paseo_worktree_archive_request",
            Self::CreatePaseoWorktreeRequest(_) => "create_paseo_worktree_request",
        }
    }
}

/// Outbound Session RPC variants for the `CheckoutForge` domain (`37` variants).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "type")]
pub enum CheckoutForgeOutbound {
    /// `diff.subscribe.response`
    #[serde(rename = "diff.subscribe.response")]
    DiffSubscribeResponse {
        /// Response payload.
        payload: Value,
    },
    /// `checkout_status_response`
    #[serde(rename = "checkout_status_response")]
    CheckoutStatusResponse {
        /// Response payload.
        payload: Value,
    },
    /// `checkout_status_update`
    #[serde(rename = "checkout_status_update")]
    CheckoutStatusUpdate {
        /// Update payload.
        payload: Value,
    },
    /// `checkout.diff.get.response`
    #[serde(rename = "checkout.diff.get.response")]
    CheckoutDiffGetResponse {
        /// Response payload.
        payload: Value,
    },
    /// `subscribe_checkout_diff_response`
    #[serde(rename = "subscribe_checkout_diff_response")]
    SubscribeCheckoutDiffResponse {
        /// Response payload.
        payload: Value,
    },
    /// `checkout_diff_update`
    #[serde(rename = "checkout_diff_update")]
    CheckoutDiffUpdate {
        /// Update payload.
        payload: Value,
    },
    /// `checkout_commit_response`
    #[serde(rename = "checkout_commit_response")]
    CheckoutCommitResponse {
        /// Response payload.
        payload: Value,
    },
    /// `checkout_merge_response`
    #[serde(rename = "checkout_merge_response")]
    CheckoutMergeResponse {
        /// Response payload.
        payload: Value,
    },
    /// `checkout_merge_from_base_response`
    #[serde(rename = "checkout_merge_from_base_response")]
    CheckoutMergeFromBaseResponse {
        /// Response payload.
        payload: Value,
    },
    /// `checkout_pull_response`
    #[serde(rename = "checkout_pull_response")]
    CheckoutPullResponse {
        /// Response payload.
        payload: Value,
    },
    /// `checkout_push_response`
    #[serde(rename = "checkout_push_response")]
    CheckoutPushResponse {
        /// Response payload.
        payload: Value,
    },
    /// `checkout.refresh.response`
    #[serde(rename = "checkout.refresh.response")]
    CheckoutRefreshResponse {
        /// Response payload.
        payload: Value,
    },
    /// `checkout.discard_changes.response`
    #[serde(rename = "checkout.discard_changes.response")]
    CheckoutDiscardChangesResponse {
        /// Response payload.
        payload: Value,
    },
    /// `checkout_pr_create_response`
    #[serde(rename = "checkout_pr_create_response")]
    CheckoutPrCreateResponse {
        /// Response payload.
        payload: Value,
    },
    /// `checkout_pr_merge_response`
    #[serde(rename = "checkout_pr_merge_response")]
    CheckoutPrMergeResponse {
        /// Response payload.
        payload: Value,
    },
    /// `checkout.forge.set_auto_merge.response`
    #[serde(rename = "checkout.forge.set_auto_merge.response")]
    CheckoutForgeSetAutoMergeResponse {
        /// Response payload.
        payload: Value,
    },
    /// `checkout.github.set_auto_merge.response`
    #[serde(rename = "checkout.github.set_auto_merge.response")]
    CheckoutGithubSetAutoMergeResponse {
        /// Response payload.
        payload: Value,
    },
    /// `checkout.commits.list.response`
    #[serde(rename = "checkout.commits.list.response")]
    CheckoutCommitsListResponse {
        /// Response payload.
        payload: Value,
    },
    /// `checkout.worktrees.list.response`
    #[serde(rename = "checkout.worktrees.list.response")]
    CheckoutWorktreesListResponse {
        /// Response payload.
        payload: Value,
    },
    /// `checkout.commits.file_diff.response`
    #[serde(rename = "checkout.commits.file_diff.response")]
    CheckoutCommitFileDiffResponse {
        /// Response payload.
        payload: Value,
    },
    /// `checkout.forge.get_check_details.response`
    #[serde(rename = "checkout.forge.get_check_details.response")]
    CheckoutForgeGetCheckDetailsResponse {
        /// Response payload.
        payload: Value,
    },
    /// `checkout.github.get_check_details.response`
    #[serde(rename = "checkout.github.get_check_details.response")]
    CheckoutGithubGetCheckDetailsResponse {
        /// Response payload.
        payload: Value,
    },
    /// `checkout_pr_status_response`
    #[serde(rename = "checkout_pr_status_response")]
    CheckoutPrStatusResponse {
        /// Response payload.
        payload: Value,
    },
    /// `pull_request_timeline_response`
    #[serde(rename = "pull_request_timeline_response")]
    PullRequestTimelineResponse {
        /// Response payload.
        payload: Value,
    },
    /// `checkout_switch_branch_response`
    #[serde(rename = "checkout_switch_branch_response")]
    CheckoutSwitchBranchResponse {
        /// Response payload.
        payload: Value,
    },
    /// `checkout.rename_branch.response`
    #[serde(rename = "checkout.rename_branch.response")]
    CheckoutRenameBranchResponse {
        /// Response payload.
        payload: Value,
    },
    /// `stash_save_response`
    #[serde(rename = "stash_save_response")]
    StashSaveResponse {
        /// Response payload.
        payload: Value,
    },
    /// `stash_pop_response`
    #[serde(rename = "stash_pop_response")]
    StashPopResponse {
        /// Response payload.
        payload: Value,
    },
    /// `stash_list_response`
    #[serde(rename = "stash_list_response")]
    StashListResponse {
        /// Response payload.
        payload: Value,
    },
    /// `validate_branch_response`
    #[serde(rename = "validate_branch_response")]
    ValidateBranchResponse {
        /// Response payload.
        payload: Value,
    },
    /// `branch_suggestions_response`
    #[serde(rename = "branch_suggestions_response")]
    BranchSuggestionsResponse {
        /// Response payload.
        payload: Value,
    },
    /// `forge.search.response`
    #[serde(rename = "forge.search.response")]
    ForgeSearchResponse {
        /// Response payload.
        payload: Value,
    },
    /// `github_search_response`
    #[serde(rename = "github_search_response")]
    GithubSearchResponse {
        /// Response payload.
        payload: Value,
    },
    /// `directory_suggestions_response`
    #[serde(rename = "directory_suggestions_response")]
    DirectorySuggestionsResponse {
        /// Response payload.
        payload: Value,
    },
    /// `paseo_worktree_list_response`
    #[serde(rename = "paseo_worktree_list_response")]
    PaseoWorktreeListResponse {
        /// Response payload.
        payload: Value,
    },
    /// `paseo_worktree_archive_response`
    #[serde(rename = "paseo_worktree_archive_response")]
    PaseoWorktreeArchiveResponse {
        /// Response payload.
        payload: Value,
    },
    /// `create_paseo_worktree_response`
    #[serde(rename = "create_paseo_worktree_response")]
    CreatePaseoWorktreeResponse {
        /// Response payload.
        payload: Value,
    },
}

impl CheckoutForgeOutbound {
    /// Returns the exact wire `"type"` tag for this message.
    pub const fn wire_type(&self) -> &'static str {
        match self {
            Self::DiffSubscribeResponse { .. } => "diff.subscribe.response",
            Self::CheckoutStatusResponse { .. } => "checkout_status_response",
            Self::CheckoutStatusUpdate { .. } => "checkout_status_update",
            Self::CheckoutDiffGetResponse { .. } => "checkout.diff.get.response",
            Self::SubscribeCheckoutDiffResponse { .. } => "subscribe_checkout_diff_response",
            Self::CheckoutDiffUpdate { .. } => "checkout_diff_update",
            Self::CheckoutCommitResponse { .. } => "checkout_commit_response",
            Self::CheckoutMergeResponse { .. } => "checkout_merge_response",
            Self::CheckoutMergeFromBaseResponse { .. } => "checkout_merge_from_base_response",
            Self::CheckoutPullResponse { .. } => "checkout_pull_response",
            Self::CheckoutPushResponse { .. } => "checkout_push_response",
            Self::CheckoutRefreshResponse { .. } => "checkout.refresh.response",
            Self::CheckoutDiscardChangesResponse { .. } => "checkout.discard_changes.response",
            Self::CheckoutPrCreateResponse { .. } => "checkout_pr_create_response",
            Self::CheckoutPrMergeResponse { .. } => "checkout_pr_merge_response",
            Self::CheckoutForgeSetAutoMergeResponse { .. } => {
                "checkout.forge.set_auto_merge.response"
            }
            Self::CheckoutGithubSetAutoMergeResponse { .. } => {
                "checkout.github.set_auto_merge.response"
            }
            Self::CheckoutCommitsListResponse { .. } => "checkout.commits.list.response",
            Self::CheckoutWorktreesListResponse { .. } => "checkout.worktrees.list.response",
            Self::CheckoutCommitFileDiffResponse { .. } => "checkout.commits.file_diff.response",
            Self::CheckoutForgeGetCheckDetailsResponse { .. } => {
                "checkout.forge.get_check_details.response"
            }
            Self::CheckoutGithubGetCheckDetailsResponse { .. } => {
                "checkout.github.get_check_details.response"
            }
            Self::CheckoutPrStatusResponse { .. } => "checkout_pr_status_response",
            Self::PullRequestTimelineResponse { .. } => "pull_request_timeline_response",
            Self::CheckoutSwitchBranchResponse { .. } => "checkout_switch_branch_response",
            Self::CheckoutRenameBranchResponse { .. } => "checkout.rename_branch.response",
            Self::StashSaveResponse { .. } => "stash_save_response",
            Self::StashPopResponse { .. } => "stash_pop_response",
            Self::StashListResponse { .. } => "stash_list_response",
            Self::ValidateBranchResponse { .. } => "validate_branch_response",
            Self::BranchSuggestionsResponse { .. } => "branch_suggestions_response",
            Self::ForgeSearchResponse { .. } => "forge.search.response",
            Self::GithubSearchResponse { .. } => "github_search_response",
            Self::DirectorySuggestionsResponse { .. } => "directory_suggestions_response",
            Self::PaseoWorktreeListResponse { .. } => "paseo_worktree_list_response",
            Self::PaseoWorktreeArchiveResponse { .. } => "paseo_worktree_archive_response",
            Self::CreatePaseoWorktreeResponse { .. } => "create_paseo_worktree_response",
        }
    }
}

#[derive(Deserialize)]
struct PayloadWrapper<T> {
    payload: T,
}

fn parse<T: serde::de::DeserializeOwned>(raw_json: &str) -> Result<T, WireDecodeError> {
    serde_json::from_str(raw_json).map_err(|err| WireDecodeError::malformed(err.to_string()))
}

fn parse_generic(raw_json: &str) -> Result<GenericCheckoutRequest, WireDecodeError> {
    let mut msg: GenericCheckoutRequest = parse(raw_json)?;
    msg.extra.remove("type");
    Ok(msg)
}

pub(super) fn decode_inbound(
    tag: &str,
    raw_json: &str,
) -> Result<Option<CheckoutForgeInbound>, WireDecodeError> {
    let msg = match tag {
        "diff.subscribe.request" => CheckoutForgeInbound::DiffSubscribeRequest(parse(raw_json)?),
        "diff.unsubscribe.request" => {
            CheckoutForgeInbound::DiffUnsubscribeRequest(parse(raw_json)?)
        }
        "checkout_status_request" => CheckoutForgeInbound::CheckoutStatusRequest(parse(raw_json)?),
        "checkout.diff.get.request" => {
            CheckoutForgeInbound::CheckoutDiffGetRequest(parse(raw_json)?)
        }
        "subscribe_checkout_diff_request" => {
            CheckoutForgeInbound::SubscribeCheckoutDiffRequest(parse(raw_json)?)
        }
        "unsubscribe_checkout_diff_request" => {
            CheckoutForgeInbound::UnsubscribeCheckoutDiffRequest(parse(raw_json)?)
        }
        "checkout_commit_request" => CheckoutForgeInbound::CheckoutCommitRequest(parse(raw_json)?),
        "checkout_merge_request" => {
            CheckoutForgeInbound::CheckoutMergeRequest(parse_generic(raw_json)?)
        }
        "checkout_merge_from_base_request" => {
            CheckoutForgeInbound::CheckoutMergeFromBaseRequest(parse_generic(raw_json)?)
        }
        "checkout_pull_request" => CheckoutForgeInbound::CheckoutPullRequest(parse(raw_json)?),
        "checkout_push_request" => CheckoutForgeInbound::CheckoutPushRequest(parse(raw_json)?),
        "checkout.refresh.request" => {
            CheckoutForgeInbound::CheckoutRefreshRequest(parse(raw_json)?)
        }
        "checkout.discard_changes.request" => {
            CheckoutForgeInbound::CheckoutDiscardChangesRequest(parse(raw_json)?)
        }
        "checkout_pr_create_request" => {
            CheckoutForgeInbound::CheckoutPrCreateRequest(parse_generic(raw_json)?)
        }
        "checkout_pr_merge_request" => {
            CheckoutForgeInbound::CheckoutPrMergeRequest(parse_generic(raw_json)?)
        }
        "checkout.forge.set_auto_merge.request" => {
            CheckoutForgeInbound::CheckoutForgeSetAutoMergeRequest(parse_generic(raw_json)?)
        }
        "checkout.github.set_auto_merge.request" => {
            CheckoutForgeInbound::CheckoutGithubSetAutoMergeRequest(parse_generic(raw_json)?)
        }
        "checkout.commits.list.request" => {
            CheckoutForgeInbound::CheckoutCommitsListRequest(parse(raw_json)?)
        }
        "checkout.worktrees.list.request" => {
            CheckoutForgeInbound::CheckoutWorktreesListRequest(parse(raw_json)?)
        }
        "checkout.commits.file_diff.request" => {
            CheckoutForgeInbound::CheckoutCommitFileDiffRequest(parse_generic(raw_json)?)
        }
        "checkout.forge.get_check_details.request" => {
            CheckoutForgeInbound::CheckoutForgeGetCheckDetailsRequest(parse_generic(raw_json)?)
        }
        "checkout.github.get_check_details.request" => {
            CheckoutForgeInbound::CheckoutGithubGetCheckDetailsRequest(parse_generic(raw_json)?)
        }
        "checkout_pr_status_request" => {
            CheckoutForgeInbound::CheckoutPrStatusRequest(parse(raw_json)?)
        }
        "pull_request_timeline_request" => {
            CheckoutForgeInbound::PullRequestTimelineRequest(parse_generic(raw_json)?)
        }
        "checkout_switch_branch_request" => {
            CheckoutForgeInbound::CheckoutSwitchBranchRequest(parse(raw_json)?)
        }
        "checkout.rename_branch.request" => {
            CheckoutForgeInbound::CheckoutRenameBranchRequest(parse(raw_json)?)
        }
        "stash_save_request" => CheckoutForgeInbound::StashSaveRequest(parse_generic(raw_json)?),
        "stash_pop_request" => CheckoutForgeInbound::StashPopRequest(parse_generic(raw_json)?),
        "stash_list_request" => CheckoutForgeInbound::StashListRequest(parse_generic(raw_json)?),
        "validate_branch_request" => {
            CheckoutForgeInbound::ValidateBranchRequest(parse_generic(raw_json)?)
        }
        "branch_suggestions_request" => {
            CheckoutForgeInbound::BranchSuggestionsRequest(parse_generic(raw_json)?)
        }
        "forge.search.request" => {
            CheckoutForgeInbound::ForgeSearchRequest(parse_generic(raw_json)?)
        }
        "github_search_request" => {
            CheckoutForgeInbound::GithubSearchRequest(parse_generic(raw_json)?)
        }
        "directory_suggestions_request" => {
            CheckoutForgeInbound::DirectorySuggestionsRequest(parse_generic(raw_json)?)
        }
        "paseo_worktree_list_request" => {
            CheckoutForgeInbound::PaseoWorktreeListRequest(parse_generic(raw_json)?)
        }
        "paseo_worktree_archive_request" => {
            CheckoutForgeInbound::PaseoWorktreeArchiveRequest(parse_generic(raw_json)?)
        }
        "create_paseo_worktree_request" => {
            CheckoutForgeInbound::CreatePaseoWorktreeRequest(parse_generic(raw_json)?)
        }
        _ => return Ok(None),
    };
    Ok(Some(msg))
}

pub(super) fn decode_outbound(
    tag: &str,
    raw_json: &str,
) -> Result<Option<CheckoutForgeOutbound>, WireDecodeError> {
    let msg = match tag {
        "diff.subscribe.response" => CheckoutForgeOutbound::DiffSubscribeResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "checkout_status_response" => CheckoutForgeOutbound::CheckoutStatusResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "checkout_status_update" => CheckoutForgeOutbound::CheckoutStatusUpdate {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "checkout.diff.get.response" => CheckoutForgeOutbound::CheckoutDiffGetResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "subscribe_checkout_diff_response" => {
            CheckoutForgeOutbound::SubscribeCheckoutDiffResponse {
                payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
            }
        }
        "checkout_diff_update" => CheckoutForgeOutbound::CheckoutDiffUpdate {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "checkout_commit_response" => CheckoutForgeOutbound::CheckoutCommitResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "checkout_merge_response" => CheckoutForgeOutbound::CheckoutMergeResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "checkout_merge_from_base_response" => {
            CheckoutForgeOutbound::CheckoutMergeFromBaseResponse {
                payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
            }
        }
        "checkout_pull_response" => CheckoutForgeOutbound::CheckoutPullResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "checkout_push_response" => CheckoutForgeOutbound::CheckoutPushResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "checkout.refresh.response" => CheckoutForgeOutbound::CheckoutRefreshResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "checkout.discard_changes.response" => {
            CheckoutForgeOutbound::CheckoutDiscardChangesResponse {
                payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
            }
        }
        "checkout_pr_create_response" => CheckoutForgeOutbound::CheckoutPrCreateResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "checkout_pr_merge_response" => CheckoutForgeOutbound::CheckoutPrMergeResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "checkout.forge.set_auto_merge.response" => {
            CheckoutForgeOutbound::CheckoutForgeSetAutoMergeResponse {
                payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
            }
        }
        "checkout.github.set_auto_merge.response" => {
            CheckoutForgeOutbound::CheckoutGithubSetAutoMergeResponse {
                payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
            }
        }
        "checkout.commits.list.response" => CheckoutForgeOutbound::CheckoutCommitsListResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "checkout.worktrees.list.response" => {
            CheckoutForgeOutbound::CheckoutWorktreesListResponse {
                payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
            }
        }
        "checkout.commits.file_diff.response" => {
            CheckoutForgeOutbound::CheckoutCommitFileDiffResponse {
                payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
            }
        }
        "checkout.forge.get_check_details.response" => {
            CheckoutForgeOutbound::CheckoutForgeGetCheckDetailsResponse {
                payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
            }
        }
        "checkout.github.get_check_details.response" => {
            CheckoutForgeOutbound::CheckoutGithubGetCheckDetailsResponse {
                payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
            }
        }
        "checkout_pr_status_response" => CheckoutForgeOutbound::CheckoutPrStatusResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "pull_request_timeline_response" => CheckoutForgeOutbound::PullRequestTimelineResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "checkout_switch_branch_response" => CheckoutForgeOutbound::CheckoutSwitchBranchResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "checkout.rename_branch.response" => CheckoutForgeOutbound::CheckoutRenameBranchResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "stash_save_response" => CheckoutForgeOutbound::StashSaveResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "stash_pop_response" => CheckoutForgeOutbound::StashPopResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "stash_list_response" => CheckoutForgeOutbound::StashListResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "validate_branch_response" => CheckoutForgeOutbound::ValidateBranchResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "branch_suggestions_response" => CheckoutForgeOutbound::BranchSuggestionsResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "forge.search.response" => CheckoutForgeOutbound::ForgeSearchResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "github_search_response" => CheckoutForgeOutbound::GithubSearchResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "directory_suggestions_response" => CheckoutForgeOutbound::DirectorySuggestionsResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "paseo_worktree_list_response" => CheckoutForgeOutbound::PaseoWorktreeListResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "paseo_worktree_archive_response" => CheckoutForgeOutbound::PaseoWorktreeArchiveResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "create_paseo_worktree_response" => CheckoutForgeOutbound::CreatePaseoWorktreeResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        _ => return Ok(None),
    };
    Ok(Some(msg))
}
