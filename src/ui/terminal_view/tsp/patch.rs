//! Patch Approval Card (`lyrel.ast_diff`) state, request parsing, AST diff summaries, and UI.

#[cfg(test)]
use std::sync::atomic::{AtomicUsize, Ordering};
use std::{
    collections::{BTreeMap, HashSet, hash_map::DefaultHasher},
    hash::{Hash, Hasher},
    sync::Arc,
};

use gpui_kit::component::{
    Sizable as _,
    button::{Button, ButtonVariants as _},
};
use gpui_kit::{
    AnyElement, App, ElementId, InteractiveElement as _, IntoElement as _, ParentElement as _,
    SharedString, Styled as _, div,
};
use lyrel_wire::patch::{
    PatchApplyRequest, PatchApplyResult, PatchApplyStatus, PatchBaseline, PatchEdit, PatchFileEdit,
    SensitivePathWarning, compute_patch_sha256,
};
use serde_json::Value;
use uuid::Uuid;

use super::render::RenderCtx;
use super::store::{RenderedNode, RenderedSurface};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum PatchCardState {
    Idle,
    DraftConflict {
        dirty_paths: Vec<String>,
        pending_request: PatchApplyRequest,
    },
    ConfirmationRequired {
        reasons: Vec<SensitivePathWarning>,
        pending_request: PatchApplyRequest,
    },
    Applying {
        request: PatchApplyRequest,
    },
    Completed(PatchApplyResult),
}

/// Outcome of client-side pre-flight checks before dispatching `Command::ApplyPatch`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum PatchDispatchDecision {
    Dispatch(PatchApplyRequest),
    InterceptedDraftConflict(Vec<String>),
    Blocked(&'static str),
}

/// Callback checking whether the desktop client holds an unsaved Document Draft
/// for `(target_host_id, document_path)`.
pub(crate) type DraftConflictChecker = Arc<dyn Fn(Option<&str>, &str) -> bool + Send + Sync>;

/// Patch Approval Card UI action routed strictly through `CONTROL` (never `SURFACE`).
#[derive(Clone, Debug)]
pub(crate) enum PatchAction {
    Approve(PatchApplyRequest),
    ConfirmDraftConflict { surface_id: String, node_id: String },
    ConfirmSensitive { surface_id: String, node_id: String },
    CancelPrompt { surface_id: String, node_id: String },
}

pub(crate) type PatchActionSink = Arc<dyn Fn(PatchAction, &mut App)>;

pub(super) fn parse_ast_diff_request(
    surface_id: &str,
    node: &RenderedNode,
) -> Option<PatchApplyRequest> {
    let target_host_id = node
        .p
        .get("target_host_id")
        .or_else(|| node.p.get("host_id"))
        .and_then(Value::as_str)
        .map(str::to_owned);
    let workspace_root = node
        .p
        .get("workspace_root")
        .and_then(Value::as_str)
        .map(str::to_owned);

    let files: Vec<PatchFileEdit> = if let Some(arr) = node.p.get("files").and_then(Value::as_array)
    {
        arr.iter()
            .filter_map(|item| serde_json::from_value::<PatchFileEdit>(item.clone()).ok())
            .collect()
    } else {
        let path = node.p.get("path").and_then(Value::as_str)?.to_owned();
        let baseline = node
            .p
            .get("baseline")
            .and_then(Value::as_str)
            .and_then(PatchBaseline::parse)
            .unwrap_or(PatchBaseline::Absent);
        let edit = if let Some(diff) = node.p.get("diff").and_then(Value::as_str) {
            PatchEdit::UnifiedDiff {
                diff: diff.to_owned(),
            }
        } else {
            let content = node.p.get("new_text").and_then(Value::as_str)?;
            PatchEdit::CreateFile {
                content: content.to_owned(),
            }
        };
        vec![PatchFileEdit {
            path,
            baseline,
            edit,
        }]
    };
    if files.is_empty() {
        return None;
    }
    let patch_sha256 = node
        .p
        .get("patch_sha256")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .unwrap_or_else(|| compute_patch_sha256(&files));
    Some(PatchApplyRequest {
        op_id: Uuid::new_v4(),
        surface_id: surface_id.to_owned(),
        node_id: node.id.clone(),
        origin: lyrel_wire::patch::PatchOrigin::TspSurface,
        terminal: None,
        target_host_id,
        workspace_root,
        patch_sha256,
        files,
        confirmed_sensitive: false,
    })
}

/// Content fingerprint of the `lyrel.ast_diff` props that determine a structural summary.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct AstDiffFingerprint(u64);

impl AstDiffFingerprint {
    fn of_node(node: &RenderedNode) -> Self {
        let mut hasher = DefaultHasher::new();
        node.p.get("path").and_then(Value::as_str).hash(&mut hasher);
        node.p
            .get("old_text")
            .and_then(Value::as_str)
            .hash(&mut hasher);
        node.p
            .get("new_text")
            .and_then(Value::as_str)
            .hash(&mut hasher);
        Self(hasher.finish())
    }
}

#[derive(Clone, Debug)]
struct CachedAstDiffSummary {
    fingerprint: AstDiffFingerprint,
    summary: Option<String>,
}

/// Per-store cache of `lyrel.ast_diff` structural diff summaries.
///
/// Summaries are computed eagerly when surface state is applied (outside GPUI's
/// `render` loop) and reused across frames until the node's `(path, old_text,
/// new_text)` fingerprint changes or the node/surface is removed.
#[derive(Clone, Debug, Default)]
pub(super) struct AstDiffSummaryCache {
    by_surface: BTreeMap<String, BTreeMap<String, CachedAstDiffSummary>>,
    #[cfg(test)]
    computations: Arc<AtomicUsize>,
}

impl AstDiffSummaryCache {
    pub(super) fn summary(&self, surface_id: &str, node_id: &str) -> Option<&str> {
        self.by_surface
            .get(surface_id)?
            .get(node_id)?
            .summary
            .as_deref()
    }

    pub(super) fn sync_subtree(&mut self, surface_id: &str, nodes: &[RenderedNode]) {
        for node in nodes {
            self.sync_node(surface_id, node);
            if !node.c.is_empty() {
                self.sync_subtree(surface_id, &node.c);
            }
        }
    }

    pub(super) fn sync_node(&mut self, surface_id: &str, node: &RenderedNode) {
        if node.k != "lyrel.ast_diff" {
            return;
        }
        let fingerprint = AstDiffFingerprint::of_node(node);
        if self
            .by_surface
            .get(surface_id)
            .and_then(|nodes| nodes.get(node.id.as_str()))
            .is_some_and(|entry| entry.fingerprint == fingerprint)
        {
            return;
        }
        let summary = self.compute(node);
        self.by_surface
            .entry(surface_id.to_owned())
            .or_default()
            .insert(
                node.id.clone(),
                CachedAstDiffSummary {
                    fingerprint,
                    summary,
                },
            );
    }

    /// Reconciles a snapshot or `open`/`adopt` surface against the cache:
    /// unchanged nodes keep their cached summaries, new/changed nodes compute,
    /// and nodes no longer present in the surface are evicted.
    pub(super) fn sync_surface(&mut self, surface: &RenderedSurface) {
        let mut live_ids = HashSet::new();
        for region in [&surface.main, &surface.dock, &surface.layer] {
            self.sync_surface_nodes(&surface.id, region, &mut live_ids);
        }
        if let Some(nodes) = self.by_surface.get_mut(&surface.id) {
            nodes.retain(|node_id, _| live_ids.contains(node_id.as_str()));
            if nodes.is_empty() {
                self.by_surface.remove(&surface.id);
            }
        }
    }

    fn sync_surface_nodes<'a>(
        &mut self,
        surface_id: &str,
        nodes: &'a [RenderedNode],
        live_ids: &mut HashSet<&'a str>,
    ) {
        for node in nodes {
            if node.k == "lyrel.ast_diff" {
                live_ids.insert(node.id.as_str());
            }
            self.sync_node(surface_id, node);
            if !node.c.is_empty() {
                self.sync_surface_nodes(surface_id, &node.c, live_ids);
            }
        }
    }

    pub(super) fn remove_nodes(&mut self, surface_id: &str, nodes: &[RenderedNode]) {
        for node in nodes {
            self.remove_node(surface_id, node);
        }
    }

    pub(super) fn remove_node(&mut self, surface_id: &str, node: &RenderedNode) {
        if node.k == "lyrel.ast_diff"
            && let Some(nodes) = self.by_surface.get_mut(surface_id)
        {
            nodes.remove(node.id.as_str());
        }
        if !node.c.is_empty() {
            self.remove_nodes(surface_id, &node.c);
        }
    }

    pub(super) fn remove_surface(&mut self, surface_id: &str) {
        self.by_surface.remove(surface_id);
    }

    fn compute(&self, node: &RenderedNode) -> Option<String> {
        #[cfg(test)]
        self.computations.fetch_add(1, Ordering::Relaxed);
        compute_ast_diff_summary(
            node.p
                .get("path")
                .and_then(Value::as_str)
                .unwrap_or_default(),
            node.p.get("old_text").and_then(Value::as_str),
            node.p.get("new_text").and_then(Value::as_str),
        )
    }

    #[cfg(test)]
    pub(super) fn contains(&self, surface_id: &str, node_id: &str) -> bool {
        self.by_surface
            .get(surface_id)
            .is_some_and(|nodes| nodes.contains_key(node_id))
    }

    #[cfg(test)]
    pub(super) fn computation_count(&self) -> usize {
        self.computations.load(Ordering::Relaxed)
    }
}

/// Computes a client-side AST diff summary for `lyrel.ast_diff` using
/// `lyrel-content-diff` (keeping `lyrel-runtime` free of `lyrel-content-diff`
/// per ADR-0012).
pub(super) fn compute_ast_diff_summary(
    path: &str,
    old_text: Option<&str>,
    new_text: Option<&str>,
) -> Option<String> {
    let (Some(old), Some(new), Some(lang)) = (
        old_text,
        new_text,
        lyrel_content_diff::language_for_path(path),
    ) else {
        return None;
    };
    match lyrel_content_diff::structured_diff(
        lang,
        old,
        new,
        lyrel_content_diff::PaintingPreset::default(),
    ) {
        Ok(diff) => Some(format!(
            "AST diff ({lang}) · {} structural change(s)",
            diff.operations.len()
        )),
        Err(_) => Some(format!("Line diff ({lang})")),
    }
}

/// Computes AST-aware structural diff summary on the client via `lyrel-content-diff`
/// (keeping `lyrel-runtime` free of `lyrel-content-diff` per ADR-0012) and renders
/// the Patch Approval Card with `CONTROL`-channel approval, Bare SSH degradation,
/// Draft Conflict interception, and Secondary Confirmation prompts.
pub(super) fn render_ast_diff_card(
    surface_id: &str,
    node: &RenderedNode,
    ctx: &RenderCtx<'_>,
) -> AnyElement {
    let theme = ctx.theme;
    let elem_id = ElementId::Name(SharedString::from(format!(
        "tsp-ast-diff-{surface_id}-{}",
        node.id
    )));
    let path = node
        .p
        .get("path")
        .and_then(Value::as_str)
        .unwrap_or("(multi-file patch)");
    let diff_text = node.p.get("diff").and_then(Value::as_str);

    // Render only reads the structural diff summary cached outside `render`.
    let ast_summary = ctx.store.ast_diff_summary(surface_id, &node.id);

    let mut card = div()
        .id(elem_id)
        .w_full()
        .flex()
        .flex_col()
        .gap_1()
        .p_2()
        .rounded_sm()
        .border_1()
        .border_color(theme.border)
        .bg(theme.secondary);

    // Header row
    let mut header = div()
        .flex()
        .items_center()
        .justify_between()
        .text_xs()
        .text_color(theme.muted_foreground)
        .child(format!("Patch Approval · {path}"));
    if let Some(summary) = ast_summary {
        header = header.child(summary.to_owned());
    }
    card = card.child(header);

    // Diff preview lines (bounded for inline readability)
    if let Some(diff) = diff_text {
        let mut body = div()
            .flex()
            .flex_col()
            .p_1()
            .rounded_sm()
            .bg(theme.background)
            .text_xs();
        for line in diff.lines().take(40) {
            let color = if line.starts_with('+') && !line.starts_with("+++") {
                theme.success
            } else if line.starts_with('-') && !line.starts_with("---") {
                theme.danger
            } else if line.starts_with("@@") {
                theme.info
            } else {
                theme.muted_foreground
            };
            body = body.child(div().text_color(color).child(line.to_owned()));
        }
        card = card.child(body);
    }

    // Footer: Bare SSH / Read-only / Interactive Patch Approval Card controls
    let footer = if ctx.bare_ssh {
        div()
            .text_xs()
            .text_color(theme.muted_foreground)
            .child("Bare SSH · Read-only review (no remote lyrel-runtime)")
            .into_any_element()
    } else if !ctx.controlling || ctx.tombstone {
        div()
            .text_xs()
            .text_color(theme.muted_foreground)
            .child("Read-only review")
            .into_any_element()
    } else {
        match ctx.store.patch_state(surface_id, &node.id) {
            PatchCardState::Idle => {
                let mut row = div().flex().items_center().gap_2();
                if let Some(req) = parse_ast_diff_request(surface_id, node)
                    && let Some(sink) = ctx.on_patch_action.clone()
                {
                    let btn_id = ElementId::Name(SharedString::from(format!(
                        "tsp-patch-approve-{surface_id}-{}",
                        node.id
                    )));
                    row = row.child(
                        Button::new(btn_id)
                            .primary()
                            .xsmall()
                            .label("Approve Patch")
                            .on_click(move |_, _, cx| {
                                sink(PatchAction::Approve(req.clone()), cx);
                            }),
                    );
                }
                row.into_any_element()
            }
            PatchCardState::DraftConflict { dirty_paths, .. } => {
                let sf = surface_id.to_owned();
                let nid = node.id.clone();
                let mut row = div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .p_1()
                    .rounded_sm()
                    .border_1()
                    .border_color(theme.warning)
                    .child(div().text_xs().text_color(theme.warning).child(format!(
                        "Unsaved Document Draft detected for: {}",
                        dirty_paths.join(", ")
                    )));
                if let Some(sink) = ctx.on_patch_action.clone() {
                    let sink_cancel = sink.clone();
                    let sf_c = sf.clone();
                    let nid_c = nid.clone();
                    row = row.child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                Button::new(ElementId::Name(SharedString::from(format!(
                                    "tsp-patch-draft-confirm-{surface_id}-{}",
                                    node.id
                                ))))
                                .danger()
                                .xsmall()
                                .label("Apply Anyway")
                                .on_click(move |_, _, cx| {
                                    sink(
                                        PatchAction::ConfirmDraftConflict {
                                            surface_id: sf.clone(),
                                            node_id: nid.clone(),
                                        },
                                        cx,
                                    );
                                }),
                            )
                            .child(
                                Button::new(ElementId::Name(SharedString::from(format!(
                                    "tsp-patch-draft-cancel-{surface_id}-{}",
                                    node.id
                                ))))
                                .ghost()
                                .xsmall()
                                .label("Cancel")
                                .on_click(move |_, _, cx| {
                                    sink_cancel(
                                        PatchAction::CancelPrompt {
                                            surface_id: sf_c.clone(),
                                            node_id: nid_c.clone(),
                                        },
                                        cx,
                                    );
                                }),
                            ),
                    );
                }
                row.into_any_element()
            }
            PatchCardState::ConfirmationRequired { reasons, .. } => {
                let sf = surface_id.to_owned();
                let nid = node.id.clone();
                let summary: Vec<String> = reasons
                    .iter()
                    .map(|w| format!("{:?} ({})", w.reason, w.path))
                    .collect();
                let mut row = div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .p_1()
                    .rounded_sm()
                    .border_1()
                    .border_color(theme.danger)
                    .child(div().text_xs().text_color(theme.danger).child(format!(
                        "Secondary confirmation required: {}",
                        summary.join(", ")
                    )));
                if let Some(sink) = ctx.on_patch_action.clone() {
                    let sink_cancel = sink.clone();
                    let sf_c = sf.clone();
                    let nid_c = nid.clone();
                    row = row.child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                Button::new(ElementId::Name(SharedString::from(format!(
                                    "tsp-patch-sec-confirm-{surface_id}-{}",
                                    node.id
                                ))))
                                .danger()
                                .xsmall()
                                .label("Confirm Sensitive Write")
                                .on_click(move |_, _, cx| {
                                    sink(
                                        PatchAction::ConfirmSensitive {
                                            surface_id: sf.clone(),
                                            node_id: nid.clone(),
                                        },
                                        cx,
                                    );
                                }),
                            )
                            .child(
                                Button::new(ElementId::Name(SharedString::from(format!(
                                    "tsp-patch-sec-cancel-{surface_id}-{}",
                                    node.id
                                ))))
                                .ghost()
                                .xsmall()
                                .label("Cancel")
                                .on_click(move |_, _, cx| {
                                    sink_cancel(
                                        PatchAction::CancelPrompt {
                                            surface_id: sf_c.clone(),
                                            node_id: nid_c.clone(),
                                        },
                                        cx,
                                    );
                                }),
                            ),
                    );
                }
                row.into_any_element()
            }
            PatchCardState::Applying { .. } => div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child("Applying patch…")
                .into_any_element(),
            PatchCardState::Completed(res) => {
                let color = if res.status == PatchApplyStatus::Applied {
                    theme.success
                } else {
                    theme.danger
                };
                div()
                    .text_xs()
                    .text_color(color)
                    .child(format!("{}: {}", res.status.as_str(), res.message))
                    .into_any_element()
            }
        }
    };
    card.child(footer).into_any_element()
}
