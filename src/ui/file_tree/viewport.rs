use super::*;

/// One active projection, never a per-project listing store. Host listings remain
/// authoritative; selection and decoration only affect the viewport renderer.
pub(super) struct DerivedRows {
    host: HostId,
    roots: Vec<PathBuf>,
    expanded: HashSet<PathBuf>,
    hidden: bool,
    searching: bool,
    rows: Rc<Vec<TreeRow>>,
}

impl FileTree {
    pub(super) fn invalidate_rows(&mut self) {
        self.derived_rows.get_mut().take();
    }

    pub(super) fn logical_rows(
        &self,
        host: HostId,
        roots: &[PathBuf],
        expanded: &HashSet<PathBuf>,
        searching: bool,
    ) -> Rc<Vec<TreeRow>> {
        let mut cached = self.derived_rows.borrow_mut();
        if let Some(held) = cached.as_ref()
            && held.host == host
            && held.roots == roots
            && held.expanded == *expanded
            && held.hidden == self.show_hidden
            && held.searching == searching
        {
            return Rc::clone(&held.rows);
        }
        let rows = Rc::new(if searching {
            search_rows(&self.search)
        } else {
            self.visible_rows(host, roots, expanded)
        });
        *cached = Some(DerivedRows {
            host,
            roots: roots.to_vec(),
            expanded: expanded.clone(),
            hidden: self.show_hidden,
            searching,
            rows: Rc::clone(&rows),
        });
        rows
    }
}

/// Sampled in-flight disclosure for one directory in the file tree.
pub(super) struct DirDisclosure {
    pub(super) state: crate::ui::tree_disclosure::DisclosureState,
    pub(super) rows: Vec<TreeRow>,
}

#[derive(PartialEq)]
pub(super) enum PresentedRow {
    Tree(usize),
    /// Temporary clipped subtree slot for an animating directory disclosure.
    /// Removed on the frame it settles so the list returns to individual
    /// virtualized `PresentedRow::Tree` items with zero residual clip.
    Disclosure {
        dir: PathBuf,
        progress_bits: u32,
        row_count: usize,
    },
    Names(usize),
    Contents(crate::ui::panel_search::PanelSearchRow),
    Gap,
    Blank,
}

pub(super) struct TreeLayout {
    logical: Rc<Vec<TreeRow>>,
    contents: Rc<Vec<crate::ui::panel_search::PanelSearchRow>>,
    edit: Option<(TreeEditKind, PathBuf, gpui_kit::EntityId)>,
    has_disclosures: bool,
    rows: Rc<Vec<PresentedRow>>,
}

impl FileTree {
    /// Splice the virtual list from the difference between the rows it holds
    /// and the rows this frame wants. Pure viewport bookkeeping: the inputs
    /// are the logical rows, the panel-search section and whether the search
    /// field holds a query.
    pub(super) fn sync_tree_layout(
        &mut self,
        logical: Rc<Vec<TreeRow>>,
        contents: Rc<Vec<crate::ui::panel_search::PanelSearchRow>>,
        searching: bool,
        disclosures: &std::collections::HashMap<PathBuf, DirDisclosure>,
        cx: &App,
    ) -> Rc<Vec<PresentedRow>> {
        let edit = self.editing.as_ref().map(|edit| match edit {
            TreeEdit::NewFile { dir, input } => {
                (TreeEditKind::NewFile, dir.clone(), input.entity_id())
            }
            TreeEdit::NewFolder { dir, input } => {
                (TreeEditKind::NewFolder, dir.clone(), input.entity_id())
            }
            TreeEdit::Rename { path, input } => {
                (TreeEditKind::Rename, path.clone(), input.entity_id())
            }
        });
        let has_disclosures = !disclosures.is_empty();
        if let Some(held) = &self.layout
            && !has_disclosures
            && !held.has_disclosures
            && Rc::ptr_eq(&held.logical, &logical)
            && Rc::ptr_eq(&held.contents, &contents)
            && held.edit == edit
        {
            return Rc::clone(&held.rows);
        }
        let mut rows = Vec::new();
        if searching && !logical.is_empty() {
            rows.push(PresentedRow::Names(
                logical.iter().filter(|r| r.note.is_none()).count(),
            ));
        }
        if logical.is_empty() && !searching {
            rows.push(PresentedRow::Blank);
        }
        if has_disclosures && !searching {
            let mut n = 0;
            while n < logical.len() {
                rows.push(PresentedRow::Tree(n));
                let row = &logical[n];
                if row.note.is_none()
                    && row.entry.is_dir
                    && !row.is_root
                    && let Some(disc) = disclosures.get(&row.entry.path)
                {
                    if disc.state.show_children {
                        rows.push(PresentedRow::Disclosure {
                            dir: row.entry.path.clone(),
                            progress_bits: disc.state.progress.to_bits(),
                            row_count: disc.rows.len(),
                        });
                    }
                    if row.expanded {
                        let parent_depth = row.depth;
                        n += 1;
                        while n < logical.len() && logical[n].depth > parent_depth {
                            n += 1;
                        }
                        continue;
                    }
                }
                n += 1;
            }
        } else {
            rows.extend((0..logical.len()).map(PresentedRow::Tree));
        }
        if searching && !contents.is_empty() {
            rows.push(PresentedRow::Gap);
            rows.extend(contents.iter().cloned().map(PresentedRow::Contents));
        }
        let held = self.layout.as_ref();
        let old = held.map(|held| held.rows.as_slice()).unwrap_or(&[]);
        let same = |a: &PresentedRow, b: &PresentedRow| match (a, b) {
            (PresentedRow::Tree(a), PresentedRow::Tree(b)) => {
                held.is_some_and(|held| held.logical[*a] == logical[*b])
            }
            _ => a == b,
        };
        let prefix = old
            .iter()
            .zip(&rows)
            .take_while(|(a, b)| same(a, b))
            .count();
        let rest = old.len().min(rows.len()) - prefix;
        let suffix = old[old.len() - rest..]
            .iter()
            .rev()
            .zip(rows[rows.len() - rest..].iter().rev())
            .take_while(|(a, b)| same(a, b))
            .count();
        // Splice preserves the logical top row when entries are inserted above
        // the viewport. Unlike reset, it does not undo deliberate scrolling.
        let list = &self.list;
        let top = list.logical_scroll_top();
        let anchor = if top.item_ix == 0 && top.offset_in_item == px(0.) {
            // Pending rows may have no surviving identity. Inserting results
            // must not move a reader at the origin to the end of the insertion.
            Some(top)
        } else {
            old.get(top.item_ix).and_then(|old| {
                rows.iter()
                    .position(|row| same(old, row))
                    .map(|item_ix| gpui_kit::ListOffset {
                        item_ix,
                        offset_in_item: top.offset_in_item,
                    })
            })
        };
        list.splice(prefix..old.len() - suffix, rows.len() - prefix - suffix);
        if held.is_some_and(|held| held.edit != edit) {
            for (ix, row) in rows.iter().enumerate() {
                if let PresentedRow::Tree(n) = row {
                    let path = &logical[*n].entry.path;
                    if edit.as_ref().is_some_and(|(_, edited, _)| edited == path)
                        || held
                            .and_then(|held| held.edit.as_ref())
                            .is_some_and(|(_, edited, _)| edited == path)
                    {
                        // The same domain row now measures a different height.
                        list.splice(ix..ix + 1, 1);
                    }
                }
            }
        }
        if let Some(edit) = &self.editing {
            let path = match edit {
                TreeEdit::NewFile { dir, .. } | TreeEdit::NewFolder { dir, .. } => dir,
                TreeEdit::Rename { path, .. } => path,
            };
            if let Some(ix) = rows.iter().position(|row| matches!(row,
                PresentedRow::Tree(n) if logical[*n].note.is_none() && logical[*n].entry.path == *path))
            {
                // Keep the single measured folder+input item alive while its
                // input owns focus, even if the user scrolls it off screen.
                list.splice_focusable(ix..ix + 1, [Some(edit.input().read(cx).focus_handle(cx))]);
            }
        }
        list.clone().with_uniform_item_height(px(TREE_ROW_H));
        if let Some(anchor) = anchor {
            list.scroll_to(anchor);
        }
        if let Some((_, path, _)) = &edit
            && held.map(|held| &held.edit) != Some(&edit)
            && let Some(ix) = rows.iter().position(|row| matches!(row,
                PresentedRow::Tree(n) if logical[*n].note.is_none() && logical[*n].entry.path == *path))
        {
            // The item now includes the input below its folder. Keep that box,
            // not merely the folder's old height, within the viewport.
            list.scroll_to(gpui_kit::ListOffset { item_ix: ix, offset_in_item: px(0.) });
        }
        let rows = Rc::new(rows);
        self.layout = Some(TreeLayout {
            logical,
            contents,
            edit,
            has_disclosures,
            rows: Rc::clone(&rows),
        });
        rows
    }
}
