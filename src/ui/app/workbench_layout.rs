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
    let ReplyOk::Path(envelope) = client.call(ControlRequest::WorkbenchLayout { workspace })?
    else {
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
        client.call(ControlRequest::WorkbenchChange { workspace, change })?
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

impl LyrelApp {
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
