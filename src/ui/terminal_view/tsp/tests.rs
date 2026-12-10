use std::sync::{Arc, Mutex};

use gpui_kit::{Context, IntoElement, Render, TestAppContext, Window, px};
use lyrel_wire::patch::{PatchApplyResult, PatchApplyStatus, PatchBaseline, SensitivePathWarning};
use lyrel_wire::push::SurfaceFrame;
use serde_json::json;

use super::patch::{PatchCardState, compute_ast_diff_summary, parse_ast_diff_request};
use super::render::wire_click_action;
use super::store::SAFE_TSP_KINDS;
use super::*;

struct SurfaceHarness {
    store: TspSurfaceStore,
    controlling: bool,
    events: Arc<Mutex<Vec<(String, Value)>>>,
    painted: Arc<Mutex<Vec<(String, u64)>>>,
}

impl Render for SurfaceHarness {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let events = self.events.clone();
        let sink: SurfaceEventSink = Arc::new(move |sf, ev| {
            events.lock().unwrap().push((sf, ev));
        });
        let paintable = self.store.paintable_seqs();
        let painted = self.painted.clone();
        painted.lock().unwrap().extend(paintable);
        render_tsp_surfaces(&self.store, self.controlling, false, sink, None, None, cx)
    }
}

#[gpui_kit::test]
fn renders_inline_screen_flow_modes_and_main_dock_layer_regions(cx: &mut TestAppContext) {
    let mut store = TspSurfaceStore::default();
    // 1. Inline surface with main, dock, and layer regions
    store.apply_frame(SurfaceFrame::Ops {
        surface_id: "s-inline".into(),
        seq: 0,
        payload: json!({
            "op": "open",
            "snapshot": {
                "id": "s-inline",
                "mode": "inline",
                "title": "Inline App",
                "listen": true,
                "anchor": 3,
                "open": true,
                "seq": 0
            }
        }),
    });
    store.apply_frame(SurfaceFrame::Ops {
        surface_id: "s-inline".into(),
        seq: 1,
        payload: json!({
            "op": "frame",
            "s": 1,
            "ops": [
                ["add", "t1", "main", null, {"id": "t1", "k": "text", "p": {"text": "Main body"}}],
                ["add", "b1", "dock", null, {"id": "b1", "k": "button", "p": {"label": "Run"}}],
                ["add", "o1", "layer", null, {"id": "o1", "k": "badge", "p": {"text": "Overlay"}}]
            ]
        }),
    });
    // 2. Screen surface
    store.apply_frame(SurfaceFrame::Ops {
        surface_id: "s-screen".into(),
        seq: 0,
        payload: json!({
            "op": "open",
            "snapshot": {
                "id": "s-screen",
                "mode": "screen",
                "title": "Screen App",
                "listen": true,
                "anchor": 4,
                "open": true,
                "seq": 1,
                "main": [{"id": "m1", "k": "text", "p": {"text": "Fullscreen"}}]
            }
        }),
    });
    // 3. Evicted flow tombstone surface
    store.apply_frame(SurfaceFrame::Ops {
        surface_id: "s-flow".into(),
        seq: 0,
        payload: json!({
            "op": "open",
            "snapshot": {
                "id": "s-flow",
                "mode": "flow",
                "title": "Old Flow",
                "listen": false,
                "anchor": 1,
                "open": false,
                "settled": true,
                "tombstone": true,
                "seq": 1
            }
        }),
    });

    assert!(store.has_active_screen());
    let events = Arc::new(Mutex::new(Vec::new()));
    let painted = Arc::new(Mutex::new(Vec::new()));
    let painted_ref = painted.clone();

    cx.update(gpui_kit::component::init);
    let _window = cx.add_window(|_, _| SurfaceHarness {
        store,
        controlling: true,
        events,
        painted: painted_ref,
    });
    cx.run_until_parked();

    // Only listening non-tombstone surfaces with seq > 0 are recorded as painted for ev: ack.
    let acks = painted.lock().unwrap();
    assert!(acks.contains(&("s-inline".into(), 1)));
    assert!(acks.contains(&("s-screen".into(), 1)));
    assert!(!acks.iter().any(|(id, _)| id == "s-flow"));
}

#[gpui_kit::test]
fn command_lens_folds_logical_range_and_unfolds_zero_copy_on_toggle_or_alt_screen(
    cx: &mut TestAppContext,
) {
    use lyrel_wire::terminal::{Color, Row, Style, StyleRun};

    let mut store = TspSurfaceStore::default();
    store.apply_frame(SurfaceFrame::Ops {
        surface_id: "lens:1".into(),
        seq: 1,
        payload: json!({
            "op": "open",
            "snapshot": {
                "id": "lens:1",
                "mode": "flow",
                "title": "git status (main)",
                "role": "command-lens",
                "listen": false,
                "anchor": 2,
                "open": false,
                "settled": true,
                "seq": 1,
                "fold_start": 2,
                "fold_end": 5,
                "lens_id": "builtin.git_status",
                "main": [
                    {"id": "git-header", "k": "badge", "p": {"text": "branch: main"}}
                ]
            }
        }),
    });

    let raw_rows: Arc<[Row]> = (0u64..8)
        .map(|anchor| Row {
            index: anchor as u16,
            anchor,
            wrapped: false,
            runs: vec![StyleRun {
                column: 0,
                style: Style {
                    fg: Color::Named(7),
                    bg: Color::Named(0),
                    flags: 0,
                },
                hyperlink: None,
                cells: vec![format!("line-{anchor}")],
            }],
        })
        .collect::<Vec<_>>()
        .into();

    // 1. Folded on main screen: logical lines 2..=5 are hidden (zero duplicate lines).
    assert!(store.is_lens_folded("lens:1"));
    let folded_rows = store.visible_rows(&raw_rows, false);
    let folded_anchors: Vec<u64> = folded_rows.iter().map(|r| r.anchor).collect();
    assert_eq!(folded_anchors, vec![0, 1, 6, 7]);

    // 2. Render in a real GPUI window.
    let events = Arc::new(Mutex::new(Vec::new()));
    let painted = Arc::new(Mutex::new(Vec::new()));
    cx.update(gpui_kit::component::init);
    let _window = cx.add_window(|_, _| SurfaceHarness {
        store: store.clone(),
        controlling: true,
        events,
        painted,
    });
    cx.run_until_parked();

    // 3. Toggle "View raw terminal output": instant zero-copy unfold restores all 8 rows!
    store.toggle_lens_raw("lens:1");
    assert!(!store.is_lens_folded("lens:1"));
    let raw_restored = store.visible_rows(&raw_rows, false);
    let restored_anchors: Vec<u64> = raw_restored.iter().map(|r| r.anchor).collect();
    assert_eq!(restored_anchors, vec![0, 1, 2, 3, 4, 5, 6, 7]);

    // 4. Re-fold, then enter alt-screen mid-command: instant zero-copy unfold restores all 8 rows!
    store.toggle_lens_raw("lens:1");
    assert!(store.is_lens_folded("lens:1"));
    let alt_rows = store.visible_rows(&raw_rows, true);
    let alt_anchors: Vec<u64> = alt_rows.iter().map(|r| r.anchor).collect();
    assert_eq!(alt_anchors, vec![0, 1, 2, 3, 4, 5, 6, 7]);
}

#[gpui_kit::test]
fn renders_lyrel_ast_diff_and_lyrel_markdown_natively_and_intercepts_unsaved_drafts(
    cx: &mut TestAppContext,
) {
    cx.update(gpui_kit::component::init);

    let mut store = TspSurfaceStore::default();
    let old_src = "fn greet() {\n    println!(\"old\");\n}\n";
    let new_src = "fn greet() {\n    println!(\"new\");\n}\n";
    let diff_str =
        "@@ -1,3 +1,3 @@\n fn greet() {\n-    println!(\"old\");\n+    println!(\"new\");\n }\n";
    let baseline = PatchBaseline::of_bytes(Some(old_src.as_bytes())).as_fingerprint();

    store.apply_frame(SurfaceFrame::Ops {
        surface_id: "m4-sf".into(),
        seq: 1,
        payload: json!({
            "op": "open",
            "snapshot": {
                "id": "m4-sf",
                "mode": "flow",
                "title": "M4 Multimodal Card",
                "listen": true,
                "anchor": 5,
                "open": true,
                "seq": 1,
                "main": [
                    {
                        "id": "md-1",
                        "k": "lyrel.markdown",
                        "p": { "markdown": "# Heading\n\nNative **Markdown** view with `code`." }
                    },
                    {
                        "id": "diff-1",
                        "k": "lyrel.ast_diff",
                        "p": {
                            "path": "src/lib.rs",
                            "target_host_id": "local",
                            "baseline": baseline,
                            "old_text": old_src,
                            "new_text": new_src,
                            "diff": diff_str
                        }
                    }
                ]
            }
        }),
    });

    // 1. Prepare native `lyrel-markdown-editor` read-only view for `lyrel.markdown`.
    cx.update(|cx| store.prepare_markdown_views(cx));
    assert!(
        store.markdown_view("m4-sf", "md-1").is_some(),
        "lyrel.markdown must materialize a native lyrel-markdown-editor view"
    );

    // 2. Render both `lyrel.markdown` and `lyrel.ast_diff` in a real headless GPUI window.
    let events = Arc::new(Mutex::new(Vec::new()));
    let painted = Arc::new(Mutex::new(Vec::new()));
    let _window = cx.add_window(|_, _| SurfaceHarness {
        store: store.clone(),
        controlling: true,
        events: events.clone(),
        painted,
    });
    cx.run_until_parked();

    // 3. Parse Patch Approval Card request and verify Bare SSH + Read-Only degradation.
    let diff_node = &store.surfaces()["m4-sf"].main[1];
    let req = parse_ast_diff_request("m4-sf", diff_node).expect("parse lyrel.ast_diff");
    assert_eq!(req.files.len(), 1);
    assert_eq!(req.files[0].path, "src/lib.rs");

    assert!(matches!(
        store.begin_patch_approval(req.clone(), true, true, None),
        PatchDispatchDecision::Blocked(_)
    ));
    assert!(matches!(
        store.begin_patch_approval(req.clone(), false, false, None),
        PatchDispatchDecision::Blocked(_)
    ));

    // 4. Unsaved client Document Draft on `(HostId, DocumentKey)` intercepts before dispatch!
    let dirty_checker: DraftConflictChecker =
        Arc::new(|host, path| host == Some("local") && path == "src/lib.rs");
    let intercepted = store.begin_patch_approval(req.clone(), false, true, Some(&dirty_checker));
    assert_eq!(
        intercepted,
        PatchDispatchDecision::InterceptedDraftConflict(vec!["src/lib.rs".into()])
    );
    assert!(matches!(
        store.patch_state("m4-sf", "diff-1"),
        PatchCardState::DraftConflict { .. }
    ));

    // Explicit user confirmation proceeds to dispatch.
    let confirmed_req = store
        .confirm_draft_conflict("m4-sf", "diff-1")
        .expect("confirm draft conflict");
    assert_eq!(confirmed_req.node_id, "diff-1");

    // 5. Secondary confirmation flow when runtime returns ConfirmationRequired.
    store.record_patch_result(PatchApplyResult {
        status: PatchApplyStatus::ConfirmationRequired,
        op_id: confirmed_req.op_id,
        surface_id: "m4-sf".into(),
        node_id: "diff-1".into(),
        patch_sha256: confirmed_req.patch_sha256.clone(),
        idempotent_replay: false,
        files: Vec::new(),
        sensitive_reasons: vec![SensitivePathWarning {
            path: ".vscode/tasks.json".into(),
            reason: lyrel_wire::patch::SensitiveReason::VscodeTasks,
        }],
        message: "secondary confirmation required".into(),
        trusted_event_delivered: false,
    });
    assert!(matches!(
        store.patch_state("m4-sf", "diff-1"),
        PatchCardState::ConfirmationRequired { .. }
    ));
    let re_dispatched = store
        .confirm_sensitive_patch("m4-sf", "diff-1")
        .expect("confirm sensitive patch");
    assert!(re_dispatched.confirmed_sensitive);
    assert!(
        events.lock().unwrap().is_empty(),
        "Patch Approval Card must never emit raw SURFACE channel events"
    );
}

#[test]
fn ast_diff_summary_computes_real_structural_changes_for_rust_and_js() {
    let rust_summary = compute_ast_diff_summary(
        "src/lib.rs",
        Some("pub fn add(a: i32, b: i32) -> i32 { a + b }\n"),
        Some("pub fn add(a: i32, b: i32) -> i32 { a.saturating_add(b) }\n"),
    )
    .expect("Rust AST diff summary");
    assert!(
        rust_summary.starts_with("AST diff (rust) · "),
        "expected structured AST diff for Rust, got: {rust_summary}"
    );
    assert!(
        !rust_summary.contains("· 0 structural"),
        "expected non-zero structural changes for Rust edit, got: {rust_summary}"
    );

    let js_summary = compute_ast_diff_summary(
        "src/app.js",
        Some("export function greet(name) { return 'hi ' + name; }\n"),
        Some("export function greet(name) { return `hello ${name}`; }\n"),
    )
    .expect("JS AST diff summary");
    assert!(
        js_summary.starts_with("AST diff (javascript) · "),
        "expected structured AST diff for JS, got: {js_summary}"
    );
    assert!(
        !js_summary.contains("· 0 structural"),
        "expected non-zero structural changes for JS edit, got: {js_summary}"
    );
}

#[test]
fn apply_frame_drops_stale_or_duplicate_frame_ops_for_known_surfaces() {
    let mut store = TspSurfaceStore::default();
    store.apply_frame(SurfaceFrame::Ops {
        surface_id: "s".into(),
        seq: 1,
        payload: json!({
            "op": "open",
            "snapshot": { "id": "s", "mode": "flow", "open": true, "seq": 1 }
        }),
    });
    let add_node = |name: &str, seq: u64| SurfaceFrame::Ops {
        surface_id: "s".into(),
        seq,
        payload: json!({
            "op": "frame",
            "s": seq,
            "ops": [["add", name, "main", null, {"id": name, "k": "text", "p": {"text": name}}]]
        }),
    };
    // Legitimate frame applies.
    store.apply_frame(add_node("a", 2));
    // Duplicate (same seq) and regressing (older seq) frames must not
    // replay their ops into the newer surface state (#650).
    store.apply_frame(add_node("b", 2));
    store.apply_frame(add_node("c", 1));

    let surface = store.surfaces().get("s").expect("surface");
    assert_eq!(
        surface.seq, 2,
        "surface seq must advance to the latest frame"
    );
    let ids: Vec<&str> = surface.main.iter().map(|n| n.id.as_str()).collect();
    assert_eq!(
        ids,
        vec!["a"],
        "stale/duplicate frames must not corrupt the surface: {ids:?}"
    );
}

#[gpui_kit::test]
fn omp_inline_surface_owns_pane_applies_splice_move_focus_and_renders_spans(
    cx: &mut TestAppContext,
) {
    cx.update(gpui_kit::component::init);
    let mut store = TspSurfaceStore::default();
    store.apply_frame(SurfaceFrame::Ops {
        surface_id: "s:1".into(),
        seq: 0,
        payload: json!({
            "op": "open",
            "snapshot": {
                "id": "s:1",
                "mode": "inline",
                "title": "omp",
                "role": "omp.session",
                "listen": true,
                "open": true,
                "seq": 0
            }
        }),
    });
    assert!(
        store.has_pane_owner(),
        "live inline surface must own the pane in clean-pane mode"
    );
    store.apply_frame(SurfaceFrame::Ops {
        surface_id: "s:1".into(),
        seq: 1,
        payload: json!({
            "op": "frame",
            "s": 1,
            "ops": [
                ["add", "welcome", "main", null, {
                    "id": "welcome",
                    "k": "card",
                    "p": { "role": "omp.welcome" },
                    "c": [
                        { "id": "wm", "k": "text", "p": { "role": "omp.welcome.wordmark", "spans": [{ "t": "omp", "s": "strong" }] } }
                    ]
                }],
                ["add", "ed", "dock", null, {
                    "id": "ed",
                    "k": "editor",
                    "p": { "text": "helo", "cursor": 4, "placeholder": "What are we cooking?", "sendable": true }
                }],
                ["focus", "ed"],
                ["splice", "ed", 2, 0, "l"]
            ]
        }),
    });

    let sf = store.surfaces().get("s:1").unwrap();
    assert_eq!(sf.focused.as_deref(), Some("ed"));
    assert_eq!(
        sf.dock[0].p.get("text").and_then(Value::as_str),
        Some("hello"),
        "splice op must update editor text in client state"
    );

    let events = Arc::new(Mutex::new(Vec::new()));
    let painted = Arc::new(Mutex::new(Vec::new()));
    let _window = cx.add_window(|_, _| SurfaceHarness {
        store: store.clone(),
        controlling: true,
        events,
        painted,
    });
    cx.run_until_parked();
}

#[gpui_kit::test]
fn ast_diff_summaries_are_cached_outside_render_and_reused_across_frames(cx: &mut TestAppContext) {
    use gpui_kit::{VisualTestContext, test::TestWindowExt as _};

    cx.update(gpui_kit::component::init);

    let mut store = TspSurfaceStore::default();
    store.apply_frame(rust_diff_open_frame(1, "a.saturating_add(b)"));

    // Computing the structural summary happens when surface state is applied,
    // before any GPUI `render` pass runs.
    let summary = store
        .ast_diff_summary("sf", "diff-1")
        .expect("lyrel.ast_diff summary must be cached on open");
    assert!(summary.starts_with("AST diff (rust) · "));
    assert_eq!(store.ast_diff_computation_count(), 1);

    let events = Arc::new(Mutex::new(Vec::new()));
    let painted = Arc::new(Mutex::new(Vec::new()));
    let window = cx.add_window(|_, _| SurfaceHarness {
        store: store.clone(),
        controlling: true,
        events,
        painted,
    });
    let mut vcx = VisualTestContext::from_window(window.into(), cx);
    vcx.run_until_parked();
    vcx.update(|window, cx| {
        for _ in 0..4 {
            window.render_frame(cx);
        }
    });
    assert_eq!(
        store.ast_diff_computation_count(),
        1,
        "repeated GPUI render passes must read the cache without recomputing Tree-sitter diffs"
    );
}

#[test]
fn ast_diff_cache_invalidates_on_node_update_delete_close_and_tombstone() {
    let mut store = TspSurfaceStore::default();
    store.apply_frame(rust_diff_open_frame(1, "a.saturating_add(b)"));
    assert_eq!(store.ast_diff_computation_count(), 1);
    assert!(store.has_cached_ast_diff("sf", "diff-1"));

    // Updating unrelated props, adding siblings, or moving the node within the
    // same surface preserves its content fingerprint and must not recompute.
    store.apply_frame(frame_ops(
        2,
        json!([["set", "diff-1", { "diff": "@@ -1 +1 @@" }]]),
    ));
    store.apply_frame(frame_ops(
        3,
        json!([["add", "t1", "main", null, {"id": "t1", "k": "text", "p": {"text": "sibling"}}]]),
    ));
    store.apply_frame(frame_ops(4, json!([["move", "diff-1", "dock", null]])));
    assert_eq!(store.ast_diff_computation_count(), 1);

    // Changing `new_text` produces a new fingerprint and recomputes once.
    store.apply_frame(frame_ops(
        5,
        json!([["set", "diff-1", { "new_text": "pub fn add(a: i32, b: i32) -> i32 { a.wrapping_add(b) }\n" }]]),
    ));
    assert_eq!(store.ast_diff_computation_count(), 2);
    assert!(store.ast_diff_summary("sf", "diff-1").is_some());

    // Unsupported languages cache a negative summary too, so repeated frames
    // do not re-run language detection or parsing.
    store.apply_frame(frame_ops(
        6,
        json!([["add", "diff-1", "dock", null, {
            "id": "diff-1",
            "k": "lyrel.ast_diff",
            "p": { "path": "notes.txt", "old_text": "hello\n", "new_text": "world\n" }
        }]]),
    ));
    assert_eq!(store.ast_diff_computation_count(), 3);
    assert!(store.has_cached_ast_diff("sf", "diff-1"));
    assert_eq!(store.ast_diff_summary("sf", "diff-1"), None);
    store.apply_frame(frame_ops(
        7,
        json!([["set", "diff-1", { "diff": "@@ -1 +1 @@" }]]),
    ));
    assert_eq!(store.ast_diff_computation_count(), 3);

    // Deleting the node evicts its cache entry; re-adding recomputes.
    store.apply_frame(frame_ops(8, json!([["del", "diff-1"]])));
    assert!(!store.has_cached_ast_diff("sf", "diff-1"));
    store.apply_frame(frame_ops(
        9,
        json!([["add", "diff-1", "main", null, {
            "id": "diff-1",
            "k": "lyrel.ast_diff",
            "p": { "path": "src/lib.rs", "old_text": "pub fn add(a: i32, b: i32) -> i32 { a + b }\n", "new_text": "pub fn add(a: i32, b: i32) -> i32 { a.saturating_add(b) }\n" }
        }]]),
    ));
    assert_eq!(store.ast_diff_computation_count(), 4);
    assert!(store.has_cached_ast_diff("sf", "diff-1"));

    // Closing (without keep) and tombstoning evict all node caches for the surface.
    store.apply_frame(SurfaceFrame::Ops {
        surface_id: "sf".into(),
        seq: 10,
        payload: json!({"op": "close", "keep": false}),
    });
    assert!(!store.has_cached_ast_diff("sf", "diff-1"));

    store.apply_frame(rust_diff_open_frame(11, "a.saturating_add(b)"));
    assert_eq!(store.ast_diff_computation_count(), 5);
    assert!(store.has_cached_ast_diff("sf", "diff-1"));
    store.apply_frame(SurfaceFrame::Ops {
        surface_id: "sf".into(),
        seq: 12,
        payload: json!({"op": "tombstone"}),
    });
    assert!(!store.has_cached_ast_diff("sf", "diff-1"));
}

#[test]
fn ast_diff_cache_tracks_bulk_snapshots_and_kept_close_regions() {
    let mut store = TspSurfaceStore::default();
    let snapshot = |new_expr: &str, include_dock: bool| {
        let mut snap = json!({
            "id": "sf",
            "mode": "flow",
            "open": true,
            "seq": 1,
            "main": [{
                "id": "m-diff",
                "k": "lyrel.ast_diff",
                "p": {
                    "path": "src/lib.rs",
                    "old_text": "pub fn add(a: i32, b: i32) -> i32 { a + b }\n",
                    "new_text": format!("pub fn add(a: i32, b: i32) -> i32 {{ {new_expr} }}\n")
                }
            }]
        });
        if include_dock {
            snap["dock"] = json!([{
                "id": "d-diff",
                "k": "lyrel.ast_diff",
                "p": { "path": "src/main.rs", "old_text": "fn main() {}\n", "new_text": "fn main() { println!(\"hi\"); }\n" }
            }]);
        }
        serde_json::to_vec(&snap).unwrap()
    };

    store.apply_snapshot_bytes(&snapshot("a.saturating_add(b)", true));
    assert_eq!(store.ast_diff_computation_count(), 2);
    assert!(store.has_cached_ast_diff("sf", "m-diff"));
    assert!(store.has_cached_ast_diff("sf", "d-diff"));

    // Identical snapshot bytes reuse the cache; changed `main` recomputes only `m-diff`.
    store.apply_snapshot_bytes(&snapshot("a.saturating_add(b)", true));
    assert_eq!(store.ast_diff_computation_count(), 2);
    store.apply_snapshot_bytes(&snapshot("a.wrapping_add(b)", false));
    assert_eq!(store.ast_diff_computation_count(), 3);
    assert!(store.has_cached_ast_diff("sf", "m-diff"));
    assert!(!store.has_cached_ast_diff("sf", "d-diff"));

    // Re-add the dock card, then close with `keep: true`: dock/layer are dropped,
    // while `main` keeps its cached summary without recomputation.
    store.apply_snapshot_bytes(&snapshot("a.wrapping_add(b)", true));
    assert_eq!(store.ast_diff_computation_count(), 4);
    store.apply_frame(SurfaceFrame::Ops {
        surface_id: "sf".into(),
        seq: 2,
        payload: json!({"op": "close", "keep": true}),
    });
    assert_eq!(store.ast_diff_computation_count(), 4);
    assert!(store.has_cached_ast_diff("sf", "m-diff"));
    assert!(!store.has_cached_ast_diff("sf", "d-diff"));
}

#[gpui_kit::test]
fn table_rows_derive_stable_element_ids_from_row_id_with_index_fallback(cx: &mut TestAppContext) {
    use gpui_kit::{VisualTestContext, test::TestWindowExt as _};

    cx.update(gpui_kit::component::init);

    let mut store = TspSurfaceStore::default();
    store.apply_frame(SurfaceFrame::Ops {
        surface_id: "sf".into(),
        seq: 1,
        payload: json!({
            "op": "open",
            "snapshot": {
                "id": "sf",
                "mode": "flow",
                "listen": true,
                "open": true,
                "seq": 1,
                "main": [{
                    "id": "tbl",
                    "k": "table",
                    "p": {
                        "cols": [{"key": "name", "label": "Name"}, {"key": "status", "label": "Status"}],
                        "rows": [
                            {"id": "alpha", "name": "Alpha", "status": "queued"},
                            {"id": "beta", "name": "Beta", "status": "running"},
                            {"name": "Gamma", "status": "queued"}
                        ]
                    }
                }]
            }
        }),
    });

    let events = Arc::new(Mutex::new(Vec::new()));
    let painted = Arc::new(Mutex::new(Vec::new()));
    let window = cx.add_window(|_, _| SurfaceHarness {
        store,
        controlling: true,
        events,
        painted,
    });
    let handle = window;
    let mut vcx = VisualTestContext::from_window(window.into(), cx);
    vcx.run_until_parked();

    let (alpha_y, beta_y, unnamed_y) = vcx.update(|window, cx| {
        window.render_frame(cx);
        let alpha = window.find("tsp-table-row-sf-tbl-row-alpha");
        let beta = window.find("tsp-table-row-sf-tbl-row-beta");
        let unnamed = window.find("tsp-table-row-sf-tbl-idx-2");
        assert!(
            window.try_find("tsp-table-row-sf-tbl-idx-0").is_none(),
            "named rows must not fall back to positional index keys"
        );
        assert!(
            window.try_find("tsp-table-row-sf-tbl-idx-1").is_none(),
            "named rows must not fall back to positional index keys"
        );
        let alpha_y = alpha.bounds().origin.y;
        let beta_y = beta.bounds().origin.y;
        let unnamed_y = unnamed.bounds().origin.y;
        assert!(alpha_y < beta_y && beta_y < unnamed_y);
        (alpha_y, beta_y, unnamed_y)
    });

    // Reorder named rows and update cell values in place.
    handle
        .update(&mut vcx.cx, |harness, _, cx| {
            harness.store.apply_frame(frame_ops(
                2,
                json!([["set", "tbl", {
                    "rows": [
                        {"id": "beta", "name": "Beta", "status": "done"},
                        {"id": "alpha", "name": "Alpha", "status": "running"},
                        {"name": "Gamma", "status": "done"}
                    ]
                }]]),
            ));
            cx.notify();
        })
        .unwrap();

    vcx.update(|window, cx| {
        window.render_frame(cx);
        let alpha = window.find("tsp-table-row-sf-tbl-row-alpha");
        let beta = window.find("tsp-table-row-sf-tbl-row-beta");
        let unnamed = window.find("tsp-table-row-sf-tbl-idx-2");
        assert_eq!(
            beta.bounds().origin.y,
            alpha_y,
            "row `beta` keeps its `row.id`-derived ElementId when reordered to the first slot"
        );
        assert_eq!(
            alpha.bounds().origin.y,
            beta_y,
            "row `alpha` keeps its `row.id`-derived ElementId when reordered to the second slot"
        );
        assert_eq!(unnamed.bounds().origin.y, unnamed_y);
    });
}

#[test]
fn wire_click_action_uses_default_arrow_cursor() {
    use gpui_kit::{CursorStyle, InteractiveElement as _, Styled as _};

    let theme = gpui_kit::component::Theme::default();
    let store = TspSurfaceStore::default();
    let events = Arc::new(Mutex::new(Vec::new()));
    let events_sink = events.clone();
    let ctx = RenderCtx {
        store: &store,
        controlling: true,
        bare_ssh: false,
        tombstone: false,
        focused: None,
        on_event: Arc::new(move |sf, ev| events_sink.lock().unwrap().push((sf, ev))),
        on_fold: None,
        on_patch_action: None,
        theme: &theme,
    };
    let node = RenderedNode {
        id: "row-1".into(),
        k: "row".into(),
        p: serde_json::from_value(json!({"actions": {"click": "refresh=now"}})).unwrap(),
        c: Vec::new(),
    };

    let mut el = wire_click_action(div().id("tsp-sf-row-1"), "sf", &node, &ctx);
    assert_ne!(
        el.style().mouse_cursor,
        Some(CursorStyle::PointingHand),
        "ordinary clickable TSP containers must not use a web pointing-hand cursor"
    );
    assert_eq!(el.style().mouse_cursor, None);
}

#[gpui_kit::test]
fn standard_interactive_controls_dispatch_events_in_controlling_mode_only(cx: &mut TestAppContext) {
    use gpui_kit::{VisualTestContext, test::TestWindowExt as _};

    cx.update(gpui_kit::component::init);

    let mut store = TspSurfaceStore::default();
    store.apply_frame(SurfaceFrame::Ops {
        surface_id: "sf".into(),
        seq: 1,
        payload: json!({
            "op": "open",
            "snapshot": {
                "id": "sf",
                "mode": "flow",
                "listen": true,
                "open": true,
                "seq": 1,
                "main": [
                    {
                        "id": "tabs-1",
                        "k": "tabs",
                        "p": {"active": "t1", "items": [{"id": "t1", "label": "One"}, {"id": "t2", "label": "Two"}]}
                    },
                    {
                        "id": "sec-1",
                        "k": "section",
                        "p": {"head": "Details", "collapsible": true},
                        "c": [{"id": "sec-body", "k": "text", "p": {"text": "Body"}}]
                    },
                    {
                        "id": "chk-1",
                        "k": "el",
                        "p": {"tag": "input", "type": "checkbox", "checked": false, "value": "opt-a", "name": "opts"}
                    },
                    {
                        "id": "row-1",
                        "k": "row",
                        "p": {"actions": {"click": "refresh=now"}},
                        "c": [{"id": "row-label", "k": "text", "p": {"text": "Refresh"}}]
                    },
                    {
                        "id": "btn-1",
                        "k": "button",
                        "p": {"label": "Run", "act": "run"}
                    }
                ]
            }
        }),
    });

    for controlling in [true, false] {
        let events = Arc::new(Mutex::new(Vec::new()));
        let painted = Arc::new(Mutex::new(Vec::new()));
        let window = cx.add_window(|_, _| SurfaceHarness {
            store: store.clone(),
            controlling,
            events: events.clone(),
            painted,
        });
        let mut vcx = VisualTestContext::from_window(window.into(), cx);
        vcx.run_until_parked();
        vcx.update(|window, cx| {
            window.render_frame(cx);
            window.click("tsp-tab-sf-tabs-1-t2", cx);
            window.click("tsp-hdr-sf-sec-1", cx);
            window.click("tsp-sf-chk-1", cx);
            window.click("tsp-sf-row-1", cx);
            window.click("tsp-sf-btn-1", cx);
        });
        vcx.run_until_parked();

        let recorded = events.lock().unwrap();
        if !controlling {
            assert!(
                recorded.is_empty(),
                "read-only observers must not emit TSP interaction events: {recorded:?}"
            );
            continue;
        }

        assert_eq!(
            recorded.len(),
            5,
            "expected 5 control events, got {recorded:?}"
        );
        assert_eq!(
            recorded[0],
            (
                "sf".into(),
                json!({"ev": "select", "sf": "sf", "id": "tabs-1", "item": "t2"})
            )
        );
        assert_eq!(
            recorded[1],
            (
                "sf".into(),
                json!({"ev": "toggle", "sf": "sf", "id": "sec-1", "collapsed": true})
            )
        );
        assert_eq!(
            recorded[2],
            (
                "sf".into(),
                json!({"ev": "change", "sf": "sf", "id": "chk-1", "value": "opt-a", "checked": true, "name": "opts"})
            )
        );
        assert_eq!(
            recorded[3],
            (
                "sf".into(),
                json!({"ev": "action", "sf": "sf", "id": "row-1", "act": "refresh", "value": "now"})
            )
        );
        assert_eq!(
            recorded[4],
            (
                "sf".into(),
                json!({"ev": "action", "sf": "sf", "id": "btn-1", "act": "run"})
            )
        );
    }
}

fn rust_diff_open_frame(seq: u64, new_expr: &str) -> SurfaceFrame {
    SurfaceFrame::Ops {
        surface_id: "sf".into(),
        seq,
        payload: json!({
            "op": "open",
            "snapshot": {
                "id": "sf",
                "mode": "flow",
                "listen": true,
                "open": true,
                "seq": seq,
                "main": [{
                    "id": "diff-1",
                    "k": "lyrel.ast_diff",
                    "p": {
                        "path": "src/lib.rs",
                        "old_text": "pub fn add(a: i32, b: i32) -> i32 { a + b }\n",
                        "new_text": format!("pub fn add(a: i32, b: i32) -> i32 {{ {new_expr} }}\n")
                    }
                }]
            }
        }),
    }
}

fn frame_ops(seq: u64, ops: Value) -> SurfaceFrame {
    SurfaceFrame::Ops {
        surface_id: "sf".into(),
        seq,
        payload: json!({
            "op": "frame",
            "s": seq,
            "ops": ops,
        }),
    }
}

#[test]
fn safe_tsp_kinds_mirror_narrowed_protocol_whitelist_and_filter_plugin_nodes() {
    let expected: &[&str] = &[
        "col",
        "row",
        "card",
        "section",
        "rule",
        "spacer",
        "text",
        "md",
        "code",
        "diff",
        "ansi",
        "rows",
        "kv",
        "stats",
        "table",
        "badge",
        "kbd",
        "icon",
        "image",
        "list",
        "item",
        "tabs",
        "picker",
        "spinner",
        "shimmer",
        "elapsed",
        "progress",
        "meter",
        "effort",
        "editor",
        "input",
        "button",
        "status",
        "seg",
        "toast",
        "overlay",
        "tool",
        "agent",
        "checklist",
        "block",
        "buttons",
        "scroll",
        "message",
        "el",
        "lyrel.ast_diff",
        "lyrel.markdown",
    ];
    assert_eq!(
        SAFE_TSP_KINDS, expected,
        "client SAFE_TSP_KINDS must mirror lyrel-tsp::protocol::SAFE_KINDS"
    );

    let raw_nodes = vec![
        json!({
            "id": "root",
            "k": "card",
            "p": { "title": "Core card" },
            "c": [
                { "id": "ok-md", "k": "md", "p": { "text": "Hello" } },
                { "id": "ok-diff", "k": "lyrel.ast_diff", "p": { "path": "src/lib.rs" } },
                { "id": "no-web", "k": "web", "p": { "url": "https://evil.example" } },
                { "id": "no-avatar", "k": "avatar", "p": { "label": "A" } },
                { "id": "no-menu", "k": "menu", "p": { "label": "Menu" } }
            ]
        }),
        json!({ "id": "no-media", "k": "media", "p": {} }),
        json!({ "id": "no-chart", "k": "chart", "p": { "label": "Chart" } }),
        json!({ "id": "no-tree", "k": "tree", "p": { "label": "Tree" } }),
        json!({ "id": "no-questions", "k": "questions", "p": { "label": "Q" } }),
    ];
    let safe = parse_safe_plugin_nodes(&raw_nodes);
    assert_eq!(safe.len(), 1, "uncrafted top-level kinds must be filtered");
    let child_ids: Vec<&str> = safe[0].c.iter().map(|n| n.id.as_str()).collect();
    assert_eq!(
        child_ids,
        vec!["ok-md", "ok-diff"],
        "uncrafted nested kinds must be filtered without dropping crafted siblings"
    );
}

struct MeasureHarness {
    store: Arc<Mutex<TspSurfaceStore>>,
    events: Arc<Mutex<Vec<(String, Value)>>>,
    measured: Arc<Mutex<Vec<gpui_kit::Bounds<gpui_kit::Pixels>>>>,
}

impl Render for MeasureHarness {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let measured = self.measured.clone();
        let events = self.events.clone();
        let sink: SurfaceEventSink = Arc::new(move |sf, ev| {
            events.lock().unwrap().push((sf, ev));
        });
        let store = self.store.lock().unwrap().clone();
        div()
            .w(px(800.0))
            .flex()
            .flex_col()
            .child(render_tsp_surfaces(
                &store, true, false, sink, None, None, cx,
            ))
            .on_children_prepainted(move |bounds, _, _| {
                *measured.lock().unwrap() = bounds;
            })
    }
}

#[gpui_kit::test]
fn unknown_runtime_kinds_render_text_fallback_without_dropping_sibling_nodes(
    cx: &mut TestAppContext,
) {
    use gpui_kit::{VisualTestContext, test::TestWindowExt as _};

    cx.update(gpui_kit::component::init);
    let events = Arc::new(Mutex::new(Vec::new()));
    let measured = Arc::new(Mutex::new(Vec::new()));
    let mut store = TspSurfaceStore::default();
    store.apply_frame(SurfaceFrame::Ops {
        surface_id: "s-unknown".into(),
        seq: 1,
        payload: json!({
            "op": "open",
            "snapshot": {
                "id": "s-unknown",
                "mode": "flow",
                "title": "Unknown kinds",
                "listen": true,
                "open": true,
                "seq": 1,
                "main": [
                    { "id": "before", "k": "text", "p": { "text": "Before" } },
                    { "id": "after", "k": "text", "p": { "text": "After" } }
                ]
            }
        }),
    });
    let shared_store = Arc::new(Mutex::new(store));

    let window = cx.add_window(|_, _| MeasureHarness {
        store: shared_store.clone(),
        events: events.clone(),
        measured: measured.clone(),
    });
    let mut vcx = VisualTestContext::from_window(window.into(), cx);
    vcx.update(|window, cx| window.render_frame(cx));
    let baseline = measured.lock().unwrap()[0];

    // A program that ignores `hello.kinds` sends uncrafted kinds at runtime,
    // both between existing siblings and appended in a later frame.
    shared_store.lock().unwrap().apply_frame(SurfaceFrame::Ops {
        surface_id: "s-unknown".into(),
        seq: 2,
        payload: json!({
            "op": "frame",
            "s": 2,
            "ops": [
                ["add", "future", "main", "after", {
                    "id": "future",
                    "k": "future.widget",
                    "p": { "label": "Fallback label" },
                    "c": [
                        { "id": "inner", "k": "text", "p": { "text": "Inner child" } }
                    ]
                }],
                ["add", "late-unknown", "main", null, {
                    "id": "late-unknown",
                    "k": "chart",
                    "p": { "value": "42%" },
                    "c": [
                        { "id": "late-child", "k": "badge", "p": { "text": "Live" } }
                    ]
                }]
            ]
        }),
    });

    let store = shared_store.lock().unwrap();
    let surface = &store.surfaces()["s-unknown"];
    let ids: Vec<&str> = surface.main.iter().map(|n| n.id.as_str()).collect();
    assert_eq!(
        ids,
        vec!["before", "future", "after", "late-unknown"],
        "runtime surface tree must preserve unknown kinds and their siblings in order"
    );
    drop(store);

    vcx.update(|window, cx| window.render_frame(cx));
    let with_fallback = measured.lock().unwrap()[0];
    assert!(
        with_fallback.size.height > baseline.size.height + px(40.0),
        "unknown kinds and their children must lay out and paint gently alongside siblings \
         (baseline: {baseline:?}, with fallback: {with_fallback:?})"
    );
    assert!(
        events.lock().unwrap().is_empty(),
        "passive fallback rendering must not emit interaction events"
    );
}
