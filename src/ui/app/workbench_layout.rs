//! Native document layout requests use the workspace's authenticated Control link.

use std::io;
use std::sync::Arc;

use lyrel_core::core::machine::workbench::{
    BlockId, WorkbenchLayoutChange, WorkbenchLayoutOp, WorkbenchLayoutSnapshot, WorkbenchReceipt,
    WorkbenchResult,
};
use lyrel_core::daemon::control::{ControlClient, ControlRequest, ReplyOk, feature};

use super::*;
use lyrel_core::core::machine::{Axis as LayoutAxis, workbench::WorkbenchBlock};
use lyrel_workbench_editor::code_editor::{BufferId, GroupId};

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(super) struct CodeView(pub(super) TabId, pub(super) GroupId, pub(super) BufferId);

pub(super) struct CodeBlock {
    workspace: WorkspaceId,
    id: BlockId,
}

pub(crate) fn authority(
    cx: &mut App,
    workspace: WorkspaceId,
) -> Option<(Arc<ControlClient>, WorkspaceId)> {
    let host = WorkspaceStore::host_of(cx, workspace);
    let client = crate::ui::tree_sync::control_for(cx, host)?;
    if !client.hello().has_feature(feature::WORKBENCH_LAYOUT) {
        return None;
    }
    Some((
        client,
        crate::ui::tree_sync::tree_workspace_id(cx, workspace),
    ))
}

pub(crate) fn snapshot(
    client: &ControlClient,
    workspace: WorkspaceId,
) -> io::Result<WorkbenchLayoutSnapshot> {
    let ReplyOk::Path(envelope) = client.call(ControlRequest::workbench_layout(workspace))? else {
        return Err(io::Error::other(
            "the workspace did not return a layout snapshot",
        ));
    };
    serde_json::from_str(&envelope).map_err(io::Error::other)
}

pub(crate) fn prepare(
    layout: &WorkbenchLayoutSnapshot,
    operation: WorkbenchLayoutOp,
) -> WorkbenchLayoutChange {
    WorkbenchLayoutChange {
        op_id: uuid::Uuid::new_v4(),
        expected_layout_rev: layout.layout.revision,
        operation,
        mandatory: vec![],
    }
}

pub(crate) fn submit(
    client: &ControlClient,
    workspace: WorkspaceId,
    change: WorkbenchLayoutChange,
) -> io::Result<u64> {
    let ReplyOk::Path(envelope) =
        client.call(ControlRequest::workbench_change(workspace, change))?
    else {
        return Err(io::Error::other(
            "the workspace did not return a layout receipt",
        ));
    };
    let receipt: WorkbenchReceipt = serde_json::from_str(&envelope).map_err(io::Error::other)?;
    match receipt.result {
        WorkbenchResult::Applied => Ok(receipt.revision),
        WorkbenchResult::Stale => Err(io::Error::other(format!(
            "The layout changed to revision {}. Review it before retrying.",
            receipt.revision
        ))),
        WorkbenchResult::Invalid => Err(io::Error::other(
            "This block is no longer available in the layout.",
        )),
        WorkbenchResult::IdentifierReused => Err(io::Error::other(
            "The layout operation identifier was already used.",
        )),
        WorkbenchResult::Unknown => Err(io::Error::other(
            "The layout operation receipt has expired.",
        )),
    }
}

pub(crate) fn refresh_window(cx: &mut App, workspace: WorkspaceId) {
    let registry = crate::ui::windows::WindowRegistry::app_for(cx, workspace)
        .and_then(|app| app.upgrade())
        .zip(crate::ui::windows::WindowRegistry::window_for(
            cx, workspace,
        ));
    if let Some((app, handle)) = registry {
        let _ = handle.update(cx, |_, window, cx| {
            app.update(cx, |app, cx| app.refresh_workbench(window, cx));
        });
    }
}

#[derive(serde::Deserialize)]
struct CodePayload {
    tab: TabId,
    host: u64,
    path: std::path::PathBuf,
}

#[derive(serde::Deserialize)]
struct DiffPayload {
    tab: Option<TabId>,
    host: u64,
    cwd: std::path::PathBuf,
    path: Option<String>,
}

fn code_neighbour(
    root: &lyrel_core::core::machine::PaneNode<BlockId>,
    leaf: BlockId,
    is_code: &impl Fn(BlockId) -> bool,
) -> Option<(BlockId, bool)> {
    use lyrel_core::core::machine::PaneNode;
    let PaneNode::Split { a, b, .. } = root else {
        return None;
    };
    if a.contains(leaf) {
        code_neighbour(a, leaf, is_code).or_else(|| {
            b.pane_ids()
                .into_iter()
                .find(|id| is_code(*id))
                .map(|id| (id, true))
        })
    } else if b.contains(leaf) {
        code_neighbour(b, leaf, is_code).or_else(|| {
            a.pane_ids()
                .into_iter()
                .rev()
                .find(|id| is_code(*id))
                .map(|id| (id, false))
        })
    } else {
        None
    }
}

impl LyrelApp {
    pub(crate) fn workbench_diff_position(&self, id: BlockId) -> Option<(BlockId, bool)> {
        let (_, layout) = self
            .workbench_layout
            .as_ref()
            .filter(|(owner, _)| *owner == self.workspace)?;
        code_neighbour(layout.root.as_ref()?, id, &|id| {
            layout
                .blocks
                .get(&id)
                .is_some_and(|block| block.kind() == "code")
        })
    }

    pub(crate) fn move_workbench_diff(
        &mut self,
        id: BlockId,
        anchor: BlockId,
        first: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.edit_workbench_layout(
            window,
            cx,
            move |layout| {
                let blocks = &layout.layout.blocks;
                (blocks.contains_key(&id) && blocks.contains_key(&anchor)).then_some(
                    WorkbenchLayoutOp::Move {
                        id,
                        anchor,
                        axis: LayoutAxis::Horizontal,
                        first,
                    },
                )
            },
            |_, _, _| {},
        );
    }

    pub(crate) fn refresh_workbench(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let owner = self.workspace;
        let Some((client, workspace)) = authority(cx, owner) else {
            return;
        };
        let reader = Arc::clone(&client);
        let fetch = cx.background_spawn(async move { snapshot(&reader, workspace) });
        cx.spawn_in(window, async move |app, cx| {
            if let Ok(snapshot) = fetch.await {
                let _ = app.update_in(cx, |app, window, cx| {
                    if app.workspace == owner
                        && authority(cx, owner).is_some_and(|(current, remote)| {
                            remote == workspace && Arc::ptr_eq(&current, &client)
                        })
                    {
                        app.apply_workbench_layout(snapshot.layout, window, cx);
                    }
                });
            }
        })
        .detach();
    }

    fn apply_workbench_layout(
        &mut self,
        layout: lyrel_core::core::machine::workbench::WorkbenchLayout,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.workbench_layout.as_ref().is_some_and(|(owner, last)| {
            *owner == self.workspace && last.revision >= layout.revision
        }) {
            return;
        }
        let order = layout
            .root
            .as_ref()
            .map(|root| root.pane_ids())
            .unwrap_or_default();
        let codes: Vec<_> = order
            .iter()
            .filter_map(|id| {
                let block = layout
                    .blocks
                    .get(id)
                    .filter(|block| block.kind() == "code")?;
                Some((
                    *id,
                    serde_json::from_str::<CodePayload>(block.raw_payload()).ok()?,
                ))
            })
            .collect();
        let diffs: Vec<_> = order
            .iter()
            .filter_map(|id| {
                let block = layout
                    .blocks
                    .get(id)
                    .filter(|block| block.kind() == "staged-diff")?;
                Some((
                    *id,
                    serde_json::from_str::<DiffPayload>(block.raw_payload()).ok()?,
                ))
            })
            .collect();
        self.restore_next_terminals(&layout, window, cx);
        let old = self.workbench_layout.replace((self.workspace, layout));
        let departed: Vec<_> = self
            .code_blocks
            .iter()
            .filter(|(_, block)| {
                block.workspace == self.workspace
                    && old.as_ref().is_some_and(|(owner, prior)| {
                        *owner == self.workspace && prior.blocks.contains_key(&block.id)
                    })
                    && !codes.iter().any(|(id, _)| *id == block.id)
            })
            .map(|(view, _)| *view)
            .collect();
        for view in departed {
            self.code_blocks.remove(&view);
            let shared = self.buffer_refs(view.2) > 1;
            self.editor.update(cx, |editor, cx| {
                editor.finish_close_composition(view.2, shared, view.0, view.1, window, cx)
            });
            if let Some(code) = self
                .tabs
                .iter_mut()
                .find(|tab| tab.id() == view.0)
                .and_then(|tab| tab.code.as_deref_mut())
            {
                code.close_in_group(view.2, view.1);
            }
            if self.buffer_refs(view.2) == 0 {
                self.editor.update(cx, |editor, cx| {
                    if !editor.park_code_draft(view.2) {
                        editor.drop_buffer(view.2, cx);
                    }
                });
            }
        }
        for tab in self.tabs.iter_mut() {
            if tab
                .diff_overlay
                .as_ref()
                .and_then(|diff| diff.block)
                .is_some_and(|id| !diffs.iter().any(|(key, _)| *key == id))
            {
                tab.diff_overlay = None;
            }
        }
        for (id, diff) in diffs {
            let anchored = self
                .workbench_diff_position(id)
                .and_then(|(anchor, _)| codes.iter().find(|(code, _)| *code == anchor))
                .map(|(_, code)| code.tab);
            let tab = anchored
                .or(diff.tab)
                .or_else(|| self.tabs.get(self.tabs.active_index()).map(|tab| tab.id()));
            let Some(ix) = tab.and_then(|tab| self.tab_index_of(tab)) else {
                continue;
            };
            if self.tabs[ix].diff_overlay.is_some() {
                continue;
            }
            if let Some(from) = self
                .tabs
                .iter()
                .position(|tab| tab.diff_overlay.as_ref().and_then(|diff| diff.block) == Some(id))
            {
                let view = self
                    .tabs
                    .get_mut(from)
                    .and_then(|tab| tab.diff_overlay.take());
                if let Some(tab) = self.tabs.get_mut(ix) {
                    tab.diff_overlay = view;
                }
                if ix == self.tabs.active_index() {
                    self.spawn_diff_probe(cx);
                }
            } else {
                self.mount_diff_presentation(
                    ix,
                    false,
                    Some(id),
                    HostId(diff.host),
                    diff.cwd,
                    crate::ui::scm::diff::DiffSource::Staged,
                    diff.path,
                    window,
                    cx,
                );
            }
        }
        for (id, file) in codes {
            if self.code_blocks.values().any(|block| block.id == id) {
                continue;
            }
            let Some(host) =
                lyrel_ui_base::host_registry::HostRegistry::lookup(cx, HostId(file.host))
            else {
                continue;
            };
            let Some(tab) = self.tabs.iter_mut().find(|tab| tab.id() == file.tab) else {
                continue;
            };
            let group = tab.code.get_or_insert_with(Default::default).group();
            let window_host = self.spawn_host(cx);
            let reused = self.editor.update(cx, |editor, cx| {
                editor.open_on_host_at(
                    host,
                    &file.path,
                    None,
                    None,
                    self.workspace,
                    file.tab,
                    Some(group),
                    window_host,
                    window,
                    cx,
                )
            });
            if let Some(buffer) = reused {
                self.editor_show_in_tab(file.tab, buffer, true, window, cx);
            }
        }
        cx.notify();
    }

    pub(super) fn publish_code_view(
        &mut self,
        view: CodeView,
        anchor: Option<CodeView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.code_blocks.contains_key(&view) {
            return;
        }
        let Some(file) = self
            .editor
            .read(cx)
            .buffers()
            .get(view.2)
            .filter(|file| file.input.code().is_some() && !file.is_untitled())
        else {
            return;
        };
        let payload =
            serde_json::json!({"tab": view.0, "host": file.host.id().0, "path": file.path});
        let workspace = self.workspace;
        if let Some(id) = self
            .workbench_layout
            .as_ref()
            .filter(|(owner, _)| *owner == workspace)
            .and_then(|(_, layout)| {
                layout.blocks.iter().find_map(|(id, block)| {
                    if block.kind() != "code"
                        || self.code_blocks.values().any(|block| block.id == *id)
                    {
                        return None;
                    }
                    let spec = serde_json::from_str::<CodePayload>(block.raw_payload()).ok()?;
                    (spec.tab == view.0 && spec.host == file.host.id().0 && spec.path == file.path)
                        .then_some(*id)
                })
            })
        {
            self.code_blocks.insert(view, CodeBlock { workspace, id });
            return;
        }
        let preferred = anchor
            .and_then(|key| self.code_blocks.get(&key))
            .map(|block| block.id);
        let id = uuid::Uuid::new_v4();
        let block = WorkbenchBlock::new("code".into(), payload.to_string());
        if self.edit_workbench_layout(
            window,
            cx,
            move |layout| {
                Some(WorkbenchLayoutOp::Split {
                    anchor: preferred
                        .filter(|id| layout.layout.blocks.contains_key(id))
                        .or_else(|| first_leaf(layout)),
                    id,
                    block,
                    axis: LayoutAxis::Horizontal,
                    first: false,
                })
            },
            move |app, window, cx| {
                let shown = app
                    .tabs
                    .iter()
                    .find(|tab| tab.id() == view.0)
                    .and_then(|tab| tab.code.as_deref())
                    .is_some_and(|code| {
                        (code.group() == view.1 && code.files.contains(&view.2))
                            || code.split.as_ref().is_some_and(|group| {
                                group.id == view.1 && group.files.contains(&view.2)
                            })
                    });
                if !shown {
                    app.remove_code_view(view, window, cx);
                }
            },
        ) {
            self.code_blocks.insert(view, CodeBlock { workspace, id });
        }
    }

    pub(super) fn remove_code_view(
        &mut self,
        view: CodeView,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(block) = self.code_blocks.remove(&view) else {
            return;
        };
        if block.workspace != self.workspace {
            return;
        }
        let id = block.id;
        self.edit_workbench_layout(
            window,
            cx,
            move |layout| {
                layout
                    .layout
                    .blocks
                    .contains_key(&id)
                    .then_some(WorkbenchLayoutOp::Close { id })
            },
            |_, _, _| {},
        );
    }

    pub(crate) fn edit_workbench_layout(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        operation: impl FnOnce(&WorkbenchLayoutSnapshot) -> Option<WorkbenchLayoutOp> + Send + 'static,
        applied: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) -> bool {
        let owner = self.workspace;
        let Some((client, workspace)) = authority(cx, owner) else {
            return false;
        };
        let reader = Arc::clone(&client);
        let work = cx.background_spawn(async move {
            let layout = snapshot(&reader, workspace)?;
            Ok::<_, io::Error>(operation(&layout).map(|op| prepare(&layout, op)))
        });
        cx.spawn_in(window, async move |app, cx| {
            let result = match work.await {
                Ok(Some(change)) => {
                    let mut link = client;
                    let executor = cx.background_executor().clone();
                    let answer = |link: Arc<ControlClient>, change| {
                        executor.spawn(async move { submit(&link, workspace, change) })
                    };
                    let mut result = answer(Arc::clone(&link), change.clone()).await;
                    if result.as_ref().is_err_and(link_interrupted) {
                        // Only the exact submitted command can recover from a
                        // lost reply. A stale answer is a separate user decision.
                        for _ in 0..50 {
                            let next = app
                                .update(cx, |app, cx| {
                                    (app.workspace == owner).then(|| authority(cx, owner))
                                })
                                .ok()
                                .flatten();
                            let Some(next) = next else { break };
                            if let Some((peer, remote_workspace)) = next
                                && remote_workspace == workspace
                                && !Arc::ptr_eq(&peer, &link)
                            {
                                link = peer;
                                result = answer(Arc::clone(&link), change.clone()).await;
                                break;
                            }
                            executor.timer(std::time::Duration::from_millis(200)).await;
                        }
                    }
                    result.map(|_| ())
                }
                Ok(None) => Ok(()),
                Err(error) => Err(error),
            };
            let _ = app.update_in(cx, |app, window, cx| {
                if app.workspace != owner {
                    return;
                }
                match result {
                    Ok(()) => applied(app, window, cx),
                    Err(error) => lyrel_ui_base::host_ops::HostOps::notify_err(
                        window,
                        cx,
                        t(L10nKey::EditorStripAllFiles),
                        &error,
                    ),
                }
                app.refresh_workbench(window, cx);
            });
        })
        .detach();
        true
    }
}

fn link_interrupted(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::BrokenPipe
            | io::ErrorKind::ConnectionAborted
            | io::ErrorKind::ConnectionReset
            | io::ErrorKind::NotConnected
            | io::ErrorKind::UnexpectedEof
            | io::ErrorKind::TimedOut
    )
}

pub(crate) fn first_leaf(layout: &WorkbenchLayoutSnapshot) -> Option<BlockId> {
    let mut node = layout.layout.root.as_ref()?;
    loop {
        match node {
            lyrel_core::core::machine::PaneNode::Leaf { pane } => return Some(*pane),
            lyrel_core::core::machine::PaneNode::Split { a, .. } => node = a,
        }
    }
}
