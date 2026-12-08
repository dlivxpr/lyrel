//! Document column shell & shared segmented header switch glyphs matching `main`.
//!
//! Renders the real `lyrel_workbench_editor::code_editor::EditorPanelState`
//! inside a resizable sibling column beside the terminal (or full-workspace
//! Fill mode), complete with file tab strip (middle-click close + right-click
//! context menu), `.html` preview button, Fill-mode `>_` return-to-terminal
//! button, `+` new file button, Dock/Fill switch, breadcrumb bar, conflict
//! banner, save/go-to-line/rename bar, Split Editor two-group rendering,
//! interactive WYSIWYG / Code / structured editor body, Problems drawer, and
//! document status bar with clickable LSP capsule.

use std::path::PathBuf;
use std::rc::Rc;

use gpui_kit::TestSupportExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::{ContextMenuExt as _, PopupMenuItem};
use gpui_kit::component::{ActiveTheme as _, Icon, IconName, Sizable as _, h_flex, v_flex};
use gpui_kit::{
    AnyElement, App, ClipboardItem, Entity, FontWeight, Hsla, MouseButton, SharedString, Window,
    div, prelude::*, px, rems,
};
use lyrel_foundation::core::config::DocumentLayout;
use lyrel_foundation::core::machine::TabId;
use lyrel_ui_base::actions::EditorSplitRight;
use lyrel_ui_base::i18n::{L10nKey, current_language_code, t};
use lyrel_workbench_editor::code_editor::{BufferId, EditorPanelState, TabCode, path_segments};

use crate::ui::tab_sidebar::RESIZE_HANDLE_WIDTH;

const SWITCH_CELL_W: f32 = 24.;
const SWITCH_CELL_H: f32 = 22.;
const SWITCH_FRAME_W: f32 = 14.;
const SWITCH_FRAME_H: f32 = 11.;
const SWITCH_EDGE: f32 = 2.;
const SWITCH_GAP: f32 = 2.;
const SWITCH_CELL_RADIUS: f32 = 5.;
const SWITCH_TRACK_RADIUS: f32 = 7.;

pub(crate) fn switch_ink(live: bool, cx: &App) -> Hsla {
    let theme = cx.theme();
    if live {
        theme.foreground
    } else {
        theme.muted_foreground
    }
}

fn switch_frame(ink: Hsla) -> gpui_kit::Div {
    div()
        .relative()
        .w(px(SWITCH_FRAME_W))
        .h(px(SWITCH_FRAME_H))
        .border_1()
        .border_color(ink)
        .rounded(px(2.))
}

/// Dock: column beside the terminal.
pub(crate) fn glyph_dock(ink: Hsla) -> AnyElement {
    switch_frame(ink)
        .child(
            div()
                .absolute()
                .top_0()
                .bottom_0()
                .left(px(4.))
                .w(px(1.))
                .bg(ink),
        )
        .into_any_element()
}

/// Fill: full workspace overlay.
pub(crate) fn glyph_fill(ink: Hsla) -> AnyElement {
    switch_frame(ink)
        .child(
            div()
                .absolute()
                .top(px(1.5))
                .bottom(px(1.5))
                .left(px(1.5))
                .right(px(1.5))
                .rounded(px(0.8))
                .bg(ink),
        )
        .into_any_element()
}

/// Split: two side-by-side frames.
pub(crate) fn glyph_split(ink: Hsla) -> AnyElement {
    h_flex()
        .w(px(SWITCH_FRAME_W))
        .h(px(SWITCH_FRAME_H))
        .gap(px(2.))
        .child(
            div()
                .flex_1()
                .h_full()
                .border_1()
                .border_color(ink)
                .rounded(px(1.5)),
        )
        .child(
            div()
                .flex_1()
                .h_full()
                .border_1()
                .border_color(ink)
                .rounded(px(1.5)),
        )
        .into_any_element()
}

/// Unified: two stacked horizontal frames.
pub(crate) fn glyph_unified(ink: Hsla) -> AnyElement {
    v_flex()
        .w(px(SWITCH_FRAME_W))
        .h(px(SWITCH_FRAME_H))
        .gap(px(1.5))
        .child(
            div()
                .w_full()
                .flex_1()
                .border_1()
                .border_color(ink)
                .rounded(px(1.2)),
        )
        .child(
            div()
                .w_full()
                .flex_1()
                .border_1()
                .border_color(ink)
                .rounded(px(1.2)),
        )
        .into_any_element()
}

/// Content-aware: three structured horizontal bars of varying length.
pub(crate) fn glyph_content(ink: Hsla) -> AnyElement {
    v_flex()
        .w(px(SWITCH_FRAME_W))
        .h(px(SWITCH_FRAME_H))
        .justify_center()
        .gap(px(2.))
        .child(div().w(px(10.)).h(px(1.5)).rounded_full().bg(ink))
        .child(div().ml(px(3.)).w(px(9.)).h(px(1.5)).rounded_full().bg(ink))
        .child(div().w(px(7.)).h(px(1.5)).rounded_full().bg(ink))
        .into_any_element()
}

pub(crate) fn switch_track(
    id: impl Into<gpui_kit::ElementId>,
    cx: &App,
) -> gpui_kit::Stateful<gpui_kit::Div> {
    let theme = cx.theme();
    h_flex()
        .id(id)
        .flex_none()
        .items_center()
        .gap(px(SWITCH_GAP))
        .p(px(SWITCH_EDGE))
        .rounded(px(SWITCH_TRACK_RADIUS))
        .bg(theme.muted.opacity(0.65))
        .border_1()
        .border_color(theme.border.opacity(0.6))
}

pub(crate) fn switch_cell(
    id: impl Into<gpui_kit::ElementId>,
    active: bool,
    tooltip: SharedString,
    glyph: AnyElement,
    on_click: impl Fn(&mut Window, &mut App) + 'static,
    cx: &App,
) -> AnyElement {
    let theme = cx.theme();
    div()
        .id(id)
        .flex()
        .items_center()
        .justify_center()
        .w(px(SWITCH_CELL_W))
        .h(px(SWITCH_CELL_H))
        .rounded(px(SWITCH_CELL_RADIUS))
        .cursor_pointer()
        .when(active, |d| {
            d.bg(theme.background)
                .border_1()
                .border_color(theme.border.opacity(0.75))
        })
        .when(!active, |d| d.hover(|s| s.bg(theme.muted.opacity(0.5))))
        .tooltip(move |window, cx| {
            gpui_kit::component::tooltip::Tooltip::new(tooltip.clone()).build(window, cx)
        })
        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
            cx.stop_propagation();
            on_click(window, cx);
        })
        .child(glyph)
        .into_any_element()
}

pub(crate) struct DocumentColumnCallbacks {
    pub(crate) on_select_file: Rc<dyn Fn(usize, &mut Window, &mut App)>,
    pub(crate) on_close_file: Rc<dyn Fn(BufferId, &mut Window, &mut App)>,
    pub(crate) on_close_other_files: Rc<dyn Fn(BufferId, &mut Window, &mut App)>,
    pub(crate) on_reveal_in_tree: Rc<dyn Fn(PathBuf, &mut Window, &mut App)>,
    pub(crate) on_preview_html: Rc<dyn Fn(PathBuf, &mut Window, &mut App)>,
    pub(crate) on_swap_split_focus: Rc<dyn Fn(&mut Window, &mut App)>,
    pub(crate) on_new_file: Rc<dyn Fn(&mut Window, &mut App)>,
    pub(crate) on_set_layout: Rc<dyn Fn(DocumentLayout, &mut Window, &mut App)>,
    pub(crate) on_return_to_terminal: Rc<dyn Fn(&mut Window, &mut App)>,
    pub(crate) on_close_column: Rc<dyn Fn(&mut Window, &mut App)>,
    pub(crate) on_resize_start: Rc<dyn Fn(f32, &mut Window, &mut App)>,
}

/// Renders `main`'s 1:1 Document Column wrapping `EditorPanelState`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn render_document_column(
    editor: &Entity<EditorPanelState>,
    tab_id: TabId,
    code: &TabCode,
    save_root: PathBuf,
    layout: DocumentLayout,
    dock_width_px: Option<f32>,
    callbacks: DocumentColumnCallbacks,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let theme = cx.theme().clone();
    let is_zh = current_language_code() == "zh-CN";
    let active_id = code.active_id();

    // Collect open file pill metadata before mutable editor updates.
    let (tabs_meta, active_html_path, problems_open, other_group_meta) = {
        let ed = editor.read(cx);
        let meta: Vec<(usize, BufferId, SharedString, PathBuf, bool, bool)> = code
            .files
            .iter()
            .enumerate()
            .filter_map(|(ix, &id)| {
                let file = ed.buffers().get(id)?;
                Some((
                    ix,
                    id,
                    file.label(),
                    file.path.clone(),
                    file.has_unsaved_changes(),
                    Some(id) == active_id,
                ))
            })
            .collect();
        let html_path = active_id.and_then(|id| {
            let f = ed.buffers().get(id)?;
            let ext = f
                .path
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            (matches!(ext.as_str(), "html" | "htm") && !f.path.as_os_str().is_empty())
                .then(|| f.path.clone())
        });
        let other = code.other_active_id().and_then(|oid| {
            let f = ed.buffers().get(oid)?;
            Some((oid, f.label()))
        });
        (meta, html_path, ed.problems_open(), other)
    };

    // Breadcrumb segments for active document.
    let breadcrumbs: Option<AnyElement> = active_id.and_then(|id| {
        let ed = editor.read(cx);
        let facts = ed.breadcrumb_facts(id, tab_id, code.group(), cx)?;
        let mut segs: Vec<String> = if facts.untitled || facts.path.as_os_str().is_empty() {
            vec![facts.label.to_string()]
        } else {
            let roots = if code.roots.is_empty() && !save_root.as_os_str().is_empty() {
                vec![save_root.clone()]
            } else {
                code.roots.clone()
            };
            path_segments(&facts.path, &roots)
        };
        if segs.is_empty() {
            segs.push(facts.label.to_string());
        }
        let mut row = h_flex()
            .flex_none()
            .h(px(26.))
            .px_3()
            .gap(px(4.))
            .items_center()
            .text_xs()
            .text_color(theme.muted_foreground)
            .overflow_hidden();
        let total = segs.len();
        for (ix, seg) in segs.into_iter().enumerate() {
            if ix > 0 {
                row = row.child(
                    div()
                        .text_color(theme.muted_foreground.opacity(0.6))
                        .child("›"),
                );
            }
            let is_last = ix + 1 == total;
            row = row.child(
                div()
                    .when(is_last, |d| d.text_color(theme.foreground.opacity(0.85)))
                    .truncate()
                    .child(seg),
            );
        }
        Some(row.into_any_element())
    });

    // Conflict banner (if file changed or deleted on disk).
    let conflict = active_id.and_then(|id| {
        let ed = editor.read(cx);
        let f = ed.buffers().get(id)?;
        f.conflict.map(|c| (id, c, f.input.is_savable()))
    });
    let conflict_banner = conflict.map(|(id, c, text)| {
        let root = save_root.clone();
        editor.update(cx, |ed, cx| {
            ed.render_conflict_banner(id, c, text, root, cx)
        })
    });

    // Save As / Go To Line / Rename bar (if open).
    let editor_bar = editor.update(cx, |ed, cx| ed.render_bar(cx));

    // Main document body (supports both single group and Split Editor two-group mode).
    let focused_slot = code.focused_slot();
    let focused_body: AnyElement = match active_id {
        Some(id) => editor
            .update(cx, |ed, cx| {
                ed.render_body(id, focused_slot, tab_id, code, window, cx)
            })
            .into_any_element(),
        None => editor
            .update(cx, |ed, cx| ed.render_empty(cx))
            .into_any_element(),
    };

    let body: AnyElement = if let Some((other_id, other_label)) = other_group_meta {
        let other_slot = 1 - focused_slot;
        let other_body = editor
            .update(cx, |ed, cx| {
                ed.render_body(other_id, other_slot, tab_id, code, window, cx)
            })
            .into_any_element();
        let on_swap = callbacks.on_swap_split_focus.clone();
        let other_pane = v_flex()
            .id("editor-split-unfocused-pane")
            .flex_1()
            .min_w_0()
            .min_h_0()
            .h_full()
            .opacity(0.92)
            .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                on_swap(window, cx);
            })
            .child(
                h_flex()
                    .flex_none()
                    .h(px(24.))
                    .px_2p5()
                    .items_center()
                    .border_b_1()
                    .border_color(theme.border.opacity(0.6))
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(other_label),
            )
            .child(div().flex_1().min_w_0().min_h_0().child(other_body));
        let focused_pane = div()
            .id("editor-split-focused-pane")
            .flex_1()
            .min_w_0()
            .min_h_0()
            .h_full()
            .child(focused_body);
        if code.focus_is_left() {
            h_flex()
                .size_full()
                .min_w_0()
                .min_h_0()
                .child(focused_pane.border_r_1().border_color(theme.border))
                .child(other_pane)
                .into_any_element()
        } else {
            h_flex()
                .size_full()
                .min_w_0()
                .min_h_0()
                .child(other_pane.border_r_1().border_color(theme.border))
                .child(focused_pane)
                .into_any_element()
        }
    } else {
        focused_body
    };

    // Problems drawer at the foot of the Document Column (`ToggleEditorProblems` / status button).
    let problems_drawer: Option<AnyElement> = problems_open.then(|| {
        let ed_close = editor.clone();
        v_flex()
            .id("editor-problems-pane")
            .test_support()
            .flex_none()
            .w_full()
            .h(px(140.))
            .border_t_1()
            .border_color(theme.border)
            .bg(theme.background)
            .child(
                h_flex()
                    .flex_none()
                    .w_full()
                    .h(px(28.))
                    .px_3()
                    .items_center()
                    .justify_between()
                    .border_b_1()
                    .border_color(theme.border.opacity(0.6))
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.foreground)
                            .child(t(L10nKey::EditorProblemsTitle)),
                    )
                    .child(
                        Button::new("editor-problems-close")
                            .ghost()
                            .xsmall()
                            .icon(Icon::new(IconName::Close).xsmall())
                            .on_click(move |_, _, cx| {
                                ed_close.update(cx, |ed, cx| ed.toggle_problems(cx));
                            }),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .p_3()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(if is_zh {
                        "未在当前打开的文档中检测到诊断问题。"
                    } else {
                        "No problems have been detected in the open documents."
                    }),
            )
            .into_any_element()
    });

    // Document bottom status bar (`问题`, clickable LSP status capsule, `源码`, `自动换行`, `行/列`, `UTF-8`, `LF`).
    let doc_status: Option<AnyElement> = active_id.map(|_| {
        let inner = editor.update(cx, |ed, cx| {
            let lsp = ed.render_lsp_status(code, cx).map(|(el, _)| el);
            ed.render_status(tab_id, code, lsp, cx)
        });
        h_flex()
            .flex_none()
            .w_full()
            .h(rems(1.625))
            .px_2()
            .border_t_1()
            .border_color(theme.border)
            .text_xs()
            .text_color(theme.muted_foreground)
            .items_center()
            .child(inner)
            .into_any_element()
    });

    // Header row: file pill tabs + `+` button + HTML preview / Return-to-terminal + Dock/Fill switch + Close button.
    let mut tab_strip = h_flex()
        .id("doc-tab-strip")
        .flex_1()
        .min_w_0()
        .items_center()
        .gap(px(4.))
        .overflow_x_scroll();

    let total_files = tabs_meta.len();
    for (ix, id, label, file_path, dirty, is_active) in tabs_meta {
        let on_select = callbacks.on_select_file.clone();
        let on_close = callbacks.on_close_file.clone();
        let on_close_mid = callbacks.on_close_file.clone();
        let on_close_ctx = callbacks.on_close_file.clone();
        let on_close_others = callbacks.on_close_other_files.clone();
        let on_reveal = callbacks.on_reveal_in_tree.clone();
        let has_path = !file_path.as_os_str().is_empty();
        let pill = h_flex()
            .id(("doc-tab-pill", id.as_u64() as usize))
            .flex_none()
            .max_w(px(180.))
            .h(px(26.))
            .pl(px(10.))
            .pr(px(4.))
            .gap(px(6.))
            .items_center()
            .rounded(px(6.))
            .cursor_pointer()
            .text_size(rems(0.75))
            .when(is_active, |d| {
                d.bg(theme.muted)
                    .text_color(theme.foreground)
                    .font_weight(FontWeight::MEDIUM)
            })
            .when(!is_active, |d| {
                d.text_color(theme.muted_foreground)
                    .hover(|s| s.bg(theme.muted.opacity(0.6)).text_color(theme.foreground))
            })
            .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                on_select(ix, window, cx);
            })
            .on_mouse_down(MouseButton::Middle, move |_, window, cx| {
                cx.stop_propagation();
                on_close_mid(id, window, cx);
            })
            .context_menu(move |mut menu, _w, _cx| {
                let c1 = on_close_ctx.clone();
                let c2 = on_close_others.clone();
                let rev = on_reveal.clone();
                let p_copy = file_path.clone();
                let p_rev = file_path.clone();
                menu = menu.item(PopupMenuItem::new(t(L10nKey::Close)).on_click(
                    move |_, window, cx| {
                        c1(id, window, cx);
                    },
                ));
                if total_files > 1 {
                    menu = menu.item(PopupMenuItem::new(t(L10nKey::CmdCloseOtherTabs)).on_click(
                        move |_, window, cx| {
                            c2(id, window, cx);
                        },
                    ));
                }
                menu = menu.separator().item(
                    PopupMenuItem::new(t(L10nKey::EditorSplitRight)).on_click(
                        move |_, window, cx| {
                            window.dispatch_action(Box::new(EditorSplitRight), cx);
                        },
                    ),
                );
                if has_path {
                    menu = menu
                        .separator()
                        .item(
                            PopupMenuItem::new(if is_zh { "复制路径" } else { "Copy Path" })
                                .on_click(move |_, _, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(
                                        p_copy.display().to_string(),
                                    ));
                                }),
                        )
                        .item(
                            PopupMenuItem::new(if is_zh {
                                "在文件树中定位"
                            } else {
                                "Reveal in File Tree"
                            })
                            .on_click(move |_, window, cx| {
                                rev(p_rev.clone(), window, cx);
                            }),
                        );
                }
                menu
            })
            .when(dirty, |d| {
                d.child(
                    div()
                        .flex_none()
                        .size(px(6.))
                        .rounded_full()
                        .bg(theme.primary),
                )
            })
            .child(div().min_w_0().truncate().child(label))
            .child(
                div()
                    .id(("doc-tab-close", id.as_u64() as usize))
                    .flex()
                    .items_center()
                    .justify_center()
                    .size(px(18.))
                    .rounded(px(4.))
                    .text_color(theme.muted_foreground)
                    .hover(|s| s.bg(theme.border.opacity(0.6)).text_color(theme.foreground))
                    .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                        cx.stop_propagation();
                        on_close(id, window, cx);
                    })
                    .child(Icon::new(IconName::Close).xsmall()),
            );
        tab_strip = tab_strip.child(pill);
    }

    let on_new = callbacks.on_new_file.clone();
    tab_strip = tab_strip.child(
        Button::new("doc-new-file")
            .ghost()
            .xsmall()
            .icon(Icon::new(IconName::Plus).xsmall())
            .tooltip(t(L10nKey::EditorNewFile))
            .on_click(move |_, window, cx| on_new(window, cx)),
    );

    let on_dock = callbacks.on_set_layout.clone();
    let on_fill = callbacks.on_set_layout.clone();
    let is_dock = layout == DocumentLayout::Dock;
    let layout_switch = switch_track("doc-layout-switch", cx)
        .child(switch_cell(
            "doc-layout-dock",
            is_dock,
            t(L10nKey::DocumentDock).into(),
            glyph_dock(switch_ink(is_dock, cx)),
            move |window, cx| on_dock(DocumentLayout::Dock, window, cx),
            cx,
        ))
        .child(switch_cell(
            "doc-layout-fill",
            !is_dock,
            t(L10nKey::DocumentFill).into(),
            glyph_fill(switch_ink(!is_dock, cx)),
            move |window, cx| on_fill(DocumentLayout::Fill, window, cx),
            cx,
        ));

    let on_close_col = callbacks.on_close_column.clone();
    let mut header = h_flex()
        .id("document-column-header")
        .flex_none()
        .h(px(36.))
        .px_2()
        .gap_1p5()
        .items_center()
        .child(tab_strip);

    if let Some(html_path) = active_html_path {
        let on_prev = callbacks.on_preview_html.clone();
        header = header.child(
            Button::new("doc-preview-html")
                .ghost()
                .xsmall()
                .icon(Icon::empty().path("icons/globe.svg").size(px(13.)))
                .tooltip(if is_zh {
                    "在内置浏览器中预览 HTML"
                } else {
                    "Preview HTML in Browser"
                })
                .on_click(move |_, window, cx| on_prev(html_path.clone(), window, cx)),
        );
    }

    if !is_dock {
        let on_term = callbacks.on_return_to_terminal.clone();
        header = header.child(
            Button::new("doc-return-terminal")
                .ghost()
                .xsmall()
                .icon(Icon::empty().path("icons/terminal.svg").size(px(13.)))
                .tooltip(if is_zh {
                    "返回终端 (Dock)"
                } else {
                    "Return to Terminal"
                })
                .on_click(move |_, window, cx| on_term(window, cx)),
        );
    }

    header = header.child(layout_switch).child(
        Button::new("doc-close-column")
            .ghost()
            .xsmall()
            .icon(Icon::new(IconName::Close).xsmall())
            .tooltip(t(L10nKey::Close))
            .on_click(move |_, window, cx| on_close_col(window, cx)),
    );

    let on_resize = callbacks.on_resize_start.clone();
    let resize_handle = is_dock.then(|| {
        div()
            .id("document-column-resize")
            .test_support()
            .absolute()
            .top_0()
            .bottom_0()
            .left(px(-RESIZE_HANDLE_WIDTH / 2.))
            .w(px(RESIZE_HANDLE_WIDTH))
            .cursor_col_resize()
            .on_mouse_down(MouseButton::Left, move |event, window, cx| {
                on_resize(event.position.x.as_f32(), window, cx);
                cx.stop_propagation();
            })
    });

    let mut shell = v_flex()
        .id("document-column")
        .test_support()
        .relative()
        .bg(theme.background)
        .when(is_dock, |d| {
            let d = d
                .h_full()
                .min_w(px(320.))
                .border_l_1()
                .border_color(theme.sidebar_border);
            if let Some(w) = dock_width_px {
                d.flex_none().w(px(w.max(320.)))
            } else {
                d.flex_1()
            }
        })
        .when(!is_dock, |d| d.absolute().inset_0().occlude())
        .child(header)
        .when_some(breadcrumbs, |d, b| d.child(b))
        .when_some(conflict_banner, |d, b| d.child(b))
        .when_some(editor_bar, |d, b| d.child(b))
        .child(div().flex_1().min_w_0().min_h_0().child(body))
        .when_some(problems_drawer, |d, p| d.child(p));

    if let Some(status) = doc_status {
        shell = shell.child(status);
    }
    if let Some(handle) = resize_handle {
        shell = shell.child(handle);
    }

    shell.into_any_element()
}
