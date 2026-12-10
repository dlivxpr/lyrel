use std::sync::{Arc, Mutex};

use gpui_kit::{
    AppContext as _, Context, IntoElement, Pixels, Render, Styled as _, TestAppContext, Window,
    div, px, test::TestWindowExt as _,
};
use lyrel_wire::patch::{PatchApplyResult, PatchApplyStatus, PatchBaseline, SensitivePathWarning};
use lyrel_wire::push::SurfaceFrame;
use serde_json::json;

use super::patch::{PatchCardState, compute_ast_diff_summary, parse_ast_diff_request};
use super::render::{SurfaceFonts, apply_node_font, wire_click_action};
use super::store::{FlowActionSink, SAFE_TSP_KINDS, SurfaceFont};
use super::*;

struct SurfaceHarness {
    store: TspSurfaceStore,
    controlling: bool,
    events: Arc<Mutex<Vec<(String, Value)>>>,
    painted: Arc<Mutex<Vec<(String, u64)>>>,
}

impl Render for SurfaceHarness {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let events = self.events.clone();
        let sink: SurfaceEventSink = Arc::new(move |sf, ev| {
            events.lock().unwrap().push((sf, ev));
        });
        let paintable = self.store.paintable_seqs();
        let painted = self.painted.clone();
        painted.lock().unwrap().extend(paintable);
        render_tsp_surfaces(
            &self.store,
            self.controlling,
            false,
            sink,
            None,
            None,
            &TspHostEnv::default(),
            window,
            cx,
        )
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
    cx.update(|cx| store.prepare_node_views(cx));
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
        env: &TspHostEnv::default(),
        window_focused: None,
        theme: &theme,
        line_height: px(20.0),
        fonts: SurfaceFonts {
            base: "Test Sans".into(),
            mono: "Test Mono".into(),
        },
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
            window.within("tsp-sf-tabs-1").click(1, cx);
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

#[gpui_kit::test]
fn standard_md_renders_rich_markdown_and_enforces_safety_filter(cx: &mut TestAppContext) {
    use gpui_kit::base::test_support;
    use gpui_kit::test::{TestEventExt as _, TestWindowExt as _};
    use gpui_kit::{AppContext as _, MouseButton, VisualTestContext, point};

    lyrel_ui_base::config::pin_test_config_dir();
    cx.update(gpui_kit::init);
    cx.update(|cx| {
        cx.set_global(lyrel_ui_base::config::Config(
            lyrel_foundation::core::config::Config::default(),
        ));
    });

    let markdown = concat!(
        "# Title\n\n",
        "- item one\n- item two\n\n",
        "> quoted wisdom\n\n",
        "| Col A | Col B |\n| --- | --- |\n| cell 1 | cell 2 |\n\n",
        "Inline `let x = 1;`.\n\n",
        "[safe link](https://example.com/docs)\n\n",
        "[bad link](javascript:alert(1))\n\n",
        "```rust\nfn main() { println!(\"hi\"); }\n```\n\n",
        "<script>alert(\"xss\")</script>\n\n",
        "![tracker](https://evil.example/track.png)\n",
    );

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
                    "id": "md-1",
                    "k": "md",
                    "p": { "text": markdown }
                }]
            }
        }),
    });

    let events = Arc::new(Mutex::new(Vec::new()));
    let painted = Arc::new(Mutex::new(Vec::new()));
    let window = cx.add_window(|window, cx| {
        let harness = cx.new(|_| SurfaceHarness {
            store,
            controlling: true,
            events,
            painted,
        });
        gpui_kit::component::Root::new(harness, window, cx)
    });
    let mut vcx = VisualTestContext::from_window(window.into(), cx);
    vcx.run_until_parked();

    let painted_texts = vcx.update(|window, cx| {
        window.render_frame(cx);
        test_support::texts(window)
            .into_iter()
            .map(|snap| (snap.text().to_owned(), snap.is_alternative(), snap.bounds()))
            .collect::<Vec<_>>()
    });

    let all_text = painted_texts
        .iter()
        .map(|(t, _, _)| t.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    for expected in [
        "Title",
        "item one",
        "item two",
        "quoted wisdom",
        "Col A",
        "cell 2",
        "let x = 1;",
        "safe link",
        "bad link",
        "fn main()",
    ] {
        assert!(
            all_text.contains(expected),
            "expected standard md to render {expected:?}, got:\n{all_text}"
        );
    }
    assert!(
        all_text.contains("<script>alert(\"xss\")</script>"),
        "unsafe HTML must be shown literally, got:\n{all_text}"
    );
    assert!(
        !painted_texts.iter().any(|(_, alt, _)| *alt),
        "remote images must be blocked, not painted as images or broken-image alt text"
    );

    let safe_bounds = painted_texts
        .iter()
        .find(|(t, _, _)| t.starts_with("safe link"))
        .map(|(_, _, b)| *b)
        .expect("safe link text painted");
    let bad_bounds = painted_texts
        .iter()
        .find(|(t, _, _)| t.starts_with("bad link"))
        .map(|(_, _, b)| *b)
        .expect("neutralized link text painted");

    vcx.update(|window, cx| {
        let center = point(
            safe_bounds.origin.x + gpui_kit::px(4.),
            safe_bounds.origin.y + safe_bounds.size.height / 2.,
        );
        window.pointer_move(center, None, cx);
        window.pointer_down(center, MouseButton::Left, cx);
        window.pointer_up(center, MouseButton::Left, cx);
    });
    vcx.run_until_parked();
    assert_eq!(
        vcx.opened_url().as_deref(),
        Some("https://example.com/docs"),
        "safe https link should open in the system browser"
    );

    vcx.update(|_window, cx| {
        cx.set_global(lyrel_ui_base::config::Config(
            lyrel_foundation::core::config::Config {
                external_link_policy: lyrel_foundation::core::config::ExternalLinkPolicy::Always,
                ..Default::default()
            },
        ))
    });
    vcx.update(|window, cx| {
        let center = point(
            bad_bounds.origin.x + gpui_kit::px(4.),
            bad_bounds.origin.y + bad_bounds.size.height / 2.,
        );
        window.pointer_move(center, None, cx);
        window.pointer_down(center, MouseButton::Left, cx);
        window.pointer_up(center, MouseButton::Left, cx);
    });
    vcx.run_until_parked();
    assert_eq!(
        vcx.opened_url().as_deref(),
        Some("https://example.com/docs"),
        "unsafe javascript: link must be neutralized and never opened"
    );
}

#[gpui_kit::test]
fn standard_code_and_diff_render_highlighted_and_strictly_read_only(cx: &mut TestAppContext) {
    use gpui_kit::base::test_support;
    use gpui_kit::test::TestWindowExt as _;
    use gpui_kit::{AppContext as _, VisualTestContext, accesskit::Role};

    lyrel_ui_base::config::pin_test_config_dir();
    cx.update(gpui_kit::init);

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
                        "id": "code-1",
                        "k": "code",
                        "p": {
                            "lang": "rust",
                            "path": "src/main.rs",
                            "numbers": true,
                            "text": "fn main() {\n    let answer = 42;\n    println!(\"{answer}\");\n}\n"
                        }
                    },
                    {
                        "id": "diff-1",
                        "k": "diff",
                        "p": {
                            "path": "src/lib.rs",
                            "lang": "rust",
                            "text": "@@ -1,3 +1,3 @@\n fn greet() {\n-    println!(\"old\");\n+    println!(\"new\");\n }\n"
                        }
                    },
                    {
                        "id": "diff-2",
                        "k": "diff",
                        "p": {
                            "text": "--- a/src/a.rs\n+++ b/src/a.rs\n@@ -1 +1 @@\n-old_line\n+new_line\n"
                        }
                    }
                ]
            }
        }),
    });

    cx.update(|cx| store.prepare_node_views(cx));
    assert!(
        store.diff_view("sf", "diff-1").is_some(),
        "bare hunk diff must materialize a native DiffState"
    );
    assert!(
        store.diff_view("sf", "diff-2").is_some(),
        "unified diff with file headers must materialize a native DiffState"
    );
    let events = Arc::new(Mutex::new(Vec::new()));
    let painted = Arc::new(Mutex::new(Vec::new()));
    let window = cx.add_window(|window, cx| {
        let harness = cx.new(|_| SurfaceHarness {
            store: store.clone(),
            controlling: true,
            events: events.clone(),
            painted,
        });
        gpui_kit::component::Root::new(harness, window, cx)
    });
    let mut vcx = VisualTestContext::from_window(window.into(), cx);
    vcx.run_until_parked();

    let misses_after_first_frame = vcx.update(|window, cx| {
        window.render_frame(cx);
        store.code_highlight_misses()
    });
    let all_text = vcx.update(|window, cx| {
        for _ in 0..4 {
            window.render_frame(cx);
        }
        let snapshots = test_support::snapshots(window);
        for id in ["tsp-sf-code-1", "tsp-sf-diff-1", "tsp-sf-diff-2"] {
            let snap = window.find(id);
            assert!(snap.bounds().size.height > px(0.), "{id} must have height");
            let scoped: Vec<_> = snapshots
                .iter()
                .filter(|s| s.path().iter().any(|p| p == &gpui_kit::ElementId::from(id)))
                .collect();
            if id.starts_with("tsp-sf-diff-") {
                assert!(
                    scoped
                        .iter()
                        .any(|s| s.path().last() == Some(&gpui_kit::ElementId::from("diff-body"))),
                    "{id} must render the native virtualized Diff body"
                );
            }
            for descendant in scoped
                .into_iter()
                .filter(|s| s.role() == Some(Role::Button))
            {
                let label = format!(
                    "{} {}",
                    descendant.label().unwrap_or_default(),
                    descendant.description().unwrap_or_default()
                )
                .to_ascii_lowercase();
                for write_word in ["apply", "approve", "write", "resolve", "save"] {
                    assert!(
                        !label.contains(write_word),
                        "standard TSP diff/code must not expose write/apply action {label:?}"
                    );
                }
            }
        }
        let diff1 = store.diff_view("sf", "diff-1").unwrap().state().read(cx);
        assert_eq!(diff1.files().len(), 1);
        assert_eq!(diff1.files()[0].path().as_ref(), "src/lib.rs");
        assert_eq!(
            (diff1.files()[0].additions(), diff1.files()[0].deletions()),
            (1, 1)
        );
        let diff2 = store.diff_view("sf", "diff-2").unwrap().state().read(cx);
        assert_eq!(diff2.files()[0].path().as_ref(), "src/a.rs");
        test_support::texts(window)
            .into_iter()
            .map(|t| t.text().to_owned())
            .collect::<Vec<_>>()
            .join("\n")
    });

    for expected in [
        "src/main.rs",
        "fn main()",
        "let answer = 42;",
        "println!(\"{answer}\");",
    ] {
        assert!(
            all_text.contains(expected),
            "expected highlighted code/diff to paint {expected:?}, got:\n{all_text}"
        );
    }
    for forbidden in ["Apply Patch", "Approve", "Resolve conflict"] {
        assert!(
            !all_text.contains(forbidden),
            "standard TSP diff must stay strictly read-only (found {forbidden:?})"
        );
    }
    assert_eq!(
        store.code_highlight_misses(),
        misses_after_first_frame,
        "repeated GPUI render passes must reuse cached syntax highlights"
    );

    vcx.update(|window, cx| {
        window.click("tsp-sf-code-1", cx);
        window.click("tsp-sf-diff-1", cx);
        window.click("tsp-sf-diff-2", cx);
    });
    vcx.run_until_parked();
    assert!(
        events.lock().unwrap().is_empty(),
        "read-only code/diff nodes must never emit SURFACE events"
    );
    assert_eq!(store.patch_state("sf", "diff-1"), &PatchCardState::Idle);
}

#[test]
fn parse_tsp_diff_files_handles_all_tsp_diff_shapes() {
    use super::code_view::parse_diff_files;

    let node = |props: Value| RenderedNode {
        id: "d".into(),
        k: "diff".into(),
        p: serde_json::from_value(props).unwrap(),
        c: Vec::new(),
    };

    let (files, _) = parse_diff_files(&node(json!({
        "path": "src/lib.rs",
        "text": "--- a/src/lib.rs\n+++ b/src/lib.rs\n@@ -1 +1 @@\n-a\n+b\n"
    })))
    .expect("full unified diff");
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].path().as_ref(), "src/lib.rs");

    let (files, _) = parse_diff_files(&node(json!({
        "text": "diff --git a/src/x.rs b/src/x.rs\nindex 111..222 100644\n--- a/src/x.rs\n+++ b/src/x.rs\n@@ -1 +1 @@\n-a\n+b\n"
    })))
    .expect("git diff");
    assert_eq!(files.len(), 1);

    let (files, _) = parse_diff_files(&node(json!({
        "path": "src/bare.rs",
        "text": "@@ -1,2 +1,2 @@\n-old\n+new\n"
    })))
    .expect("bare hunk");
    assert_eq!(files[0].path().as_ref(), "src/bare.rs");

    let (files, _) = parse_diff_files(&node(json!({
        "path": "src/structured.rs",
        "lang": "rust",
        "hunks": [{ "oldStart": 3, "newStart": 3, "lines": ["-old", "+new"] }]
    })))
    .expect("structured hunks");
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].language().as_ref(), "rust");

    assert!(parse_diff_files(&node(json!({ "text": "not a diff at all" }))).is_none());
}

#[gpui_kit::test]
fn native_display_components_render_in_light_and_dark_themes(cx: &mut TestAppContext) {
    use gpui_kit::base::test_support;
    use gpui_kit::component::{Theme, ThemeMode};
    use gpui_kit::test::TestWindowExt as _;
    use gpui_kit::{AppContext as _, VisualTestContext};

    lyrel_ui_base::config::pin_test_config_dir();
    cx.update(gpui_kit::init);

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
                    {"id": "kbd-1", "k": "kbd", "p": {"keys": ["ctrl", "shift", "K"]}},
                    {"id": "badge-1", "k": "badge", "p": {"text": "Stable", "tone": "success", "icon": "check"}},
                    {"id": "badge-2", "k": "badge", "p": {"count": 7, "tone": "danger"}},
                    {"id": "seg-1", "k": "seg", "p": {"text": "main", "icon": "git-branch"}},
                    {"id": "pua-1", "k": "text", "p": {"spans": [{"t": "\u{E0A0}\u{F012C}", "s": "icon"}]}},
                    {"id": "spin-1", "k": "spinner", "p": {"label": "Loading…"}},
                    {"id": "shim-1", "k": "shimmer", "p": {"text": "Thinking…"}},
                    {"id": "prog-1", "k": "progress", "p": {"value": 0.5, "label": "Halfway"}},
                    {"id": "meter-1", "k": "meter", "p": {"value": 0.95, "max": 1.0, "label": "CPU", "total": "95%", "thresholds": {"warn": 0.75, "bad": 0.9}}},
                    {"id": "toast-1", "k": "toast", "p": {"text": "Saved", "tone": "success"}},
                    {"id": "icon-1", "k": "icon", "p": {"name": "lightbulb", "tone": "warning", "title": "Tip"}},
                    {"id": "kv-1", "k": "kv", "p": {"items": [{"k": "Model", "v": "kimi"}, {"k": "Tokens", "v": "120"}]}},
                    {"id": "chk-1", "k": "el", "p": {"tag": "input", "type": "checkbox", "checked": false, "value": "a", "name": "opts"}},
                    {"id": "rad-1", "k": "el", "p": {"tag": "input", "type": "radio", "checked": true, "value": "r1", "name": "grp"}},
                    {"id": "rad-2", "k": "el", "p": {"tag": "input", "type": "radio", "checked": false, "value": "r2", "name": "grp"}},
                    {"id": "rule-1", "k": "rule", "p": {}}
                ]
            }
        }),
    });
    cx.update(|cx| store.prepare_node_views(cx));

    for dark in [false, true] {
        let events = Arc::new(Mutex::new(Vec::new()));
        let painted = Arc::new(Mutex::new(Vec::new()));
        let window = cx.add_window(|window, cx| {
            Theme::change(
                if dark {
                    ThemeMode::Dark
                } else {
                    ThemeMode::Light
                },
                Some(window),
                cx,
            );
            let harness = cx.new(|_| SurfaceHarness {
                store: store.clone(),
                controlling: true,
                events: events.clone(),
                painted,
            });
            gpui_kit::component::Root::new(harness, window, cx)
        });
        let mut vcx = VisualTestContext::from_window(window.into(), cx);
        vcx.run_until_parked();

        vcx.update(|window, cx| {
            window.render_frame(cx);
            window.hover("tsp-sf-icon-1", cx);
        });
        vcx.executor()
            .advance_clock(std::time::Duration::from_secs(1));
        vcx.run_until_parked();
        vcx.update(|window, cx| {
            window.render_frame(cx);
            let popover_bg: gpui_kit::Background = cx.theme().tokens.popover.into();
            assert!(
                window
                    .painted_quads()
                    .iter()
                    .any(|quad| quad.background == popover_bg),
                "hovering an icon with `title` must paint the native Tooltip popover in dark={dark}"
            );
        });

        let joined = vcx.update(|window, cx| {
            use gpui_kit::ScrollDelta;
            use gpui_kit::{point, px};
            store
                .flow_scroll_handle()
                .set_offset(point(px(0.0), px(0.0)));
            window.render_frame(cx);
            window.render_frame(cx);
            assert_eq!(cx.theme().mode.is_dark(), dark);
            let mut texts = Vec::new();
            for id in [
                "kbd-1", "badge-1", "badge-2", "seg-1", "pua-1", "spin-1", "shim-1", "prog-1",
                "meter-1", "toast-1", "icon-1",
            ] {
                let snap = window.find(format!("tsp-sf-{id}"));
                assert!(
                    snap.visible(),
                    "{id} must be visible above the fold in dark={dark}"
                );
            }
            texts.extend(
                test_support::texts(window)
                    .into_iter()
                    .map(|t| t.text().to_owned()),
            );
            window.scroll(
                format!("tsp-surfaces-root-{}", store.scope_id),
                ScrollDelta::Pixels(point(px(0.), px(-400.))),
                cx,
            );
            window.render_frame(cx);
            for id in ["kv-1", "chk-1", "rad-1", "rad-2", "rule-1"] {
                let snap = window.find(format!("tsp-sf-{id}"));
                assert!(snap.visible(), "{id} must scroll into view in dark={dark}");
            }
            texts.extend(
                test_support::texts(window)
                    .into_iter()
                    .map(|t| t.text().to_owned()),
            );
            texts.join("\n")
        });

        for expected in [
            "Stable",
            "main",
            "\u{E0A0}\u{F012C}",
            "Loading…",
            "Thinking…",
            "Halfway",
            "CPU",
            "95%",
            "Saved",
            "Model",
            "kimi",
            "Tokens",
            "120",
        ] {
            assert!(
                joined.contains(expected),
                "expected native widget text {expected:?} in dark={dark}, got:\n{joined}"
            );
        }
        for hardcoded_glyph in ["💡", "📄", "📁", "🔒", "◉", "○", "☑", "☐", "⠋"] {
            assert!(
                !joined.contains(hardcoded_glyph),
                "hand-rolled glyph {hardcoded_glyph} must not appear in dark={dark}"
            );
        }

        vcx.update(|window, cx| {
            window.click("tsp-sf-chk-1", cx);
            window.click("tsp-sf-rad-2", cx);
        });
        vcx.run_until_parked();
        let recorded = events.lock().unwrap();
        assert!(
            recorded
                .iter()
                .any(|(_, ev)| ev["id"] == "chk-1" && ev["checked"] == true),
            "native Checkbox must emit change event in dark={dark}: {recorded:?}"
        );
        assert!(
            recorded
                .iter()
                .any(|(_, ev)| ev["id"] == "rad-2" && ev["checked"] == true),
            "native Radio must emit change event in dark={dark}: {recorded:?}"
        );
    }
}

#[test]
fn pua_icon_spans_prefer_nerd_font_and_fall_back_to_readable_unicode() {
    use super::widgets::resolve_pua_icon_text;

    // When the terminal font stack covers the PUA codepoints, keep the original glyphs.
    let nerd = "\u{E0A0} main \u{F012C}";
    assert_eq!(resolve_pua_icon_text(nerd, |_| true), nerd);

    // When unavailable, degrade to readable Unicode without tofu boxes.
    assert_eq!(resolve_pua_icon_text(nerd, |_| false), "⎇ main ✓");
    assert_eq!(
        resolve_pua_icon_text("\u{F0636}\u{F0312}\u{F067A}", |_| false),
        "⇧⇥$"
    );
    assert_eq!(resolve_pua_icon_text("a\u{E999}b", |_| false), "ab");
    assert_eq!(resolve_pua_icon_text("plain", |_| false), "plain");
}

struct ScrollHarness {
    store: TspSurfaceStore,
    controlling: bool,
    height: Pixels,
    width: Pixels,
    env: TspHostEnv,
    events: Arc<Mutex<Vec<(String, Value)>>>,
}

impl Render for ScrollHarness {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let events = self.events.clone();
        let sink: SurfaceEventSink = Arc::new(move |sf, ev| {
            events.lock().unwrap().push((sf, ev));
        });
        let entity = cx.entity().downgrade();
        let flow_sink: FlowActionSink = Arc::new(move |action, cx| {
            let _ = entity.update(cx, |this, cx| {
                let emitted = this.store.apply_flow_action(action, this.controlling);
                this.events.lock().unwrap().extend(emitted);
                cx.notify();
            });
        });
        gpui_kit::div()
            .w(self.width)
            .h(self.height)
            .flex()
            .flex_col()
            .child(render_tsp_surfaces_with_fold(
                &self.store,
                self.controlling,
                false,
                sink,
                None,
                None,
                None,
                Some(flow_sink),
                &self.env,
                window,
                cx,
            ))
    }
}

fn open_scroll_harness(
    cx: &mut TestAppContext,
    store: TspSurfaceStore,
) -> (gpui_kit::Entity<ScrollHarness>, gpui_kit::VisualTestContext) {
    open_scroll_harness_with(cx, store, true, px(240.0))
}

fn open_scroll_harness_with(
    cx: &mut TestAppContext,
    store: TspSurfaceStore,
    controlling: bool,
    height: Pixels,
) -> (gpui_kit::Entity<ScrollHarness>, gpui_kit::VisualTestContext) {
    use gpui_kit::VisualTestContext;

    cx.update(gpui_kit::init);
    let events = Arc::new(Mutex::new(Vec::new()));
    let view = cx.new(|_| ScrollHarness {
        store,
        controlling,
        height,
        width: px(480.0),
        env: TspHostEnv::default(),
        events,
    });
    let window =
        cx.add_window(|window, cx| gpui_kit::component::Root::new(view.clone(), window, cx));
    let mut vcx = VisualTestContext::from_window(window.into(), cx);
    vcx.run_until_parked();
    vcx.update(|window, cx| window.render_frame(cx));
    (view, vcx)
}

fn apply_harness_frame(
    view: &gpui_kit::Entity<ScrollHarness>,
    vcx: &mut gpui_kit::VisualTestContext,
    frame: SurfaceFrame,
) {
    view.update(&mut vcx.cx, |harness, cx| {
        harness.store.apply_frame(frame);
        cx.notify();
    });
    vcx.run_until_parked();
    vcx.update(|window, cx| {
        window.render_frame(cx);
        window.render_frame(cx);
    });
}

#[gpui_kit::test]
fn scroll_and_reveal_ops_drive_store_owned_main_and_flow_scroll_handles(cx: &mut TestAppContext) {
    use gpui_kit::test::TestWindowExt as _;

    let mut store = TspSurfaceStore::default();
    let rows: Vec<Value> = (0..20)
        .map(|i| {
            json!({
                "id": format!("row-{i}"),
                "k": "row",
                "c": [
                    {"id": format!("label-{i}"), "k": "text", "p": {"text": format!("Row {i}")}},
                    {"id": format!("gap-{i}"), "k": "spacer", "p": {"size": "xl"}}
                ]
            })
        })
        .collect();
    store.apply_frame(SurfaceFrame::Ops {
        surface_id: "s-scroll".into(),
        seq: 1,
        payload: json!({
            "op": "open",
            "snapshot": {
                "id": "s-scroll",
                "mode": "inline",
                "title": "Scrollable",
                "open": true,
                "seq": 1,
                "main": rows,
            }
        }),
    });

    let scope = store.scope_id;
    let (view, mut vcx) = open_scroll_harness(cx, store);
    let main_handle = vcx.update(|_, cx| view.read(cx).store.main_scroll_handle("s-scroll"));
    assert_eq!(main_handle.offset().y, px(0.0));
    assert!(
        main_handle.max_offset().y > px(200.0),
        "20 tall rows must overflow the 240px harness viewport: {:?}",
        main_handle.max_offset()
    );

    // `scroll` to the end pins the container to its maximum offset and reveals the last row.
    apply_harness_frame(
        &view,
        &mut vcx,
        frame_ops_for("s-scroll", 2, json!([["scroll", "main", "end"]])),
    );
    assert_eq!(main_handle.offset().y, -main_handle.max_offset().y);
    vcx.update(|window, _cx| {
        let viewport = window.find("tsp-region-main-s-scroll").bounds();
        let last = window.find("tsp-s-scroll-row-19").bounds();
        assert!(
            last.bottom() <= viewport.bottom() + px(1.0) && last.top() >= viewport.top(),
            "row-19 must be visible at the end of main: {last:?} vs {viewport:?}"
        );
    });

    // `scroll` back to the start resets the offset to zero.
    apply_harness_frame(
        &view,
        &mut vcx,
        frame_ops_for("s-scroll", 3, json!([["scroll", "main", "start"]])),
    );
    assert_eq!(main_handle.offset().y, px(0.0));

    // `page-down` and `line-up` move by viewport/line increments.
    apply_harness_frame(
        &view,
        &mut vcx,
        frame_ops_for("s-scroll", 4, json!([["scroll", "main", "page-down"]])),
    );
    let after_page = main_handle.offset().y;
    assert!(after_page < px(0.0) && after_page > -main_handle.max_offset().y);
    apply_harness_frame(
        &view,
        &mut vcx,
        frame_ops_for("s-scroll", 5, json!([["scroll", "main", "line-up"]])),
    );
    assert!(main_handle.offset().y > after_page);

    // `reveal` with `start` aligns the target node's top with the scroller's top
    // (row-8 has enough content below it to reach the top without clamping).
    apply_harness_frame(
        &view,
        &mut vcx,
        frame_ops_for("s-scroll", 6, json!([["reveal", "row-8", "start"]])),
    );
    vcx.update(|window, _cx| {
        let viewport = window.find("tsp-region-main-s-scroll").bounds();
        let target = window.find("tsp-s-scroll-row-8").bounds();
        assert!(
            (target.top() - viewport.top()).abs() <= px(1.0),
            "reveal start must align row-8 to viewport top: {target:?} vs {viewport:?}"
        );
    });

    // `reveal` with `nearest` scrolls an off-screen node above into view.
    apply_harness_frame(
        &view,
        &mut vcx,
        frame_ops_for("s-scroll", 7, json!([["reveal", "row-2", "nearest"]])),
    );
    vcx.update(|window, _cx| {
        let viewport = window.find("tsp-region-main-s-scroll").bounds();
        let target = window.find("tsp-s-scroll-row-2").bounds();
        assert!(
            target.top() >= viewport.top() - px(1.0)
                && target.bottom() <= viewport.bottom() + px(1.0),
            "reveal nearest must bring row-2 fully into view: {target:?} vs {viewport:?}"
        );
    });

    // `reveal` with `end` aligns the target node's bottom with the scroller's bottom.
    apply_harness_frame(
        &view,
        &mut vcx,
        frame_ops_for("s-scroll", 8, json!([["reveal", "row-18", "end"]])),
    );
    vcx.update(|window, _cx| {
        let viewport = window.find("tsp-region-main-s-scroll").bounds();
        let target = window.find("tsp-s-scroll-row-18").bounds();
        assert!(
            (target.bottom() - viewport.bottom()).abs() <= px(1.0),
            "reveal end must align row-18 to viewport bottom: {target:?} vs {viewport:?}"
        );
    });

    // A nested `scroll` node owns its own persistent ScrollHandle and handles scroll/reveal ops.
    let nested_items: Vec<Value> = (0..16)
        .map(|i| json!({"id": format!("n-{i}"), "k": "text", "p": {"text": format!("Nested {i}")}}))
        .collect();
    apply_harness_frame(
        &view,
        &mut vcx,
        frame_ops_for(
            "s-scroll",
            9,
            json!([
                ["add", "nested", "main", "row-0", {
                    "id": "nested",
                    "k": "scroll",
                    "p": {"h": 120},
                    "c": nested_items,
                }],
                ["scroll", "nested", "end"],
            ]),
        ),
    );
    let nested_handle =
        vcx.update(|_, cx| view.read(cx).store.node_scroll_handle("s-scroll", "nested"));
    assert!(nested_handle.max_offset().y > px(0.0));
    assert_eq!(nested_handle.offset().y, -nested_handle.max_offset().y);
    apply_harness_frame(
        &view,
        &mut vcx,
        frame_ops_for("s-scroll", 10, json!([["reveal", "n-2", "start"]])),
    );
    vcx.update(|window, _cx| {
        let viewport = window.find("tsp-s-scroll-nested").bounds();
        let target = window.find("tsp-s-scroll-n-2").bounds();
        assert!(
            (target.top() - viewport.top()).abs() <= px(1.0),
            "reveal inside a nested scroll node must align n-2 to the nested viewport: {target:?} vs {viewport:?}"
        );
    });

    // Closing the inline surface moves its content into the `flow` panel, which owns its own ScrollHandle.
    apply_harness_frame(
        &view,
        &mut vcx,
        SurfaceFrame::Ops {
            surface_id: "s-scroll".into(),
            seq: 11,
            payload: json!({"op": "close", "keep": true}),
        },
    );
    let flow_handle = vcx.update(|_, cx| view.read(cx).store.flow_scroll_handle());
    apply_harness_frame(
        &view,
        &mut vcx,
        frame_ops_for("s-scroll", 12, json!([["reveal", "row-15", "start"]])),
    );
    assert!(
        flow_handle.offset().y < px(0.0),
        "reveal inside a flow card must scroll the flow panel's ScrollHandle"
    );
    vcx.update(|window, _cx| {
        let viewport = window.find(format!("tsp-surfaces-root-{scope}")).bounds();
        let target = window.find("tsp-s-scroll-row-15").bounds();
        assert!(
            target.top() >= viewport.top() - px(1.0) && target.top() < viewport.bottom(),
            "row-15 must be revealed inside the flow panel viewport: {target:?} vs {viewport:?}"
        );
    });
}

fn open_flow_surface(
    store: &mut TspSurfaceStore,
    id: &str,
    anchor: u64,
    open: bool,
    listen: bool,
    tombstone: bool,
    font: &str,
    main: Value,
) {
    store.apply_frame(SurfaceFrame::Ops {
        surface_id: id.into(),
        seq: 1,
        payload: json!({
            "op": "open",
            "snapshot": {
                "id": id,
                "mode": "flow",
                "title": format!("Title {id}"),
                "anchor": anchor,
                "open": open,
                "settled": !open,
                "listen": listen,
                "tombstone": tombstone,
                "font": font,
                "seq": 1,
                "main": main,
            }
        }),
    });
}

#[gpui_kit::test]
fn font_sans_uses_ui_sans_for_prose_and_keeps_code_nodes_monospace(cx: &mut TestAppContext) {
    use gpui_kit::test::TestWindowExt as _;

    cx.update(gpui_kit::init);
    let mut store = TspSurfaceStore::default();
    open_flow_surface(
        &mut store,
        "sf-sans",
        1,
        false,
        false,
        false,
        "sans",
        json!([
            {"id": "prose", "k": "text", "p": {"text": "Prose in UI sans"}},
            {"id": "code-1", "k": "code", "p": {"lang": "rust", "text": "fn main() {}"}},
            {"id": "diff-1", "k": "diff", "p": {"text": "@@ -1 +1 @@\n-a\n+b"}},
            {"id": "ansi-1", "k": "ansi", "p": {"text": "\u{1b}[31mred\u{1b}[0m"}},
            {"id": "rows-1", "k": "rows", "p": {"lines": ["row-a", "row-b"]}},
            {"id": "ed-1", "k": "editor", "p": {"text": "edit", "cursor": 4}},
            {"id": "in-1", "k": "input", "p": {"text": "in", "cursor": 2}},
            {"id": "md-1", "k": "md", "p": {"text": "Prose with `inline` and\n\n```rust\nfn fenced() {}\n```"}},
            {"id": "el-code", "k": "el", "p": {"tag": "code", "text": "el_code()"}}
        ]),
    );
    open_flow_surface(
        &mut store,
        "sf-mono",
        2,
        false,
        false,
        false,
        "mono",
        json!([{"id": "prose-mono", "k": "text", "p": {"text": "Terminal mono"}}]),
    );

    let (view, mut vcx) = open_scroll_harness_with(cx, store, true, px(600.0));
    vcx.update(|_, cx| {
        assert_eq!(
            view.read(cx).store.surfaces()["sf-sans"].font,
            SurfaceFont::Sans
        );
        assert_eq!(
            view.read(cx).store.surfaces()["sf-mono"].font,
            SurfaceFont::Mono
        );
    });

    vcx.update(|window, cx| {
        window.render_frame(cx);
        for id in [
            "tsp-sf-sans-prose",
            "tsp-sf-sans-code-1",
            "tsp-sf-sans-diff-1",
            "tsp-sf-sans-ansi-1",
            "tsp-sf-sans-rows-1",
            "tsp-sf-sans-ed-1",
            "tsp-sf-sans-in-1",
            "tsp-sf-sans-md-1",
            "tsp-sf-mono-prose-mono",
        ] {
            let bounds = window.find(id).bounds();
            assert!(bounds.size.height > px(0.0), "{id} must lay out visibly");
        }

        let sans = SurfaceFonts::for_surface(SurfaceFont::Sans, cx);
        let mono = SurfaceFonts::for_surface(SurfaceFont::Mono, cx);
        assert_eq!(sans.base, cx.theme().font_family);
        assert_eq!(
            sans.mono,
            lyrel_ui_base::presentation::editor_font_family(cx)
        );
        assert_eq!(mono.base, sans.mono);

        let surface = &view.read(cx).store.surfaces()["sf-sans"];
        for node in &surface.main {
            let mut el = apply_node_font(div(), node, &sans);
            let tag = node.p.get("tag").and_then(Value::as_str);
            let expected = match node.k.as_str() {
                "text" | "md" => &sans.base,
                "el" if tag != Some("code") => &sans.base,
                _ => &sans.mono,
            };
            assert_eq!(
                el.style().text.font_family.as_ref(),
                Some(expected),
                "node kind `{}` must resolve to the expected face in a sans surface",
                node.k
            );
        }
        let mono_prose = &view.read(cx).store.surfaces()["sf-mono"].main[0];
        let mut el = apply_node_font(div(), mono_prose, &mono);
        assert_eq!(el.style().text.font_family.as_ref(), Some(&mono.mono));
    });
}

#[gpui_kit::test]
fn flow_surfaces_order_by_anchor_then_id_and_support_collapse_close_and_clear_closed(
    cx: &mut TestAppContext,
) {
    use gpui_kit::test::TestWindowExt as _;

    let mut store = TspSurfaceStore::default();
    for (id, anchor, open, listen, tombstone) in [
        ("z-first", 1, false, false, false),
        ("a-second", 5, false, false, false),
        ("b-third", 5, false, true, false),
        ("m-live", 9, true, true, false),
        ("evicted", 12, false, false, true),
    ] {
        open_flow_surface(
            &mut store,
            id,
            anchor,
            open,
            listen,
            tombstone,
            "sans",
            json!([{"id": "body", "k": "text", "p": {"text": format!("Body {id}")}}]),
        );
    }

    let scope = store.scope_id;
    let (view, mut vcx) = open_scroll_harness_with(cx, store, true, px(500.0));
    vcx.update(|window, cx| {
        window.render_frame(cx);
        let y = |id: String| window.find(id).bounds().origin.y;
        let ordered = [
            y("tsp-surface-z-first".into()),
            y("tsp-surface-a-second".into()),
            y("tsp-surface-b-third".into()),
            y("tsp-surface-m-live".into()),
            y("tsp-tombstone-evicted".into()),
        ];
        assert!(
            ordered.windows(2).all(|w| w[0] < w[1]),
            "flow cards must render in (anchor, surface_id) ascending order: {ordered:?}"
        );

        window.click("tsp-flow-collapse-a-second", cx);
        window.render_frame(cx);
        assert!(window.try_find("tsp-surface-a-second").is_some());
        assert!(window.try_find("tsp-a-second-body").is_none());
        assert!(window.try_find("tsp-z-first-body").is_some());

        window.click(format!("tsp-flow-collapse-all-{scope}"), cx);
        window.render_frame(cx);
        for id in ["z-first", "a-second", "b-third", "m-live"] {
            assert!(
                window.try_find(format!("tsp-{id}-body")).is_none(),
                "Collapse all must collapse every card body ({id})"
            );
        }
        window.click(format!("tsp-flow-collapse-all-{scope}"), cx);
        window.render_frame(cx);
        for id in ["z-first", "a-second", "b-third", "m-live"] {
            assert!(window.try_find(format!("tsp-{id}-body")).is_some());
        }

        window.click("tsp-flow-close-b-third", cx);
        window.render_frame(cx);
        assert!(window.try_find("tsp-surface-b-third").is_none());
        assert_eq!(
            view.read(cx).events.lock().unwrap().as_slice(),
            &[(
                "b-third".into(),
                json!({"ev": "gone", "sf": "b-third", "ids": ["b-third"]})
            )]
        );

        window.click(format!("tsp-flow-clear-closed-{scope}"), cx);
        window.render_frame(cx);
        assert!(window.try_find("tsp-surface-z-first").is_none());
        assert!(window.try_find("tsp-surface-a-second").is_none());
        assert!(window.try_find("tsp-tombstone-evicted").is_none());
        assert!(
            window.try_find("tsp-surface-m-live").is_some(),
            "Clear closed must keep still-open flow surfaces"
        );
    });

    // Read-only observers cannot dismiss cards or emit `gone` events.
    let mut ro_store = TspSurfaceStore::default();
    open_flow_surface(
        &mut ro_store,
        "ro-live",
        1,
        true,
        true,
        false,
        "sans",
        json!([{"id": "ro-body", "k": "text", "p": {"text": "RO"}}]),
    );
    let (_ro_view, mut ro_vcx) = open_scroll_harness_with(cx, ro_store, false, px(400.0));
    ro_vcx.update(|window, cx| {
        window.render_frame(cx);
        window.click("tsp-flow-close-ro-live", cx);
        window.render_frame(cx);
        assert!(window.try_find("tsp-surface-ro-live").is_some());
    });
    ro_vcx.update(|_, cx| {
        assert!(_ro_view.read(cx).events.lock().unwrap().is_empty());
    });
}

#[gpui_kit::test]
fn flow_panel_auto_hides_during_clean_pane_and_restores_cards_and_folds_on_exit(
    cx: &mut TestAppContext,
) {
    use gpui_kit::test::TestWindowExt as _;

    let mut store = TspSurfaceStore::default();
    open_flow_surface(
        &mut store,
        "f-bg",
        2,
        false,
        false,
        false,
        "sans",
        json!([{"id": "body", "k": "text", "p": {"text": "Background card"}}]),
    );
    open_flow_surface(
        &mut store,
        "f-other",
        4,
        false,
        false,
        false,
        "sans",
        json!([{"id": "body", "k": "text", "p": {"text": "Other card"}}]),
    );
    let scope = store.scope_id;
    let (view, mut vcx) = open_scroll_harness_with(cx, store, true, px(400.0));

    vcx.update(|window, cx| {
        window.render_frame(cx);
        assert!(window.try_find(format!("tsp-flow-panel-{scope}")).is_some());
        window.click("tsp-flow-collapse-f-bg", cx);
        window.render_frame(cx);
        assert!(window.try_find("tsp-f-bg-body").is_none());
    });

    // Enter clean-pane mode: the flow panel hides completely.
    apply_harness_frame(
        &view,
        &mut vcx,
        SurfaceFrame::Ops {
            surface_id: "s-clean".into(),
            seq: 1,
            payload: json!({
                "op": "open",
                "snapshot": {
                    "id": "s-clean",
                    "mode": "inline",
                    "open": true,
                    "seq": 1,
                    "main": [{"id": "clean-main", "k": "text", "p": {"text": "Clean pane"}}]
                }
            }),
        },
    );
    vcx.update(|window, cx| {
        window.render_frame(cx);
        assert!(window.try_find(format!("tsp-flow-panel-{scope}")).is_none());
        assert!(
            window
                .try_find(format!("tsp-surfaces-root-{scope}"))
                .is_none()
        );
        assert!(window.try_find("tsp-pane-owner-s-clean").is_some());
        assert!(!view.read(cx).store.has_visible_flow_surfaces());
    });

    // Exit clean-pane mode: the flow panel restores with prior fold state intact.
    apply_harness_frame(
        &view,
        &mut vcx,
        SurfaceFrame::Ops {
            surface_id: "s-clean".into(),
            seq: 2,
            payload: json!({"op": "close", "keep": false}),
        },
    );
    vcx.update(|window, cx| {
        window.render_frame(cx);
        assert!(window.try_find(format!("tsp-flow-panel-{scope}")).is_some());
        assert!(window.try_find("tsp-surface-f-bg").is_some());
        assert!(window.try_find("tsp-surface-f-other").is_some());
        assert!(window.try_find("tsp-f-bg-body").is_none());
        assert!(window.try_find("tsp-f-other-body").is_some());
    });
}

fn frame_ops_for(surface_id: &str, seq: u64, ops: Value) -> SurfaceFrame {
    SurfaceFrame::Ops {
        surface_id: surface_id.into(),
        seq,
        payload: json!({
            "op": "frame",
            "s": seq,
            "ops": ops,
        }),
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
    store: std::rc::Rc<std::cell::RefCell<TspSurfaceStore>>,
    events: Arc<Mutex<Vec<(String, Value)>>>,
    measured: Arc<Mutex<Vec<gpui_kit::Bounds<gpui_kit::Pixels>>>>,
}

impl Render for MeasureHarness {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let measured = self.measured.clone();
        let events = self.events.clone();
        let sink: SurfaceEventSink = Arc::new(move |sf, ev| {
            events.lock().unwrap().push((sf, ev));
        });
        let store = self.store.borrow().clone();
        div()
            .w(px(800.0))
            .flex()
            .flex_col()
            .child(render_tsp_surfaces(
                &store,
                true,
                false,
                sink,
                None,
                None,
                &TspHostEnv::default(),
                window,
                cx,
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
    let shared_store = std::rc::Rc::new(std::cell::RefCell::new(store));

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
    shared_store.borrow_mut().apply_frame(SurfaceFrame::Ops {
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

    let store = shared_store.borrow();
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

const PNG_2X2: &[u8] = &[
    0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00, 0x02, 0x08, 0x06, 0x00, 0x00, 0x00, 0x72, 0xb6, 0x0d,
    0x24, 0x00, 0x00, 0x00, 0x1d, 0x49, 0x44, 0x41, 0x54, 0x78, 0x01, 0x01, 0x12, 0x00, 0xed, 0xff,
    0x00, 0xff, 0x00, 0x00, 0xff, 0x00, 0xff, 0x00, 0xff, 0x00, 0x00, 0x00, 0xff, 0xff, 0xff, 0xff,
    0xff, 0xff, 0x49, 0xc8, 0x09, 0xf7, 0xad, 0xab, 0x56, 0x1b, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45,
    0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
];
const JPEG_2X2: &[u8] = &[
    0xff, 0xd8, 0xff, 0xe0, 0x00, 0x10, 0x4a, 0x46, 0x49, 0x46, 0x00, 0x01, 0x02, 0x00, 0x00, 0x01,
    0x00, 0x01, 0x00, 0x00, 0xff, 0xc0, 0x00, 0x11, 0x08, 0x00, 0x02, 0x00, 0x02, 0x03, 0x01, 0x11,
    0x00, 0x02, 0x11, 0x01, 0x03, 0x11, 0x01, 0xff, 0xdb, 0x00, 0x43, 0x00, 0x08, 0x06, 0x06, 0x07,
    0x06, 0x05, 0x08, 0x07, 0x07, 0x07, 0x09, 0x09, 0x08, 0x0a, 0x0c, 0x14, 0x0d, 0x0c, 0x0b, 0x0b,
    0x0c, 0x19, 0x12, 0x13, 0x0f, 0x14, 0x1d, 0x1a, 0x1f, 0x1e, 0x1d, 0x1a, 0x1c, 0x1c, 0x20, 0x24,
    0x2e, 0x27, 0x20, 0x22, 0x2c, 0x23, 0x1c, 0x1c, 0x28, 0x37, 0x29, 0x2c, 0x30, 0x31, 0x34, 0x34,
    0x34, 0x1f, 0x27, 0x39, 0x3d, 0x38, 0x32, 0x3c, 0x2e, 0x33, 0x34, 0x32, 0xff, 0xdb, 0x00, 0x43,
    0x01, 0x09, 0x09, 0x09, 0x0c, 0x0b, 0x0c, 0x18, 0x0d, 0x0d, 0x18, 0x32, 0x21, 0x1c, 0x21, 0x32,
    0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32,
    0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32,
    0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32,
    0x32, 0xff, 0xc4, 0x00, 0x1f, 0x00, 0x00, 0x01, 0x05, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09,
    0x0a, 0x0b, 0xff, 0xc4, 0x00, 0xb5, 0x10, 0x00, 0x02, 0x01, 0x03, 0x03, 0x02, 0x04, 0x03, 0x05,
    0x05, 0x04, 0x04, 0x00, 0x00, 0x01, 0x7d, 0x01, 0x02, 0x03, 0x00, 0x04, 0x11, 0x05, 0x12, 0x21,
    0x31, 0x41, 0x06, 0x13, 0x51, 0x61, 0x07, 0x22, 0x71, 0x14, 0x32, 0x81, 0x91, 0xa1, 0x08, 0x23,
    0x42, 0xb1, 0xc1, 0x15, 0x52, 0xd1, 0xf0, 0x24, 0x33, 0x62, 0x72, 0x82, 0x09, 0x0a, 0x16, 0x17,
    0x18, 0x19, 0x1a, 0x25, 0x26, 0x27, 0x28, 0x29, 0x2a, 0x34, 0x35, 0x36, 0x37, 0x38, 0x39, 0x3a,
    0x43, 0x44, 0x45, 0x46, 0x47, 0x48, 0x49, 0x4a, 0x53, 0x54, 0x55, 0x56, 0x57, 0x58, 0x59, 0x5a,
    0x63, 0x64, 0x65, 0x66, 0x67, 0x68, 0x69, 0x6a, 0x73, 0x74, 0x75, 0x76, 0x77, 0x78, 0x79, 0x7a,
    0x83, 0x84, 0x85, 0x86, 0x87, 0x88, 0x89, 0x8a, 0x92, 0x93, 0x94, 0x95, 0x96, 0x97, 0x98, 0x99,
    0x9a, 0xa2, 0xa3, 0xa4, 0xa5, 0xa6, 0xa7, 0xa8, 0xa9, 0xaa, 0xb2, 0xb3, 0xb4, 0xb5, 0xb6, 0xb7,
    0xb8, 0xb9, 0xba, 0xc2, 0xc3, 0xc4, 0xc5, 0xc6, 0xc7, 0xc8, 0xc9, 0xca, 0xd2, 0xd3, 0xd4, 0xd5,
    0xd6, 0xd7, 0xd8, 0xd9, 0xda, 0xe1, 0xe2, 0xe3, 0xe4, 0xe5, 0xe6, 0xe7, 0xe8, 0xe9, 0xea, 0xf1,
    0xf2, 0xf3, 0xf4, 0xf5, 0xf6, 0xf7, 0xf8, 0xf9, 0xfa, 0xff, 0xc4, 0x00, 0x1f, 0x01, 0x00, 0x03,
    0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01,
    0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0a, 0x0b, 0xff, 0xc4, 0x00, 0xb5, 0x11, 0x00,
    0x02, 0x01, 0x02, 0x04, 0x04, 0x03, 0x04, 0x07, 0x05, 0x04, 0x04, 0x00, 0x01, 0x02, 0x77, 0x00,
    0x01, 0x02, 0x03, 0x11, 0x04, 0x05, 0x21, 0x31, 0x06, 0x12, 0x41, 0x51, 0x07, 0x61, 0x71, 0x13,
    0x22, 0x32, 0x81, 0x08, 0x14, 0x42, 0x91, 0xa1, 0xb1, 0xc1, 0x09, 0x23, 0x33, 0x52, 0xf0, 0x15,
    0x62, 0x72, 0xd1, 0x0a, 0x16, 0x24, 0x34, 0xe1, 0x25, 0xf1, 0x17, 0x18, 0x19, 0x1a, 0x26, 0x27,
    0x28, 0x29, 0x2a, 0x35, 0x36, 0x37, 0x38, 0x39, 0x3a, 0x43, 0x44, 0x45, 0x46, 0x47, 0x48, 0x49,
    0x4a, 0x53, 0x54, 0x55, 0x56, 0x57, 0x58, 0x59, 0x5a, 0x63, 0x64, 0x65, 0x66, 0x67, 0x68, 0x69,
    0x6a, 0x73, 0x74, 0x75, 0x76, 0x77, 0x78, 0x79, 0x7a, 0x82, 0x83, 0x84, 0x85, 0x86, 0x87, 0x88,
    0x89, 0x8a, 0x92, 0x93, 0x94, 0x95, 0x96, 0x97, 0x98, 0x99, 0x9a, 0xa2, 0xa3, 0xa4, 0xa5, 0xa6,
    0xa7, 0xa8, 0xa9, 0xaa, 0xb2, 0xb3, 0xb4, 0xb5, 0xb6, 0xb7, 0xb8, 0xb9, 0xba, 0xc2, 0xc3, 0xc4,
    0xc5, 0xc6, 0xc7, 0xc8, 0xc9, 0xca, 0xd2, 0xd3, 0xd4, 0xd5, 0xd6, 0xd7, 0xd8, 0xd9, 0xda, 0xe2,
    0xe3, 0xe4, 0xe5, 0xe6, 0xe7, 0xe8, 0xe9, 0xea, 0xf2, 0xf3, 0xf4, 0xf5, 0xf6, 0xf7, 0xf8, 0xf9,
    0xfa, 0xff, 0xda, 0x00, 0x0c, 0x03, 0x01, 0x00, 0x02, 0x11, 0x03, 0x11, 0x00, 0x3f, 0x00, 0xf5,
    0x8f, 0x07, 0xe9, 0x7a, 0x7c, 0xde, 0x09, 0xd0, 0x65, 0x96, 0xc6, 0xd5, 0xe4, 0x7d, 0x3a, 0xdd,
    0x99, 0xda, 0x15, 0x25, 0x89, 0x8d, 0x72, 0x49, 0xc7, 0x26, 0xb4, 0xcc, 0xb0, 0x18, 0x58, 0xe3,
    0x6b, 0x25, 0x4a, 0x29, 0x29, 0x4b, 0xa2, 0xee, 0xfc, 0x8e, 0x49, 0x60, 0xf0, 0xf5, 0x9b, 0xa9,
    0x52, 0x9c, 0x65, 0x29, 0x6a, 0xdb, 0x49, 0xb6, 0xde, 0xed, 0xbe, 0xad, 0xf5, 0x67, 0xff, 0xd9,
];
const WEBP_2X2: &[u8] = &[
    0x52, 0x49, 0x46, 0x46, 0x98, 0x00, 0x00, 0x00, 0x57, 0x45, 0x42, 0x50, 0x56, 0x50, 0x38, 0x4c,
    0x8c, 0x00, 0x00, 0x00, 0x2f, 0x01, 0x40, 0x00, 0x10, 0xcd, 0x55, 0x20, 0x22, 0x02, 0x1e, 0x48,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x80, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x40, 0x00, 0x00, 0x00, 0x0f, 0x44, 0x02, 0x00, 0x00, 0x00, 0x00,
    0xe0, 0xfc, 0x3d, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0xe4, 0x81, 0x48, 0x00, 0x00, 0x00, 0x00, 0x00, 0x9c, 0xff, 0x03, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x80, 0x22, 0xe9, 0x0b, 0x00,
];
const SVG_ICON: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="16" viewBox="0 0 24 16"><rect width="24" height="16" rx="3" fill="#3366ff"/></svg>"##;

fn test_blob_id(tag: &str) -> String {
    format!("{tag:0>64}")
}

#[test]
fn decode_blob_image_decodes_png_jpeg_webp_svg_and_rejects_corrupt_or_external_svg() {
    use super::images::decode_blob_image;
    use gpui_kit::size;

    let png = decode_blob_image(PNG_2X2, Some("image/png")).expect("decode png");
    assert_eq!(png.size(0), size(2.into(), 2.into()));
    // GPUI RenderImage stores straight BGRA; source pixel (0,0) is red RGBA(255,0,0,255).
    assert_eq!(
        &png.as_bytes(0).unwrap()[..4],
        &[0, 0, 255, 255],
        "png pixels must be converted to BGRA"
    );

    let jpeg = decode_blob_image(JPEG_2X2, Some("image/jpeg")).expect("decode jpeg");
    assert_eq!(jpeg.size(0), size(2.into(), 2.into()));
    let jpeg_px = &jpeg.as_bytes(0).unwrap()[..4];
    assert!(
        jpeg_px[2] > 200 && jpeg_px[1] < 70,
        "jpeg red-ish BGRA: {jpeg_px:?}"
    );

    let webp = decode_blob_image(WEBP_2X2, Some("image/webp")).expect("decode webp");
    assert_eq!(webp.size(0), size(2.into(), 2.into()));
    assert_eq!(&webp.as_bytes(0).unwrap()[..4], &[0, 0, 255, 255]);

    // SVG decodes both with explicit MIME and via source sniffing when MIME is absent.
    for mime in [Some("image/svg+xml"), None] {
        let svg = decode_blob_image(SVG_ICON, mime).expect("decode offline svg");
        assert_eq!(svg.size(0), size(24.into(), 16.into()));
        let px = svg.as_bytes(0).unwrap();
        let offset = (16 * 4 + 4) as usize; // pixel (x=1, y=16) is inside rounded rect
        assert_eq!(
            &px[offset..offset + 4],
            &[0xff, 0x66, 0x33, 0xff],
            "#3366ff fill must decode to BGRA [ff, 66, 33, ff]"
        );
    }

    assert!(decode_blob_image(b"\x89PNG\r\n\x1a\ntruncated", Some("image/png")).is_err());
    assert!(
        decode_blob_image(
            b"<svg xmlns=\"http://www.w3.org/2000/svg\"",
            Some("image/svg+xml")
        )
        .is_err()
    );
    let external_svg = br#"<svg xmlns="http://www.w3.org/2000/svg" width="10" height="10"><image href="file:///etc/passwd" width="10" height="10"/></svg>"#;
    assert!(
        decode_blob_image(external_svg, Some("image/svg+xml")).is_err(),
        "SVG external/local-file references must be refused by the offline decoder"
    );
}

#[gpui_kit::test]
fn image_blob_requests_deduplicate_and_cache_evicts_on_delete_replace_close_and_tombstone(
    cx: &mut TestAppContext,
) {
    use super::images::TspImageState;

    cx.update(gpui_kit::component::init);
    let mut store = TspSurfaceStore::default();
    let png_id = test_blob_id("png");
    let jpeg_id = test_blob_id("jpeg");
    let webp_id = test_blob_id("webp");
    let svg_id = test_blob_id("svg");

    store.apply_frame(SurfaceFrame::Ops {
        surface_id: "sf".into(),
        seq: 1,
        payload: json!({
            "op": "open",
            "snapshot": {
                "id": "sf",
                "mode": "flow",
                "open": true,
                "seq": 1,
                "main": [{ "id": "img1", "k": "image", "p": { "src": format!("blob:{png_id}"), "alt": "PNG" } }],
                "dock": [{ "id": "dimg", "k": "image", "p": { "blob": webp_id } }],
                "layer": [{ "id": "limg", "k": "image", "p": { "src": format!("blob:{svg_id}") } }]
            }
        }),
    });

    let requests = store.take_blob_requests();
    assert_eq!(
        requests.len(),
        3,
        "each distinct uncached blob is requested once"
    );
    assert!(
        store.take_blob_requests().is_empty(),
        "in-flight blobs must not be requested again on subsequent frames"
    );

    // Complete PNG; both `src: "blob:..."` and shared references resolve to Ready.
    let png_image = decode_blob_image(PNG_2X2, Some("image/png")).unwrap();
    cx.update(|cx| store.complete_blob(&png_id, Ok(png_image.clone()), cx));
    assert!(matches!(
        store.image_state("sf", "img1"),
        Some(TspImageState::Ready(_))
    ));
    assert_eq!(store.cached_blob_count(), 1);

    store.apply_frame(frame_ops(
        2,
        json!([["add", "img1-copy", "main", null, { "id": "img1-copy", "k": "image", "p": { "blob": png_id } }]]),
    ));
    assert!(
        store.take_blob_requests().is_empty(),
        "a second node referencing an already-cached blob must not refetch"
    );
    assert_eq!(store.cached_blob_count(), 1, "shared blob is decoded once");

    // Updating unrelated props preserves the cached image.
    store.apply_frame(frame_ops(
        3,
        json!([["set", "img1", { "alt": "Updated alt" }]]),
    ));
    assert!(matches!(
        store.image_state("sf", "img1"),
        Some(TspImageState::Ready(_))
    ));
    assert!(store.take_blob_requests().is_empty());

    // Replacing `src` with a new blob invalidates only that node's binding.
    store.apply_frame(frame_ops(
        4,
        json!([["set", "img1", { "src": format!("blob:{jpeg_id}") }]]),
    ));
    assert!(matches!(
        store.image_state("sf", "img1"),
        Some(TspImageState::Loading)
    ));
    let next = store.take_blob_requests();
    assert_eq!(next.len(), 1);
    assert_eq!(next[0].blob_id, jpeg_id);
    assert_eq!(
        store.cached_blob_count(),
        1,
        "img1-copy still references png"
    );

    // Deleting the last referencing node evicts the decoded blob from the cache.
    store.apply_frame(frame_ops(5, json!([["del", "img1-copy"]])));
    assert_eq!(
        store.cached_blob_count(),
        0,
        "unreferenced png must be evicted"
    );

    // Late completion for a deleted node must not resurrect a cache entry.
    let late_id = test_blob_id("late-payload");
    store.apply_frame(frame_ops(
        6,
        json!([["add", "late", "main", null, { "id": "late", "k": "image", "p": { "blob": late_id } }]]),
    ));
    assert_eq!(store.take_blob_requests().len(), 1);
    store.apply_frame(frame_ops(7, json!([["del", "late"]])));
    cx.update(|cx| store.complete_blob(&late_id, Ok(png_image.clone()), cx));
    assert_eq!(
        store.cached_blob_count(),
        0,
        "late blob for removed node is dropped"
    );

    // `close(keep: true)` clears dock/layer images while keeping main images.
    let jpeg_image = decode_blob_image(JPEG_2X2, Some("image/jpeg")).unwrap();
    let webp_image = decode_blob_image(WEBP_2X2, Some("image/webp")).unwrap();
    let svg_image = decode_blob_image(SVG_ICON, Some("image/svg+xml")).unwrap();
    cx.update(|cx| {
        store.complete_blob(&jpeg_id, Ok(jpeg_image), cx);
        store.complete_blob(&webp_id, Ok(webp_image), cx);
        store.complete_blob(&svg_id, Ok(svg_image), cx);
    });
    assert_eq!(store.cached_blob_count(), 3);
    store.apply_frame(SurfaceFrame::Ops {
        surface_id: "sf".into(),
        seq: 8,
        payload: json!({"op": "close", "keep": true}),
    });
    assert!(matches!(
        store.image_state("sf", "img1"),
        Some(TspImageState::Ready(_))
    ));
    assert!(store.image_state("sf", "dimg").is_none());
    assert!(store.image_state("sf", "limg").is_none());
    assert_eq!(store.cached_blob_count(), 1);

    // Tombstoning evicts the remaining main image.
    store.apply_frame(SurfaceFrame::Ops {
        surface_id: "sf".into(),
        seq: 9,
        payload: json!({"op": "tombstone"}),
    });
    assert!(store.image_state("sf", "img1").is_none());
    assert_eq!(store.cached_blob_count(), 0);
}

#[gpui_kit::test]
fn image_cache_enforces_bounded_lru_and_caches_failures_without_refetch_loops(
    cx: &mut TestAppContext,
) {
    use super::images::{TspImageCache, TspImageState};

    cx.update(gpui_kit::component::init);
    let mut cache = TspImageCache::with_limits(2, 1024 * 1024);
    let png = decode_blob_image(PNG_2X2, Some("image/png")).unwrap();
    let webp = decode_blob_image(WEBP_2X2, Some("image/webp")).unwrap();
    let svg = decode_blob_image(SVG_ICON, Some("image/svg+xml")).unwrap();

    let all_nodes = [
        ("n0", test_blob_id("png"), png),
        ("n1", test_blob_id("webp"), webp.clone()),
        ("n2", test_blob_id("svg"), svg),
    ];
    for (idx, (_, id, img)) in all_nodes.iter().enumerate() {
        let main: Vec<Value> = all_nodes[..=idx]
            .iter()
            .map(|(node_id, blob_id, _)| {
                json!({ "id": node_id, "k": "image", "p": { "blob": blob_id } })
            })
            .collect();
        let surface = serde_json::from_value::<super::store::RenderedSurface>(json!({
            "id": "sf",
            "open": true,
            "main": main
        }))
        .unwrap();
        cache.sync_surface(&surface);
        assert_eq!(cache.take_requests().len(), 1);
        cx.update(|cx| cache.complete(id, Ok(img.clone()), cx));
    }
    assert_eq!(
        cache.cached_count(),
        2,
        "LRU cache must stay within max_blobs=2"
    );
    // LRU eviction of a still-referenced blob drops the shared decoded image:
    // the node degrades to the stable failure fallback instead of retaining a
    // strong clone or re-entering the fetch loop.
    assert!(matches!(
        cache.state("sf", "n0"),
        Some(TspImageState::Failed)
    ));
    for idx in 1..3 {
        assert!(matches!(
            cache.state("sf", &format!("n{idx}")),
            Some(TspImageState::Ready(_))
        ));
    }
    assert!(
        cache.take_requests().is_empty(),
        "evicted referenced blobs must not re-enter the fetch loop"
    );

    // Corrupt and missing blobs transition to Failed and never re-request in a loop.
    let corrupt_id = test_blob_id("corrupt");
    let missing_id = test_blob_id("missing");
    let surface = serde_json::from_value::<super::store::RenderedSurface>(json!({
        "id": "sf-err",
        "open": true,
        "main": [
            { "id": "corrupt", "k": "image", "p": { "blob": corrupt_id } },
            { "id": "missing", "k": "image", "p": { "blob": missing_id } }
        ]
    }))
    .unwrap();
    cache.sync_surface(&surface);
    assert_eq!(cache.take_requests().len(), 2);
    assert!(cache.take_requests().is_empty());
    cx.update(|cx| {
        cache.complete(
            &corrupt_id,
            decode_blob_image(b"not an image", Some("image/png")),
            cx,
        );
        cache.complete(&missing_id, Err("unknown blob".into()), cx);
    });
    assert!(matches!(
        cache.state("sf-err", "corrupt"),
        Some(TspImageState::Failed)
    ));
    assert!(matches!(
        cache.state("sf-err", "missing"),
        Some(TspImageState::Failed)
    ));
    assert!(
        cache.take_requests().is_empty(),
        "failed blobs must not retry every frame"
    );

    // Removing the failed nodes releases their negative cache entries too.
    cache.remove_surface("sf-err");
    cache.sync_surface(&surface);
    assert_eq!(
        cache.take_requests().len(),
        2,
        "re-added nodes may retry once after eviction"
    );
}

#[gpui_kit::test]
fn image_cache_eviction_drops_strong_render_image_references(cx: &mut TestAppContext) {
    use super::images::{TspImageCache, TspImageState};

    cx.update(gpui_kit::component::init);
    let mut cache = TspImageCache::with_limits(1, 1024 * 1024);
    let png = decode_blob_image(PNG_2X2, Some("image/png")).unwrap();
    let webp = decode_blob_image(WEBP_2X2, Some("image/webp")).unwrap();
    let baseline = Arc::strong_count(&png);

    let png_id = test_blob_id("strong-png");
    let webp_id = test_blob_id("strong-webp");
    let surface = serde_json::from_value::<super::store::RenderedSurface>(json!({
        "id": "sf-strong",
        "open": true,
        "main": [
            { "id": "n0", "k": "image", "p": { "blob": png_id } },
            { "id": "n1", "k": "image", "p": { "blob": webp_id } }
        ]
    }))
    .unwrap();
    cache.sync_surface(&surface);
    assert_eq!(cache.take_requests().len(), 2);

    cx.update(|cx| cache.complete(&png_id, Ok(png.clone()), cx));
    assert!(
        Arc::strong_count(&png) > baseline,
        "the bounded cache must hold strong references while the blob is cached"
    );

    // Completing a second blob with max_blobs=1 evicts png even though the
    // live node n0 still references it.
    cx.update(|cx| cache.complete(&webp_id, Ok(webp.clone()), cx));
    assert_eq!(cache.cached_count(), 1, "max_blobs=1 must evict png");
    assert!(
        matches!(cache.state("sf-strong", "n0"), Some(TspImageState::Failed)),
        "evicted-but-referenced nodes degrade to the failure fallback"
    );
    assert!(
        matches!(
            cache.state("sf-strong", "n1"),
            Some(TspImageState::Ready(_))
        ),
        "the surviving blob stays renderable"
    );
    assert!(
        cache.take_requests().is_empty(),
        "evicted referenced blobs must not re-enter the fetch loop"
    );

    cx.run_until_parked();
    assert_eq!(
        Arc::strong_count(&png),
        baseline,
        "eviction must drop every strong RenderImage reference even though n0 is live"
    );
}

#[test]
fn caret_anchor_string_resolves_focused_or_first_visible_editor_or_input() {
    let open_with = |main: Value| {
        let mut store = TspSurfaceStore::default();
        store.apply_frame(SurfaceFrame::Ops {
            surface_id: "sf".into(),
            seq: 1,
            payload: json!({
                "op": "open",
                "snapshot": { "id": "sf", "mode": "flow", "open": true, "seq": 1, "main": main }
            }),
        });
        store
    };

    // First visible editor/input in document order wins when nothing is focused.
    let store = open_with(json!([
        { "id": "txt", "k": "text", "p": { "text": "hi" } },
        { "id": "ed-1", "k": "editor", "p": {} },
        { "id": "in-1", "k": "input", "p": {} }
    ]));
    assert_eq!(store.caret_anchor_target("sf").as_deref(), Some("ed-1"));

    // Nested caret nodes are discovered depth-first.
    let store = open_with(json!([
        { "id": "row", "k": "el", "p": {}, "c": [{ "id": "nested-ed", "k": "editor", "p": {} }] }
    ]));
    assert_eq!(
        store.caret_anchor_target("sf").as_deref(),
        Some("nested-ed")
    );

    // Hidden nodes cannot present a caret and are skipped.
    let store = open_with(json!([
        { "id": "ed-hidden", "k": "editor", "p": { "hidden": true } },
        { "id": "in-1", "k": "input", "p": {} }
    ]));
    assert_eq!(store.caret_anchor_target("sf").as_deref(), Some("in-1"));

    // Surfaces without any editor or input resolve to no caret target.
    let store = open_with(json!([{ "id": "txt", "k": "text", "p": { "text": "hi" } }]));
    assert_eq!(store.caret_anchor_target("sf"), None);

    // A focused editor/input wins regardless of document order.
    let mut store = open_with(json!([
        { "id": "ed-1", "k": "editor", "p": {} },
        { "id": "in-1", "k": "input", "p": {} }
    ]));
    store.apply_frame(frame_ops(2, json!([["focus", "in-1"]])));
    assert_eq!(store.caret_anchor_target("sf").as_deref(), Some("in-1"));

    // Focus on a node that cannot present a caret (e.g. a button) is ignored.
    let mut store = open_with(json!([
        { "id": "btn", "k": "el", "p": { "tag": "button", "text": "Go" } },
        { "id": "ed-1", "k": "editor", "p": {} }
    ]));
    store.apply_frame(frame_ops(2, json!([["focus", "btn"]])));
    assert_eq!(store.caret_anchor_target("sf").as_deref(), Some("ed-1"));
}

#[gpui_kit::test]
fn caret_string_anchor_positions_overlay_against_input_node(cx: &mut TestAppContext) {
    use gpui_kit::test::TestWindowExt as _;
    use gpui_kit::{AppContext as _, VisualTestContext};

    lyrel_ui_base::config::pin_test_config_dir();
    cx.update(gpui_kit::init);
    cx.update(|cx| cx.set_reduce_motion(true));

    let mut store = TspSurfaceStore::default();
    store.apply_frame(SurfaceFrame::Ops {
        surface_id: "sf".into(),
        seq: 1,
        payload: json!({
            "op": "open",
            "snapshot": {
                "id": "sf",
                "mode": "inline",
                "listen": true,
                "open": true,
                "seq": 1,
                "main": [{ "id": "inp", "k": "input", "p": { "text": "" } }],
                "layer": [
                    { "id": "ov", "k": "overlay", "p": { "anchor": "caret" }, "c": [
                        { "id": "ov-text", "k": "text", "p": { "text": "Caret menu" } }
                    ] }
                ]
            }
        }),
    });
    let events = Arc::new(Mutex::new(Vec::new()));
    let view = cx.new(|cx| OverlayHarness {
        store,
        controlling: true,
        prior_focus: cx.focus_handle(),
        env: TspHostEnv::default(),
        events,
    });
    let window =
        cx.add_window(|window, cx| gpui_kit::component::Root::new(view.clone(), window, cx));
    let mut vcx = VisualTestContext::from_window(window.into(), cx);
    vcx.run_until_parked();
    vcx.update(|window, cx| {
        // Frame one records node bounds during prepaint; later frames resolve
        // the caret anchor against them.
        window.render_frame(cx);
        window.render_frame(cx);
        window.render_frame(cx);
        let card = window.find("tsp-sf-ov").bounds();
        let input = window.find("tsp-sf-inp").bounds();
        assert!(
            card.origin.x <= input.origin.x + gpui_kit::px(24.0),
            "caret overlay must align horizontally with the input: {card:?} vs {input:?}"
        );
        assert!(
            card.origin.y >= input.origin.y,
            "caret overlay must sit at or below the input row: {card:?} vs {input:?}"
        );
        assert!(
            card.origin.y < input.origin.y + gpui_kit::px(200.0),
            "caret overlay must stay near the input instead of bottom-center fallback: {card:?} vs {input:?}"
        );
    });
}

#[gpui_kit::test]
fn image_nodes_render_native_img_and_keep_omp_alt_loading_and_error_fallbacks(
    cx: &mut TestAppContext,
) {
    use super::images::TspImageState;
    use gpui_kit::{Role, VisualTestContext, test::TestWindowExt as _};

    cx.update(gpui_kit::component::init);
    let mut store = TspSurfaceStore::default();
    let png_id = test_blob_id("png");
    let jpeg_id = test_blob_id("jpeg");
    let webp_id = test_blob_id("webp");
    let svg_id = test_blob_id("svg");
    let missing_id = test_blob_id("missing");
    let corrupt_id = test_blob_id("corrupt");

    store.apply_frame(SurfaceFrame::Ops {
        surface_id: "img-sf".into(),
        seq: 1,
        payload: json!({
            "op": "open",
            "snapshot": {
                "id": "img-sf",
                "mode": "flow",
                "open": true,
                "seq": 1,
                "main": [
                    { "id": "omp-logo", "k": "image", "p": { "builtin": "omp", "alt": "omp mark" } },
                    { "id": "png-img", "k": "image", "p": { "src": format!("blob:{png_id}"), "alt": "Red pixel", "w": 32, "h": 32 } },
                    { "id": "jpeg-img", "k": "image", "p": { "blob": jpeg_id, "alt": "JPEG photo", "w": 40 } },
                    { "id": "webp-img", "k": "image", "p": { "blob": webp_id, "alt": "WebP art", "h": 28 } },
                    { "id": "svg-img", "k": "image", "p": { "src": format!("blob:{svg_id}"), "alt": "Vector badge" } },
                    { "id": "missing-img", "k": "image", "p": { "src": format!("blob:{missing_id}"), "alt": "Missing chart" } },
                    { "id": "corrupt-img", "k": "image", "p": { "blob": corrupt_id, "alt": "Corrupt scan" } }
                ]
            }
        }),
    });

    let events = Arc::new(Mutex::new(Vec::new()));
    let measured = Arc::new(Mutex::new(Vec::new()));
    let shared_store = std::rc::Rc::new(std::cell::RefCell::new(store));
    let window = cx.add_window(|_, _| MeasureHarness {
        store: shared_store.clone(),
        events,
        measured,
    });
    let mut vcx = VisualTestContext::from_window(window.into(), cx);
    vcx.run_until_parked();

    // Loading state renders an accessible placeholder before bytes arrive.
    vcx.update(|window, cx| {
        window.render_frame(cx);
        let loading = window.find("tsp-img-sf-png-img");
        assert_eq!(loading.role(), Some(Role::Image));
        assert_eq!(loading.label(), Some("Red pixel"));
        assert!(
            !matches!(
                shared_store.borrow().image_state("img-sf", "png-img"),
                Some(TspImageState::Ready(_))
            ),
            "image must still be loading before blob completion"
        );
    });

    let png = decode_blob_image(PNG_2X2, Some("image/png")).unwrap();
    let jpeg = decode_blob_image(JPEG_2X2, Some("image/jpeg")).unwrap();
    let webp = decode_blob_image(WEBP_2X2, Some("image/webp")).unwrap();
    let svg = decode_blob_image(SVG_ICON, Some("image/svg+xml")).unwrap();
    vcx.update(|_, cx| {
        let mut guard = shared_store.borrow_mut();
        guard.complete_blob(&png_id, Ok(png), cx);
        guard.complete_blob(&jpeg_id, Ok(jpeg), cx);
        guard.complete_blob(&webp_id, Ok(webp), cx);
        guard.complete_blob(&svg_id, Ok(svg), cx);
        guard.complete_blob(&missing_id, Err("unknown blob".into()), cx);
        guard.complete_blob(&corrupt_id, Err("corrupt image".into()), cx);
    });
    vcx.run_until_parked();
    vcx.update(|window, cx| {
        window.render_frame(cx);
        let png_el = window.find("tsp-img-sf-png-img");
        assert_eq!(png_el.role(), Some(Role::Image));
        assert_eq!(png_el.label(), Some("Red pixel"));
        assert_eq!(f32::from(png_el.bounds().size.width), 32.0);
        assert_eq!(f32::from(png_el.bounds().size.height), 32.0);

        let jpeg_el = window.find("tsp-img-sf-jpeg-img");
        assert_eq!(jpeg_el.role(), Some(Role::Image));
        assert_eq!(f32::from(jpeg_el.bounds().size.width), 40.0);
        assert_eq!(
            f32::from(jpeg_el.bounds().size.height),
            40.0,
            "aspect ratio derives height from width"
        );

        let webp_el = window.find("tsp-img-sf-webp-img");
        assert_eq!(f32::from(webp_el.bounds().size.height), 28.0);
        assert_eq!(f32::from(webp_el.bounds().size.width), 28.0);

        let svg_el = window.find("tsp-img-sf-svg-img");
        assert_eq!(f32::from(svg_el.bounds().size.width), 24.0);
        assert_eq!(f32::from(svg_el.bounds().size.height), 16.0);

        // Missing and corrupt blobs fall back to accessible alt placeholders.
        let missing_el = window.find("tsp-img-sf-missing-img");
        assert_eq!(missing_el.role(), Some(Role::Image));
        assert_eq!(missing_el.label(), Some("Missing chart"));
        let corrupt_el = window.find("tsp-img-sf-corrupt-img");
        assert_eq!(corrupt_el.role(), Some(Role::Image));
        assert_eq!(corrupt_el.label(), Some("Corrupt scan"));

        // builtin: "omp" keeps its π mark without fetching a blob.
        let omp_el = window.find("tsp-img-sf-omp-logo");
        assert_eq!(omp_el.role(), Some(Role::Image));
        assert_eq!(omp_el.label(), Some("omp mark"));
        assert_eq!(f32::from(omp_el.bounds().size.width), 36.0);
        assert_eq!(f32::from(omp_el.bounds().size.height), 36.0);
    });
}

fn open_interaction_window(
    cx: &mut gpui_kit::TestAppContext,
    store: TspSurfaceStore,
    controlling: bool,
) -> (gpui_kit::Entity<ScrollHarness>, gpui_kit::VisualTestContext) {
    open_interaction_window_with_env(cx, store, controlling, TspHostEnv::default())
}

fn open_interaction_window_with_env(
    cx: &mut gpui_kit::TestAppContext,
    store: TspSurfaceStore,
    controlling: bool,
    env: TspHostEnv,
) -> (gpui_kit::Entity<ScrollHarness>, gpui_kit::VisualTestContext) {
    use gpui_kit::{AppContext as _, VisualTestContext};

    lyrel_ui_base::config::pin_test_config_dir();
    cx.update(gpui_kit::init);
    cx.update(|cx| cx.set_reduce_motion(true));
    let events = Arc::new(Mutex::new(Vec::new()));
    let view = cx.new(|_| ScrollHarness {
        store,
        controlling,
        height: px(640.0),
        width: px(720.0),
        env,
        events,
    });
    let window =
        cx.add_window(|window, cx| gpui_kit::component::Root::new(view.clone(), window, cx));
    let mut vcx = VisualTestContext::from_window(window.into(), cx);
    vcx.run_until_parked();
    vcx.update(|window, cx| window.render_frame(cx));
    (view, vcx)
}

fn tool_surface() -> TspSurfaceStore {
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
                        "id": "tool-1",
                        "k": "tool",
                        "p": {
                            "name": "bash",
                            "title": "Run cargo test",
                            "status": "ask",
                            "confirm": "scopes",
                            "ask": {
                                "text": "Allow `cargo test`?",
                                "allow": "Allow",
                                "deny": "Deny",
                                "always": "Always allow",
                                "scopes": [
                                    {"id": "once", "label": "Once"},
                                    {"id": "session", "label": "This session"}
                                ],
                                "scope": "session"
                            }
                        }
                    },
                    {
                        "id": "tool-2",
                        "k": "tool",
                        "p": {
                            "name": "fs",
                            "title": "Delete build artifacts",
                            "status": "ask",
                            "confirm": "card",
                            "ask": {
                                "text": "Delete target/?",
                                "always": false
                            }
                        }
                    }
                ]
            }
        }),
    });
    store
}

#[gpui_kit::test]
fn tool_confirmation_buttons_emit_scoped_actions_only_when_controlling(
    cx: &mut gpui_kit::TestAppContext,
) {
    use gpui_kit::test::TestWindowExt as _;

    let (view, mut vcx) = open_interaction_window(cx, tool_surface(), true);
    vcx.update(|window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window.find("tsp-sf-tool-1").role(),
            Some(gpui_kit::Role::Group),
            "tool confirmation card must expose an accessible group"
        );
        window.click("tsp-tool-allow-sf-tool-1", cx);
        window.click("tsp-tool-scope-sf-tool-1-once", cx);
        window.click("tsp-tool-always-sf-tool-1", cx);
        window.click("tsp-tool-deny-sf-tool-1", cx);

        assert!(
            window.try_find("tsp-tool-always-sf-tool-2").is_none(),
            "ask.always=false must hide the Always button"
        );
        window.click("tsp-tool-allow-sf-tool-2", cx);
        window.click("tsp-tool-deny-sf-tool-2", cx);
    });
    vcx.run_until_parked();

    let recorded = vcx.update(|_, cx| view.read(cx).events.lock().unwrap().clone());
    assert_eq!(
        recorded.as_slice(),
        &[
            (
                "sf".into(),
                json!({"ev": "action", "sf": "sf", "id": "tool-1", "act": "allow", "value": "session"})
            ),
            (
                "sf".into(),
                json!({"ev": "action", "sf": "sf", "id": "tool-1", "act": "always", "value": "once"})
            ),
            (
                "sf".into(),
                json!({"ev": "action", "sf": "sf", "id": "tool-1", "act": "deny", "value": "once"})
            ),
            (
                "sf".into(),
                json!({"ev": "action", "sf": "sf", "id": "tool-2", "act": "allow"})
            ),
            (
                "sf".into(),
                json!({"ev": "action", "sf": "sf", "id": "tool-2", "act": "deny"})
            ),
        ],
        "tool confirmation buttons must emit action events with the selected scope as value"
    );

    // ADR-0008 / ADR-0010: read-only observers never emit interactive TSP events.
    let (ro_view, mut ro_vcx) = open_interaction_window(cx, tool_surface(), false);
    ro_vcx.update(|window, cx| {
        window.render_frame(cx);
        window.click("tsp-tool-allow-sf-tool-1", cx);
        window.click("tsp-tool-scope-sf-tool-1-once", cx);
        window.click("tsp-tool-always-sf-tool-1", cx);
        window.click("tsp-tool-deny-sf-tool-1", cx);
        window.click("tsp-tool-allow-sf-tool-2", cx);
        window.click("tsp-tool-deny-sf-tool-2", cx);
    });
    ro_vcx.run_until_parked();
    let ro_recorded = ro_vcx.update(|_, cx| ro_view.read(cx).events.lock().unwrap().clone());
    assert!(
        ro_recorded.is_empty(),
        "read-only observers must not emit tool confirmation actions"
    );
}

fn picker_list_surface() -> TspSurfaceStore {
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
                        "id": "picker-1",
                        "k": "picker",
                        "p": {
                            "title": "Switch model",
                            "selected": "beta",
                            "current": ["gamma"],
                            "items": [
                                {"id": "alpha", "label": "Alpha"},
                                {"id": "beta", "label": "Beta", "detail": "2 files"},
                                {"id": "gamma", "label": "Gamma", "disabled": true}
                            ]
                        }
                    },
                    {
                        "id": "list-1",
                        "k": "list",
                        "c": [
                            {"id": "li-1", "k": "item", "p": {"text": "One", "selected": true}},
                            {"id": "li-2", "k": "item", "p": {
                                "text": "Two",
                                "actions": {"click": "inspect", "dblclick": "open"}
                            }}
                        ]
                    },
                    {
                        "id": "row-dbl",
                        "k": "row",
                        "p": {"actions": {"click": "ping", "dblclick": "zoom"}},
                        "c": [{"id": "row-dbl-label", "k": "text", "p": {"text": "Double me"}}]
                    }
                ]
            }
        }),
    });
    store
}

fn drive_picker_list_pointer_sequence(window: &mut gpui_kit::Window, cx: &mut gpui_kit::App) {
    use gpui_kit::test::TestWindowExt as _;

    window.render_frame(cx);
    assert_eq!(
        window
            .within("tsp-sf-picker-1")
            .find("tsp-picker-item-sf-picker-1-beta")
            .selected(),
        Some(true),
        "picker selected item must expose aria_selected=true"
    );
    assert_eq!(
        window.find("tsp-sf-li-1").selected(),
        Some(true),
        "selected list item must expose aria_selected=true"
    );

    window.click("tsp-picker-item-sf-picker-1-alpha", cx);
    window.double_click("tsp-picker-item-sf-picker-1-beta", cx);
    window.click("tsp-picker-item-sf-picker-1-gamma", cx);

    window.click("tsp-sf-li-2", cx);
    window.double_click("tsp-sf-li-2", cx);
    window.double_click("tsp-sf-row-dbl", cx);
}

#[gpui_kit::test]
fn picker_and_list_items_emit_select_and_activate_with_native_highlighting(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (view, mut vcx) = open_interaction_window(cx, picker_list_surface(), true);
    vcx.update(drive_picker_list_pointer_sequence);
    vcx.run_until_parked();

    let recorded = vcx.update(|_, cx| view.read(cx).events.lock().unwrap().clone());
    assert_eq!(
        recorded.as_slice(),
        &[
            (
                "sf".into(),
                json!({"ev": "select", "sf": "sf", "id": "picker-1", "item": "alpha"})
            ),
            (
                "sf".into(),
                json!({"ev": "select", "sf": "sf", "id": "picker-1", "item": "beta"})
            ),
            (
                "sf".into(),
                json!({"ev": "activate", "sf": "sf", "id": "picker-1", "item": "beta"})
            ),
            (
                "sf".into(),
                json!({"ev": "action", "sf": "sf", "id": "li-2", "act": "inspect"})
            ),
            (
                "sf".into(),
                json!({"ev": "select", "sf": "sf", "id": "list-1", "item": "li-2"})
            ),
            // Double-click's first press re-selects / fires click, then the
            // second press fires the item's dblclick action and `activate`.
            (
                "sf".into(),
                json!({"ev": "action", "sf": "sf", "id": "li-2", "act": "inspect"})
            ),
            (
                "sf".into(),
                json!({"ev": "select", "sf": "sf", "id": "list-1", "item": "li-2"})
            ),
            (
                "sf".into(),
                json!({"ev": "action", "sf": "sf", "id": "li-2", "act": "open"})
            ),
            (
                "sf".into(),
                json!({"ev": "activate", "sf": "sf", "id": "list-1", "item": "li-2"})
            ),
            (
                "sf".into(),
                json!({"ev": "action", "sf": "sf", "id": "row-dbl", "act": "ping"})
            ),
            (
                "sf".into(),
                json!({"ev": "action", "sf": "sf", "id": "row-dbl", "act": "zoom"})
            ),
        ],
        "picker/list items must emit select on single click and activate on double-click"
    );

    let (ro_view, mut ro_vcx) = open_interaction_window(cx, picker_list_surface(), false);
    ro_vcx.update(|window, cx| {
        window.render_frame(cx);
        window.click("tsp-picker-item-sf-picker-1-alpha", cx);
        window.double_click("tsp-picker-item-sf-picker-1-beta", cx);
        window.click("tsp-sf-li-2", cx);
        window.double_click("tsp-sf-li-2", cx);
        window.double_click("tsp-sf-row-dbl", cx);
    });
    ro_vcx.run_until_parked();
    let ro_recorded = ro_vcx.update(|_, cx| ro_view.read(cx).events.lock().unwrap().clone());
    assert!(
        ro_recorded.is_empty(),
        "read-only observers must not emit picker/list select, activate, or dblclick events"
    );
}

fn context_menu_surface() -> TspSurfaceStore {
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
                        "id": "row-menu",
                        "k": "row",
                        "p": {
                            "actions": {
                                "menu": [
                                    {"header": "Row actions"},
                                    {"id": "open=one=two", "label": "Open", "icon": "external", "keys": ["ctrl", "o"]},
                                    {"id": "follow", "label": "Follow", "checked": false},
                                    {"id": "sort-name", "label": "By name", "radio": "sort", "checked": true},
                                    {"id": "sort-date", "label": "By date", "radio": "sort", "checked": false},
                                    "-",
                                    "copy",
                                    {"id": "disabled-act", "label": "Disabled", "disabled": "Not available"},
                                    {"id": "delete", "label": "Delete", "danger": true},
                                    {"id": "more", "label": "More", "items": [{"id": "sub-act", "label": "Sub action"}]}
                                ]
                            }
                        },
                        "c": [{"id": "row-menu-label", "k": "text", "p": {"text": "Right click row"}}]
                    },
                    {
                        "id": "code-copy",
                        "k": "code",
                        "p": {
                            "lang": "rust",
                            "text": "fn main() { println!(\"copied\"); }",
                            "actions": {"copy": "copy"}
                        }
                    }
                ]
            }
        }),
    });
    store
}

#[gpui_kit::test]
fn context_menu_dispatches_actions_with_checked_state_and_default_copy(
    cx: &mut gpui_kit::TestAppContext,
) {
    use gpui_kit::test::TestWindowExt as _;
    use lyrel_ui_base::i18n::{L10nKey, t};

    let (view, mut vcx) = open_interaction_window(cx, context_menu_surface(), true);
    vcx.update(|window, cx| {
        window.render_frame(cx);
        window.right_click("tsp-sf-row-menu", cx);
    });
    vcx.run_until_parked();
    vcx.update(|window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("popup-menu").is_some());
        assert_eq!(
            window.within("popup-menu").find(3).checked(),
            Some(true),
            "checked radio item must render checked"
        );
        // Disabled item neither fires nor dismisses the menu.
        window.within("popup-menu").click(7, cx);
    });
    vcx.run_until_parked();
    vcx.update(|window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("popup-menu").is_some());
        window.within("popup-menu").click(1, cx);
    });
    vcx.run_until_parked();

    vcx.update(|window, cx| {
        window.render_frame(cx);
        window.right_click("tsp-sf-row-menu", cx);
    });
    vcx.run_until_parked();
    vcx.update(|window, cx| {
        window.render_frame(cx);
        window.within("popup-menu").click(2, cx);
    });
    vcx.run_until_parked();

    vcx.update(|window, cx| {
        window.render_frame(cx);
        window.right_click("tsp-sf-row-menu", cx);
    });
    vcx.run_until_parked();
    vcx.update(|window, cx| {
        window.render_frame(cx);
        window.within("popup-menu").click(4, cx);
    });
    vcx.run_until_parked();

    vcx.update(|window, cx| {
        window.render_frame(cx);
        window.right_click("tsp-sf-row-menu", cx);
    });
    vcx.run_until_parked();
    vcx.update(|window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window.within("popup-menu").find(2).checked(),
            Some(true),
            "toggled check item must stay checked on reopen"
        );
        assert_eq!(window.within("popup-menu").find(4).checked(), Some(true));
        assert_ne!(window.within("popup-menu").find(3).checked(), Some(true));
        window.within("popup-menu").click(9, cx);
    });
    vcx.run_until_parked();
    vcx.update(|window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("submenu").is_some());
        window.within("submenu").click(0, cx);
    });
    vcx.run_until_parked();

    // Default Copy item on a node with `actions.copy` and no explicit `menu`.
    vcx.update(|window, cx| {
        window.render_frame(cx);
        window.right_click("tsp-sf-code-copy", cx);
    });
    vcx.run_until_parked();
    vcx.update(|window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("popup-menu").is_some());
        window.within("popup-menu").click(0, cx);
    });
    vcx.run_until_parked();
    vcx.update(|window, cx| {
        window.render_frame(cx);
        assert_eq!(
            cx.read_from_clipboard()
                .and_then(|item| item.text())
                .as_deref(),
            Some("fn main() { println!(\"copied\"); }"),
            "default Copy must write the raw code source to the clipboard"
        );
        assert!(
            lyrel_ui_base::notification_history::history(cx)
                .read(cx)
                .records()
                .any(|r| r.message() == t(L10nKey::SettingsCopied)),
            "Copy must show a visible confirmation notification"
        );
    });

    let recorded = vcx.update(|_, cx| view.read(cx).events.lock().unwrap().clone());
    assert_eq!(
        recorded.as_slice(),
        &[
            (
                "sf".into(),
                json!({"ev": "action", "sf": "sf", "id": "row-menu", "act": "open", "value": "one=two"})
            ),
            (
                "sf".into(),
                json!({"ev": "action", "sf": "sf", "id": "row-menu", "act": "follow", "checked": true})
            ),
            (
                "sf".into(),
                json!({"ev": "action", "sf": "sf", "id": "row-menu", "act": "sort-date", "checked": true})
            ),
            (
                "sf".into(),
                json!({"ev": "action", "sf": "sf", "id": "row-menu", "act": "sub-act"})
            ),
        ],
        "PopupMenu must dispatch actions with values, checked state, and submenu selections"
    );

    // Read-only observers never open interactive TSP context menus.
    let (ro_view, mut ro_vcx) = open_interaction_window(cx, context_menu_surface(), false);
    ro_vcx.update(|window, cx| {
        window.render_frame(cx);
        window.right_click("tsp-sf-row-menu", cx);
    });
    ro_vcx.run_until_parked();
    ro_vcx.update(|window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("popup-menu").is_none());
        window.right_click("tsp-sf-code-copy", cx);
    });
    ro_vcx.run_until_parked();
    ro_vcx.update(|window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("popup-menu").is_none());
    });
    let ro_recorded = ro_vcx.update(|_, cx| ro_view.read(cx).events.lock().unwrap().clone());
    assert!(ro_recorded.is_empty());
}

fn link_surface(file_uri: &str) -> TspSurfaceStore {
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
                    {"id": "btn-web", "k": "button", "p": {"label": "Docs", "actions": {"open": "https://example.com/docs?q=1"}}},
                    {"id": "btn-file", "k": "button", "p": {"label": "Main", "actions": {"open": "src/main.rs"}}},
                    {"id": "btn-file-uri", "k": "button", "p": {"label": "File URI", "actions": {"open": file_uri}}},
                    {"id": "btn-js", "k": "button", "p": {"label": "JS", "actions": {"open": "javascript:alert(1)"}}},
                    {"id": "btn-data", "k": "button", "p": {"label": "Data", "actions": {"open": "data:text/html,<script>alert(1)</script>"}}},
                    {"id": "btn-mail", "k": "button", "p": {"label": "Mail", "actions": {"open": "mailto:evil@example.com"}}},
                    {"id": "btn-unc", "k": "button", "p": {"label": "UNC", "actions": {"open": "file://attacker.example/share/payload.exe"}}},
                    {"id": "md-links", "k": "md", "p": {"text": "[web](https://example.com/md)\n\n[local](src/lib.rs)\n\n[bad](javascript:alert(1))\n\n[mail](mailto:a@b.c)"}},
                    {"id": "code-copy", "k": "code", "p": {"lang": "rust", "text": "fn copied() {}", "actions": {"copy": "copy"}}},
                    {"id": "ansi-copy", "k": "ansi", "p": {"text": "\u{1b}[31mred\u{1b}[0m", "actions": {"copy": "copy"}}}
                ]
            }
        }),
    });
    store
}

fn click_painted_text(window: &mut gpui_kit::Window, needle: &str, cx: &mut gpui_kit::App) {
    use gpui_kit::base::test_support;
    use gpui_kit::test::TestEventExt as _;
    use gpui_kit::{MouseButton, point};

    window.render_frame(cx);
    let bounds = test_support::texts(window)
        .into_iter()
        .find(|snap| snap.text().contains(needle))
        .unwrap_or_else(|| panic!("painted text containing {needle:?} not found"))
        .bounds();
    let target = point(
        bounds.origin.x + px(4.0),
        bounds.origin.y + bounds.size.height / 2.,
    );
    window.pointer_move(target, None, cx);
    window.pointer_down(target, MouseButton::Left, cx);
    window.pointer_up(target, MouseButton::Left, cx);
}

#[gpui_kit::test]
fn safe_open_and_copy_route_web_paths_and_reject_unsafe_schemes(cx: &mut gpui_kit::TestAppContext) {
    use std::time::Duration;

    use gpui_kit::base::test_support;
    use gpui_kit::point;
    use gpui_kit::test::{TestEventExt as _, TestWindowExt as _};

    let tmp = tempfile::tempdir().unwrap();
    let cwd = tmp.path().to_path_buf();
    let file_target = cwd.join("hello world.rs");
    std::fs::write(&file_target, b"fn hello() {}\n").unwrap();
    let file_uri = url::Url::from_file_path(&file_target).unwrap().to_string();

    let opened_paths = Arc::new(Mutex::new(Vec::<std::path::PathBuf>::new()));
    let make_env = |opened: &Arc<Mutex<Vec<std::path::PathBuf>>>| {
        let opened = opened.clone();
        TspHostEnv {
            cwd: Some(cwd.clone()),
            on_open_path: Some(Arc::new(move |path, _, _| {
                opened.lock().unwrap().push(path);
            })),
        }
    };

    let store = link_surface(&file_uri);
    let scope = store.scope_id;
    let (view, mut vcx) =
        open_interaction_window_with_env(cx, store, true, make_env(&opened_paths));
    vcx.update(|window, cx| {
        window.render_frame(cx);
        window.hover("tsp-sf-btn-web", cx);
    });
    vcx.executor().advance_clock(Duration::from_secs(1));
    vcx.run_until_parked();
    vcx.update(|window, cx| {
        window.render_frame(cx);
        let popover_bg: gpui_kit::Background = cx.theme().tokens.popover.into();
        assert!(
            window
                .painted_quads()
                .iter()
                .any(|quad| quad.background == popover_bg),
            "hovering an external link button must paint its native tooltip popover"
        );
        // Move away to dismiss the button tooltip, then hover a stateful link
        // (Markdown link) and verify its accessible full-target tooltip.
        window.pointer_move(gpui_kit::point(px(1.), px(1.)), None, cx);
        window.render_frame(cx);
    });
    vcx.run_until_parked();
    vcx.update(|window, cx| {
        window.render_frame(cx);
        let web_bounds = test_support::texts(window)
            .into_iter()
            .find(|snap| snap.text().contains("web"))
            .expect("Markdown web link painted")
            .bounds();
        window.pointer_move(web_bounds.center(), None, cx);
        window.render_frame(cx);
    });
    vcx.executor().advance_clock(Duration::from_secs(1));
    vcx.run_until_parked();
    vcx.update(|window, cx| {
        window.render_frame(cx);
        let popover_bg: gpui_kit::Background = cx.theme().tokens.popover.into();
        assert!(
            window
                .painted_quads()
                .iter()
                .any(|quad| quad.background == popover_bg),
            "hovering a Markdown link must paint its native tooltip popover"
        );
    });

    vcx.update(|window, cx| {
        window.render_frame(cx);
        window.click("tsp-sf-btn-web", cx);
        window.click("tsp-sf-btn-js", cx);
        window.click("tsp-sf-btn-data", cx);
        window.click("tsp-sf-btn-mail", cx);
        window.click("tsp-sf-btn-unc", cx);
    });
    vcx.run_until_parked();
    assert_eq!(
        vcx.opened_url().as_deref(),
        Some("https://example.com/docs?q=1"),
        "only the explicit https click may reach the System Browser"
    );

    vcx.update(|window, cx| {
        window.render_frame(cx);
        window.click("tsp-sf-btn-file", cx);
        window.click("tsp-sf-btn-file-uri", cx);
        click_painted_text(window, "web", cx);
        click_painted_text(window, "local", cx);
        click_painted_text(window, "bad", cx);
        click_painted_text(window, "mail", cx);
    });
    vcx.run_until_parked();
    assert_eq!(
        vcx.opened_url().as_deref(),
        Some("https://example.com/md"),
        "Markdown https link opens in the System Browser; javascript:/mailto: stay blocked"
    );
    assert_eq!(
        opened_paths.lock().unwrap().as_slice(),
        &[
            cwd.join("src/main.rs"),
            file_target.clone(),
            cwd.join("src/lib.rs")
        ],
        "local paths and file:// URIs must route to the workbench Block opener, never the OS opener"
    );

    // `actions.copy` renders a native copy button with visible confirmation and copies raw source.
    vcx.update(|window, cx| {
        use gpui_kit::ScrollDelta;
        window.render_frame(cx);
        window.scroll(
            format!("tsp-surfaces-root-{scope}"),
            ScrollDelta::Pixels(point(px(0.0), px(-600.0))),
            cx,
        );
        window.render_frame(cx);
        window.click("tsp-copy-sf-code-copy", cx);
    });
    vcx.run_until_parked();
    vcx.update(|window, cx| {
        window.render_frame(cx);
        assert_eq!(
            cx.read_from_clipboard().and_then(|i| i.text()).as_deref(),
            Some("fn copied() {}")
        );
        let painted = test_support::texts(window)
            .into_iter()
            .map(|t| t.text().to_owned())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            painted.contains("Copied") || painted.contains("已复制"),
            "copy must show visible confirmation, got:\n{painted}"
        );
        window.click("tsp-copy-sf-ansi-copy", cx);
    });
    vcx.run_until_parked();
    vcx.update(|_window, cx| {
        assert_eq!(
            cx.read_from_clipboard().and_then(|i| i.text()).as_deref(),
            Some("\u{1b}[31mred\u{1b}[0m"),
            "ansi copy must preserve the raw node source including escape sequences"
        );
    });
    let recorded = vcx.update(|_, cx| view.read(cx).events.lock().unwrap().clone());
    assert!(
        recorded.is_empty(),
        "safe open/copy actions are handled natively and emit no TSP action events"
    );
}

#[gpui_kit::test]
fn read_only_observers_cannot_open_tsp_links_or_copy(cx: &mut gpui_kit::TestAppContext) {
    use gpui_kit::test::TestWindowExt as _;

    let tmp = tempfile::tempdir().unwrap();
    let cwd = tmp.path().to_path_buf();
    let file_uri = url::Url::from_file_path(cwd.join("hello world.rs"))
        .unwrap()
        .to_string();
    let ro_opened = Arc::new(Mutex::new(Vec::<std::path::PathBuf>::new()));
    let opened = ro_opened.clone();
    let env = TspHostEnv {
        cwd: Some(cwd),
        on_open_path: Some(Arc::new(move |path, _, _| {
            opened.lock().unwrap().push(path);
        })),
    };
    let ro_store = link_surface(&file_uri);
    let ro_scope = ro_store.scope_id;
    let (_ro_view, mut ro_vcx) = open_interaction_window_with_env(cx, ro_store, false, env);
    ro_vcx.update(|window, cx| {
        cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string("unchanged".into()));
        window.render_frame(cx);
        window.click("tsp-sf-btn-web", cx);
        window.click("tsp-sf-btn-file", cx);
        click_painted_text(window, "web", cx);
        window.scroll(
            format!("tsp-surfaces-root-{ro_scope}"),
            gpui_kit::ScrollDelta::Pixels(gpui_kit::point(px(0.0), px(-600.0))),
            cx,
        );
        window.render_frame(cx);
        assert!(window.try_find("tsp-copy-sf-code-copy").is_none());
    });
    ro_vcx.run_until_parked();
    assert_eq!(ro_vcx.opened_url(), None);
    assert!(ro_opened.lock().unwrap().is_empty());
    ro_vcx.update(|_, cx| {
        assert_eq!(
            cx.read_from_clipboard().and_then(|i| i.text()).as_deref(),
            Some("unchanged")
        );
    });
}

#[test]
fn tsp_link_classifier_routes_schemes_and_preserves_full_tooltip_target() {
    use super::links::{TspLinkTarget, classify_tsp_link, open_tooltip};

    let cwd = std::path::Path::new("/workspace");
    assert_eq!(
        classify_tsp_link("https://example.com/a?b=1", Some(cwd)),
        TspLinkTarget::Web("https://example.com/a?b=1".into())
    );
    assert_eq!(
        classify_tsp_link("src/lib.rs", Some(cwd)),
        TspLinkTarget::WorkspacePath(cwd.join("src/lib.rs"))
    );
    assert_eq!(
        classify_tsp_link("file:///tmp/hello%20world.rs", Some(cwd)),
        TspLinkTarget::WorkspacePath(std::path::PathBuf::from("/tmp/hello world.rs"))
    );
    for bad in [
        "javascript:alert(1)",
        "data:text/html,hi",
        "mailto:a@b.c",
        "vbscript:msgbox(1)",
        "blob:https://example.com/id",
        "file://evil.example/share/x.exe",
        r"\\evil\share\x.exe",
        "http://",
        "",
    ] {
        assert_eq!(
            classify_tsp_link(bad, Some(cwd)),
            TspLinkTarget::Rejected,
            "{bad} must be rejected"
        );
    }
    let (raw, target) = super::links::resolve_node_open(
        &RenderedNode {
            id: "n".into(),
            k: "text".into(),
            p: serde_json::from_value(
                json!({"actions": {"open": "https://example.com/full/path?q=42"}}),
            )
            .unwrap(),
            c: Vec::new(),
        },
        Some(cwd),
    )
    .unwrap();
    assert_eq!(raw, "https://example.com/full/path?q=42");
    assert!(
        open_tooltip(&raw, &target)
            .unwrap()
            .contains("https://example.com/full/path?q=42"),
        "tooltip must contain the full untruncated target URL"
    );
}

struct OverlayHarness {
    store: TspSurfaceStore,
    controlling: bool,
    prior_focus: gpui_kit::FocusHandle,
    env: TspHostEnv,
    events: Arc<Mutex<Vec<(String, Value)>>>,
}

impl Render for OverlayHarness {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let events = self.events.clone();
        let sink: SurfaceEventSink = Arc::new(move |sf, ev| {
            events.lock().unwrap().push((sf, ev));
        });
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(
                div()
                    .id("prior-target")
                    .test_support()
                    .h(px(32.0))
                    .track_focus(&self.prior_focus)
                    .child("Terminal grid"),
            )
            .child(render_tsp_surfaces(
                &self.store,
                self.controlling,
                false,
                sink,
                None,
                None,
                &self.env,
                window,
                cx,
            ))
    }
}

fn modal_overlay_store() -> TspSurfaceStore {
    let mut store = TspSurfaceStore::default();
    store.apply_frame(SurfaceFrame::Ops {
        surface_id: "s-modal".into(),
        seq: 1,
        payload: json!({
            "op": "open",
            "snapshot": {
                "id": "s-modal",
                "mode": "inline",
                "listen": true,
                "open": true,
                "seq": 1,
                "main": [{"id": "ed-1", "k": "editor", "p": {"text": "prompt", "cursor": 6}}],
                "layer": [
                    {
                        "id": "ov-top",
                        "k": "overlay",
                        "p": {"anchor": "top", "actions": {"outside": "dismiss=outside"}},
                        "c": [{"id": "top-txt", "k": "text", "p": {"text": "Completion"}}]
                    },
                    {
                        "id": "ov-1",
                        "k": "overlay",
                        "p": {
                            "anchor": "center",
                            "modal": true,
                            "head": "Approve?",
                            "actions": {"outside": "dismiss=escape"}
                        },
                        "c": [{"id": "ov-ok", "k": "button", "p": {"label": "OK", "act": "ok"}}]
                    }
                ]
            }
        }),
    });
    store
}

fn open_overlay_window(
    cx: &mut gpui_kit::TestAppContext,
    controlling: bool,
) -> (
    gpui_kit::Entity<OverlayHarness>,
    gpui_kit::VisualTestContext,
) {
    use gpui_kit::{AppContext as _, VisualTestContext};

    lyrel_ui_base::config::pin_test_config_dir();
    cx.update(gpui_kit::init);
    cx.update(|cx| cx.set_reduce_motion(true));
    let events = Arc::new(Mutex::new(Vec::new()));
    let view = cx.new(|cx| OverlayHarness {
        store: modal_overlay_store(),
        controlling,
        prior_focus: cx.focus_handle(),
        env: TspHostEnv::default(),
        events,
    });
    let window =
        cx.add_window(|window, cx| gpui_kit::component::Root::new(view.clone(), window, cx));
    let mut vcx = VisualTestContext::from_window(window.into(), cx);
    vcx.run_until_parked();
    vcx.update(|window, cx| {
        window.render_frame(cx);
        let prior = view.read(cx).prior_focus.clone();
        prior.focus(window, cx);
        window.render_frame(cx);
    });
    (view, vcx)
}

#[gpui_kit::test]
fn modal_overlay_traps_focus_anchors_and_restores_focus_on_escape_and_outside_click(
    cx: &mut gpui_kit::TestAppContext,
) {
    use gpui_kit::test::TestWindowExt as _;

    let (view, mut vcx) = open_overlay_window(cx, true);
    vcx.run_until_parked();
    vcx.update(|window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window.find("tsp-s-modal-ov-1").role(),
            Some(gpui_kit::Role::Dialog),
            "modal overlay must expose Role::Dialog"
        );
        assert_eq!(
            window.find("tsp-s-modal-ov-1").focused(),
            Some(true),
            "opening a modal overlay must move focus into its FocusTrapElement"
        );
        let owner = window.find("tsp-pane-owner-s-modal").bounds();
        let modal = window.find("tsp-s-modal-ov-1").bounds();
        let top = window.find("tsp-s-modal-ov-top").bounds();
        assert!(
            (modal.center().x - owner.center().x).abs() <= px(2.0)
                && (modal.center().y - owner.center().y).abs() <= px(2.0),
            "anchor=center must center the modal within the surface: {modal:?} vs {owner:?}"
        );
        assert!(
            top.top() >= owner.top() && top.top() < owner.top() + px(48.0),
            "anchor=top must place the overlay at the top of the surface: {top:?} vs {owner:?}"
        );

        // Escape dismisses the modal overlay, restores prior focus, and emits actions.outside.
        window.press("escape", cx);
    });
    vcx.run_until_parked();
    vcx.update(|window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find("tsp-s-modal-ov-1").is_none(),
            "Escape must dismiss the modal overlay"
        );
        let prior = view.read(cx).prior_focus.clone();
        assert_eq!(
            window.focused(cx).as_ref(),
            Some(&prior),
            "Escape dismissal must restore focus to the previously focused target"
        );
    });

    let recorded = vcx.update(|_, cx| view.read(cx).events.lock().unwrap().clone());
    assert!(
        recorded.contains(&(
            "s-modal".into(),
            json!({"ev": "action", "sf": "s-modal", "id": "ov-1", "act": "dismiss", "value": "escape"})
        )),
        "Escape dismissal must emit actions.outside: {recorded:?}"
    );

    // Outside pointer press on the remaining top-anchored overlay emits actions.outside.
    vcx.update(|window, cx| {
        window.render_frame(cx);
        window.click("prior-target", cx);
    });
    vcx.run_until_parked();
    let recorded = vcx.update(|_, cx| view.read(cx).events.lock().unwrap().clone());
    assert!(
        recorded.contains(&(
            "s-modal".into(),
            json!({"ev": "action", "sf": "s-modal", "id": "ov-top", "act": "dismiss", "value": "outside"})
        )),
        "outside pointer press must emit actions.outside: {recorded:?}"
    );

    // Read-only observers never emit actions.outside on Escape or outside press.
    let (ro_view, mut ro_vcx) = open_overlay_window(cx, false);
    ro_vcx.run_until_parked();
    ro_vcx.update(|window, cx| {
        window.render_frame(cx);
        window.press("escape", cx);
        window.click("prior-target", cx);
    });
    ro_vcx.run_until_parked();
    let ro_recorded = ro_vcx.update(|_, cx| ro_view.read(cx).events.lock().unwrap().clone());
    assert!(
        ro_recorded.is_empty(),
        "read-only observers must not emit overlay actions.outside events"
    );
}
