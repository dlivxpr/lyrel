use super::*;

use crate::ui::diff_code::MoveJump;
use crate::ui::diff_list::ExpandedCodeContext;

/// A pair stays put when context is revealed or the pane switches layout.
/// The side disambiguates the two lines a changed pair can draw in unified.
#[derive(Clone)]
pub(super) struct CodeAnchor {
    path: SharedString,
    pair: usize,
    side: Option<Side>,
    moved: Option<usize>,
}

impl CodeAnchor {
    fn position(at: &RowAt, side: Side) -> Self {
        Self {
            path: at.path.clone(),
            pair: at.id.row / 2,
            side: Some(side),
            moved: None,
        }
    }

    fn at_row(row: &DiffRow) -> Option<Self> {
        match row {
            DiffRow::ContentSplit { new, at, .. } => Some(Self::position(
                at,
                if new.is_some() { Side::New } else { Side::Old },
            )),
            DiffRow::ContentUnified { side, at, .. } => Some(Self::position(at, *side)),
            DiffRow::ContentElided { path, pairs } => Some(Self {
                path: path.clone(),
                pair: pairs.start,
                side: None,
                moved: None,
            }),
            _ => None,
        }
    }

    pub(super) fn at_top(list: &gpui_kit::ListState, rows: &[DiffRow]) -> Option<(Self, Pixels)> {
        let top = list.logical_scroll_top();
        Some((Self::at_row(rows.get(top.item_ix)?)?, top.offset_in_item))
    }

    pub(super) fn index(&self, rows: &[DiffRow]) -> Option<usize> {
        rows.iter().position(|row| match row {
            DiffRow::ContentSplit { at, old, new }
            | DiffRow::ContentUnified { at, old, new, .. } => {
                self.path == at.path
                    && self.pair == at.id.row / 2
                    && match self.side {
                        Some(Side::Old) => old.is_some(),
                        Some(Side::New) => new.is_some(),
                        None => true,
                    }
            }
            DiffRow::ContentElided { path, pairs } => {
                self.path == *path && pairs.contains(&self.pair)
            }
            _ => false,
        })
    }

    pub(super) fn matches(&self, at: &RowAt, side: Side) -> bool {
        self.path == at.path && self.pair == at.id.row / 2 && self.side == Some(side)
    }

    pub(super) fn in_file(&self, path: &SharedString) -> bool {
        &self.path == path
    }

    pub(super) fn move_id(&self, side: Side) -> Option<usize> {
        self.moved.filter(|_| self.side == Some(side))
    }
}

#[derive(Default)]
pub(super) struct CodeReview {
    pub(super) expanded: ExpandedCodeContext,
    stops: Vec<usize>,
    arrival: Option<(CodeAnchor, usize)>,
}

impl CodeReview {
    pub(super) fn update_stops(&mut self, rows: &[DiffRow], files: &HashMap<String, ContentState>) {
        self.stops.clear();
        let mut file = None;
        let mut path = None;
        for (ix, row) in rows.iter().enumerate() {
            let at = match row {
                DiffRow::ContentSplit { at, .. } | DiffRow::ContentUnified { at, .. } => at,
                _ => continue,
            };
            if path != Some(&at.path) {
                path = Some(&at.path);
                file = match files.get(at.path.as_ref()) {
                    Some(ContentState::Ready(file)) => Some(&file.code),
                    _ => None,
                };
            }
            let Some(code) = file else { continue };
            let pair = code.pairs()[at.id.row / 2];
            if !code.changed(pair) {
                continue;
            }
            let side = if pair.new.is_some() {
                Side::New
            } else {
                Side::Old
            };
            if !matches!(row, DiffRow::ContentUnified { side: drawn, .. } if *drawn != side) {
                self.stops.push(ix);
            }
        }
        if let Some((at, _)) = self.arrival.take()
            && let Some(index) = at.index(rows)
        {
            self.arrival = Some((at, index));
        }
    }

    pub(super) fn has_stops(&self) -> bool {
        !self.stops.is_empty()
    }

    pub(super) fn arrival(&self) -> Option<&CodeAnchor> {
        self.arrival.as_ref().map(|(anchor, _)| anchor)
    }
}

impl LyrelApp {
    pub(super) fn step_code_change(
        &mut self,
        next: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if view_mode(cx) != DiffViewMode::Content {
            return false;
        }
        let Some(overlay) = self
            .tabs
            .active_mut()
            .and_then(|tab| tab.diff_overlay.as_mut())
        else {
            return false;
        };
        let stops = &overlay.review.stops;
        if stops.is_empty() {
            return false;
        }
        let current = overlay.review.arrival.as_ref().map(|(_, index)| *index);
        let top = overlay.list.logical_scroll_top().item_ix;
        let next_ix = if next {
            stops.partition_point(|ix| current.map_or(*ix < top, |active| *ix <= active))
                % stops.len()
        } else {
            stops
                .partition_point(|ix| *ix < current.unwrap_or(top))
                .checked_sub(1)
                .unwrap_or(stops.len() - 1)
        };
        let ix = stops[next_ix];
        let Some(at) = CodeAnchor::at_row(&overlay.rows[ix]) else {
            return false;
        };
        reveal_code_target(&overlay.list, ix);
        overlay.review.arrival = Some((at, ix));
        window.focus(&overlay.focus_handle, cx);
        cx.notify();
        true
    }

    fn follow_code_move(
        &mut self,
        path: &str,
        side: Side,
        jump: MoveJump,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(overlay) = self
            .tabs
            .active_mut()
            .and_then(|tab| tab.diff_overlay.as_mut())
        else {
            return;
        };
        let found = overlay.rows.iter().enumerate().find_map(|(ix, row)| {
            let (at, old, new) = match row {
                DiffRow::ContentSplit { at, old, new }
                | DiffRow::ContentUnified { at, old, new, .. } => (at, old, new),
                _ => return None,
            };
            let source = if side == Side::Old { old } else { new };
            (at.path.as_ref() == path && *source == Some(jump.peer_line)).then(|| {
                let mut at = CodeAnchor::position(at, side);
                at.moved = Some(jump.id);
                (ix, at)
            })
        });
        if let Some((ix, at)) = found {
            reveal_code_target(&overlay.list, ix);
            overlay.review.arrival = Some((at, ix));
            window.focus(&overlay.focus_handle, cx);
            cx.notify();
        }
    }
}

fn reveal_code_target(list: &gpui_kit::ListState, item_ix: usize) {
    let viewport = list.viewport_bounds();
    if list
        .bounds_for_item(item_ix)
        .is_none_or(|bounds| bounds.top() < viewport.top() || bounds.bottom() > viewport.bottom())
    {
        // Estimated heights after a split/unified resize cannot reliably reveal
        // an offscreen wrapped row by pixel offset. Anchor the source item.
        list.scroll_to(gpui_kit::ListOffset {
            item_ix,
            offset_in_item: px(0.),
        });
    }
}

pub(super) fn fold_button(
    path: &SharedString,
    pairs: &std::ops::Range<usize>,
    app: &gpui_kit::WeakEntity<LyrelApp>,
) -> AnyElement {
    let id = SharedString::from(format!("diff-fold-{path}-{}", pairs.start));
    let label = t_fmt(
        L10nKey::DiffContentElided,
        &[("count", &pairs.len().to_string())],
    );
    let (app, path, start) = (app.clone(), path.clone(), pairs.start);
    Button::new(id)
        .ghost()
        .small()
        .icon(IconName::ChevronDown)
        .label(label)
        .tooltip(t(L10nKey::DiffExpandContext))
        .on_click(move |_, window, cx| {
            app.update(cx, |this, cx| {
                let Some(overlay) = this
                    .tabs
                    .active_mut()
                    .and_then(|tab| tab.diff_overlay.as_mut())
                else {
                    return;
                };
                if overlay
                    .review
                    .expanded
                    .entry(path.clone())
                    .or_default()
                    .insert(start)
                {
                    overlay.rows_key = None;
                    window.focus(&overlay.focus_handle, cx);
                    cx.notify();
                }
            })
            .ok();
        })
        .into_any_element()
}

pub(super) fn move_button(
    at: &RowAt,
    side: Side,
    jump: MoveJump,
    app: &gpui_kit::WeakEntity<LyrelApp>,
) -> Button {
    let (target, icon, message) = match side {
        Side::Old => (Side::New, IconName::ArrowRight, L10nKey::DiffMoveAfter),
        Side::New => (Side::Old, IconName::ArrowLeft, L10nKey::DiffMoveBefore),
    };
    let id = SharedString::from(format!("diff-move-{}-{side:?}-{}", at.path, jump.id));
    let label = t_fmt(message, &[("line", &(jump.peer_line + 1).to_string())]);
    let (app, path) = (app.clone(), at.path.clone());
    Button::new(id)
        .ghost()
        .xsmall()
        .compact()
        .icon(icon)
        .tooltip(label)
        .on_click(move |_, window, cx| {
            app.update(cx, |this, cx| {
                this.follow_code_move(path.as_ref(), target, jump, window, cx)
            })
            .ok();
        })
}
