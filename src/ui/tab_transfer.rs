//! Moving panes between tabs and moving tabs across windows and workspaces (#554).
//!
//! Eligibility for cross-workspace moves is evaluated per pane against each
//! pane's actual owning daemon (including native SSH panes inside remote
//! workspaces) both when rendering menus and again atomically at commit time.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{ActiveTheme as _, Sizable as _, WindowExt as _, v_flex};
use gpui_kit::{
    App, Axis, Context, EntityId, ParentElement as _, SharedString, Styled as _, Window, px,
};
use lyrel_core::core::machine::TabId;
use lyrel_core::host::HostId;
use lyrel_ui_base::i18n::{L10nKey, t};
use lyrel_ui_base::session::{RemoteRef, WorkspaceId, WorkspaceStore};

use crate::ui::app::LyrelApp;
use crate::ui::notification_history::{Notification, NotificationWindowExt as _};
use crate::ui::pane::PaneSlot;
use crate::ui::tab::Tab;
use crate::ui::windows::WindowRegistry;

/// Why a tab cannot be moved to a given target window or workspace.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TabTransferIneligible {
    SingleTab,
    NoOtherWorkspace,
    PaneConnecting,
    MixedHosts,
    HostMismatch,
    LocalSshInRemote,
    TargetDisconnected,
    ServerUnsupported,
}

impl TabTransferIneligible {
    pub(crate) fn reason(self) -> &'static str {
        match self {
            Self::SingleTab => t(L10nKey::TabTransferReasonSingleTab),
            Self::NoOtherWorkspace => t(L10nKey::TabTransferReasonNoOtherWorkspace),
            Self::PaneConnecting => t(L10nKey::TabTransferReasonPaneConnecting),
            Self::MixedHosts => t(L10nKey::TabTransferReasonMixedHosts),
            Self::HostMismatch => t(L10nKey::TabTransferReasonHostMismatch),
            Self::LocalSshInRemote => t(L10nKey::TabTransferReasonLocalSshInRemote),
            Self::TargetDisconnected => t(L10nKey::TabTransferReasonTargetDisconnected),
            Self::ServerUnsupported => t(L10nKey::TabTransferReasonServerUnsupported),
        }
    }
}

/// The actual daemon hosting `slot`, regardless of which workspace currently
/// displays it. Native SSH panes inside a remote workspace have a local route
/// and therefore resolve to `HostId::LOCAL`. Returns `None` while a pane is
/// still connecting without a daemon pane ID.
pub(crate) fn pane_owner_host(slot: &PaneSlot, cx: &App) -> Option<HostId> {
    match slot {
        PaneSlot::Ready(view) => {
            let view = view.read(cx);
            if view.pane_route().is_local() {
                Some(HostId::LOCAL)
            } else {
                Some(
                    view.workspace()
                        .map_or(HostId::LOCAL, |ws| ws.target.host_id()),
                )
            }
        }
        PaneSlot::Connecting(pending) => {
            let pending = pending.read(cx);
            pending.restore_pane()?;
            Some(
                pending
                    .workspace()
                    .map_or(HostId::LOCAL, |ws| ws.target.host_id()),
            )
        }
        PaneSlot::Next(_) => None,
    }
}

/// Resolves the single owning daemon for every pane in `tab`.
///
/// Refuses if any pane is still connecting without a daemon pane ID, or if the
/// tab mixes panes owned by different daemons (for example, a remote workspace
/// pane alongside a local native SSH pane).
pub(crate) fn tab_owning_host(
    tab: &Tab,
    source_workspace: WorkspaceId,
    cx: &App,
) -> Result<HostId, TabTransferIneligible> {
    if tab.is_asleep() {
        return Ok(WorkspaceStore::host_of(cx, source_workspace));
    }
    let leaves = tab.pane.leaves();
    if leaves.is_empty() {
        return Ok(WorkspaceStore::host_of(cx, source_workspace));
    }
    let mut owner: Option<HostId> = None;
    for slot in &leaves {
        let Some(host) = pane_owner_host(slot, cx) else {
            return Err(TabTransferIneligible::PaneConnecting);
        };
        match owner {
            None => owner = Some(host),
            Some(prev) if prev == host => {}
            Some(_) => return Err(TabTransferIneligible::MixedHosts),
        }
    }
    Ok(owner.unwrap_or_else(|| WorkspaceStore::host_of(cx, source_workspace)))
}

/// Evaluates whether `tab` (currently in `source_ws`) can move into `target_ws`
/// keeping every running process intact.
pub(crate) fn tab_workspace_eligibility(
    tab: &Tab,
    source_ws: WorkspaceId,
    target_ws: WorkspaceId,
    cx: &App,
) -> Result<(), TabTransferIneligible> {
    if source_ws == target_ws {
        return Err(TabTransferIneligible::NoOtherWorkspace);
    }
    let pane_host = tab_owning_host(tab, source_ws, cx)?;
    let target_host = WorkspaceStore::host_of(cx, target_ws);
    if pane_host != target_host {
        if pane_host.is_local()
            && !target_host.is_local()
            && WorkspaceStore::remote_ref(cx, source_ws).is_some()
        {
            return Err(TabTransferIneligible::LocalSshInRemote);
        }
        return Err(TabTransferIneligible::HostMismatch);
    }
    if !target_host.is_local() && !WorkspaceStore::machine_is_connected(cx, target_ws) {
        return Err(TabTransferIneligible::TargetDisconnected);
    }
    if crate::ui::tree_sync::host_supports_tab_transfer(cx, target_host) == Some(false) {
        return Err(TabTransferIneligible::ServerUnsupported);
    }
    Ok(())
}

/// Evaluates whether the tab at `index` in `app` can move into a new window.
pub(crate) fn tab_new_window_eligibility(
    app: &LyrelApp,
    index: usize,
    cx: &App,
) -> Result<HostId, TabTransferIneligible> {
    if app.tabs.len() <= 1 {
        return Err(TabTransferIneligible::SingleTab);
    }
    let Some(tab) = app.tabs.get(index) else {
        return Err(TabTransferIneligible::SingleTab);
    };
    let pane_host = tab_owning_host(tab, app.workspace, cx)?;
    if !pane_host.is_local() && !WorkspaceStore::machine_is_connected(cx, app.workspace) {
        return Err(TabTransferIneligible::TargetDisconnected);
    }
    if crate::ui::tree_sync::host_supports_tab_transfer(cx, pane_host) == Some(false) {
        return Err(TabTransferIneligible::ServerUnsupported);
    }
    Ok(pane_host)
}

/// Canonical workspace order for Previous / Next Workspace navigation.
pub(crate) fn ordered_workspaces(cx: &App) -> Vec<WorkspaceId> {
    let store = WorkspaceStore::all(cx);
    let mut order: Vec<WorkspaceId> = store.numbered().map(|w| w.id).collect();
    for view in &store.views {
        if !order.contains(&view.id) {
            order.push(view.id);
        }
    }
    for ws in WindowRegistry::registered_workspaces(cx) {
        if !order.contains(&ws) {
            order.push(ws);
        }
    }
    order
}

/// Previous (`forward == false`) or Next (`forward == true`) workspace in
/// canonical order, wrapping around the ends.
pub(crate) fn adjacent_workspace(
    current: WorkspaceId,
    forward: bool,
    cx: &App,
) -> Option<WorkspaceId> {
    let order = ordered_workspaces(cx);
    if order.len() <= 1 {
        return None;
    }
    let pos = order.iter().position(|id| *id == current)?;
    let next = if forward {
        (pos + 1) % order.len()
    } else {
        (pos + order.len() - 1) % order.len()
    };
    (order[next] != current).then_some(order[next])
}

/// Human-readable label for a workspace in menus.
pub(crate) fn workspace_label(ws: WorkspaceId, cx: &App) -> String {
    let store = WorkspaceStore::all(cx);
    if let Some(view) = store.get(ws) {
        let host = view.host_id();
        let machine_ws = view.host.as_ref().map_or(ws, |r| r.workspace);
        if let Some(machine) = crate::ui::machine_mirror::MachineMirrors::machine(cx, host)
            && let Some(mws) = machine.workspaces.iter().find(|w| w.id == machine_ws)
        {
            return crate::ui::machine_mirror::display_name_of(mws, &machine.panes);
        }
        if let Some(label) = view.label.as_ref().filter(|l| !l.trim().is_empty()) {
            return label.clone();
        }
    }
    ws.to_string().chars().take(8).collect()
}

/// Target workspace entry for the tab context menu's "Move Tab to Workspace"
/// submenu.
#[derive(Clone, Debug)]
pub(crate) struct WorkspaceMoveOption {
    pub(crate) workspace: WorkspaceId,
    pub(crate) label: String,
    pub(crate) eligibility: Result<(), TabTransferIneligible>,
}

/// All other workspaces with their current eligibility for `tab`.
pub(crate) fn workspace_move_options(
    tab: &Tab,
    source_ws: WorkspaceId,
    cx: &App,
) -> Vec<WorkspaceMoveOption> {
    ordered_workspaces(cx)
        .into_iter()
        .filter(|id| *id != source_ws)
        .map(|workspace| WorkspaceMoveOption {
            workspace,
            label: workspace_label(workspace, cx),
            eligibility: tab_workspace_eligibility(tab, source_ws, workspace, cx),
        })
        .collect()
}

impl LyrelApp {
    /// Other awake tabs in this workspace that can accept a moved pane.
    pub(crate) fn pane_move_targets(
        &self,
        source_tab_index: usize,
        window: &Window,
        cx: &App,
    ) -> Vec<(usize, TabId, String)> {
        self.tabs
            .iter()
            .enumerate()
            .filter(|(i, tab)| {
                *i != source_tab_index && !tab.is_asleep() && tab.pane.first_leaf().is_some()
            })
            .map(|(i, tab)| {
                let title = tab
                    .name()
                    .clone()
                    .unwrap_or_else(|| tab.leaf_title(Some(window), cx));
                (i, tab.id(), title)
            })
            .collect()
    }

    /// Invoked by the `MovePaneToTab` action (keyboard / command palette).
    ///
    /// When other awake tabs exist, opens a target picker offering both
    /// existing tabs and a new tab. When no other awake tabs exist (e.g., a
    /// single split tab), detaches directly into a new tab.
    pub(crate) fn move_pane_to_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let active_index = self.tabs.active_index();
        let Some(tab) = self.tabs.get(active_index) else {
            return;
        };
        let Some(slot) = tab
            .pane
            .focused_leaf(window, cx)
            .or_else(|| tab.focus_target(cx))
        else {
            return;
        };
        let pane_id = slot.entity_id();
        let multiple = tab.pane.leaves().len() > 1;
        let targets = self.pane_move_targets(active_index, window, cx);
        if targets.is_empty() {
            if multiple {
                self.detach_pane(pane_id, active_index + 1, window, cx);
            }
            return;
        }
        self.open_move_pane_to_tab_picker(pane_id, multiple, targets, window, cx);
    }

    fn open_move_pane_to_tab_picker(
        &mut self,
        pane_id: EntityId,
        can_new_tab: bool,
        targets: Vec<(usize, TabId, String)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let app = cx.entity().downgrade();
        window.open_dialog(cx, move |dialog, _window, cx| {
            let mut list = v_flex().gap(px(4.)).w_full();
            if can_new_tab {
                let app = app.clone();
                list = list.child(
                    Button::new("move-pane-target-new-tab")
                        .ghost()
                        .small()
                        .w_full()
                        .label(t(L10nKey::PaneMoveToNewTab))
                        .on_click(move |_, window, cx| {
                            window.close_dialog(cx);
                            let _ = app.update(cx, |this, cx| {
                                let at = this.tabs.active_index() + 1;
                                this.detach_pane(pane_id, at, window, cx);
                            });
                        }),
                );
            }
            for (idx, target_tab_id, title) in &targets {
                let app = app.clone();
                let target_tab_id = *target_tab_id;
                let row_label = format!("{}. {title}", idx + 1);
                list = list.child(
                    Button::new(SharedString::from(format!(
                        "move-pane-target-tab-{target_tab_id}"
                    )))
                    .ghost()
                    .small()
                    .w_full()
                    .label(row_label)
                    .on_click(move |_, window, cx| {
                        window.close_dialog(cx);
                        let _ = app.update(cx, |this, cx| {
                            this.move_pane_to_existing_tab(pane_id, target_tab_id, window, cx);
                        });
                    }),
                );
            }
            dialog
                .title(t(L10nKey::PaneMoveToTabTitle))
                .w(px(360.))
                .overlay_closable(true)
                .keyboard(true)
                .child(
                    v_flex()
                        .gap(px(8.))
                        .text_color(cx.theme().foreground)
                        .child(list),
                )
        });
    }

    /// Moves `pane` from the active tab into the existing tab identified by
    /// `target_tab_id`, keeping the exact `TerminalView` / running process
    /// intact. If `pane` was the sole pane of the source tab, the now-empty
    /// source tab is removed.
    pub(crate) fn move_pane_to_existing_tab(
        &mut self,
        pane: EntityId,
        target_tab_id: TabId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let source_index = self.tabs.active_index();
        let Some(mut target_index) = self.tabs.iter().position(|t| t.id() == target_tab_id) else {
            return false;
        };
        if source_index == target_index || self.tabs[target_index].is_asleep() {
            return false;
        }
        let Some(target_leaf) = self.tabs[target_index]
            .focus_target(cx)
            .or_else(|| self.tabs[target_index].pane.first_leaf())
        else {
            return false;
        };

        self.remember_active_pane(window, cx);
        let source_leaf_count = self.tabs[source_index].pane.leaves().len();
        let slot = if source_leaf_count > 1 {
            let Some(slot) = self.tabs[source_index].detach_pane(pane) else {
                return false;
            };
            slot
        } else {
            let Some(sole) = self.tabs[source_index].pane.first_leaf() else {
                return false;
            };
            if sole.entity_id() != pane {
                return false;
            }
            self.tabs.remove(source_index);
            if source_index < target_index {
                target_index -= 1;
            }
            sole
        };

        if !self.tabs[target_index].pane.split_leaf(
            target_leaf.entity_id(),
            Axis::Horizontal,
            false,
            slot.clone(),
        ) {
            return false;
        }

        self.maximized = None;
        self.pane_drag.borrow_mut().take();
        self.tabs.select(target_index);
        self.focus_leaf(&slot, window, cx);
        self.save_session(cx);
        cx.notify();
        true
    }

    pub(crate) fn move_active_tab_to_new_window(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let index = self.tabs.active_index();
        self.move_tab_to_new_window(index, window, cx);
    }

    /// Moves the tab at `index` into a brand-new window without restarting any
    /// process. Re-checks eligibility at commit time so no partial move occurs.
    pub(crate) fn move_tab_to_new_window(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let target_host = match tab_new_window_eligibility(self, index, cx) {
            Ok(host) => host,
            Err(reason) => {
                window.notify_app(Notification::warning(reason.reason()), cx);
                return false;
            }
        };

        let new_ws = if target_host.is_local() {
            WorkspaceStore::claim(cx, None)
        } else {
            let Some(source_remote) = WorkspaceStore::remote_ref(cx, self.workspace) else {
                window.notify_app(
                    Notification::warning(TabTransferIneligible::HostMismatch.reason()),
                    cx,
                );
                return false;
            };
            let remote_ws_id = WorkspaceId::new();
            let mut remote_ref = RemoteRef::new(source_remote.target, remote_ws_id);
            remote_ref.via = source_remote.via;
            WorkspaceStore::claim_remote(cx, remote_ref)
        };

        let Some((moved_tab, fallback_tree)) = self.take_tab_for_transfer(index, window, cx) else {
            return false;
        };
        let moved_id = moved_tab.id();
        let source_ws = self.workspace;

        crate::ui::tree_sync::transfer_tab(cx, source_ws, new_ws, moved_id, fallback_tree, true);
        crate::ui::windows::open_with_tab(cx, new_ws, moved_tab);
        self.finish_source_after_transfer(window, cx);
        true
    }

    pub(crate) fn move_active_tab_to_adjacent_workspace(
        &mut self,
        forward: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(target) = adjacent_workspace(self.workspace, forward, cx) else {
            window.notify_app(
                Notification::warning(TabTransferIneligible::NoOtherWorkspace.reason()),
                cx,
            );
            return;
        };
        let index = self.tabs.active_index();
        self.move_tab_to_workspace(index, target, window, cx);
    }

    /// Atomically moves the tab at `index` into `target_ws`, keeping every
    /// running process, scrollback buffer, and interactive state intact.
    ///
    /// Re-checks eligibility at commit time: if `target_ws` lost eligibility
    /// (for example, disconnected or a native SSH pane was added), the entire
    /// tab remains in its original workspace with zero partial moves.
    pub(crate) fn move_tab_to_workspace(
        &mut self,
        index: usize,
        target_ws: WorkspaceId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(tab) = self.tabs.get(index) else {
            return false;
        };
        if let Err(reason) = tab_workspace_eligibility(tab, self.workspace, target_ws, cx) {
            window.notify_app(Notification::warning(reason.reason()), cx);
            return false;
        }

        let Some((moved_tab, fallback_tree)) = self.take_tab_for_transfer(index, window, cx) else {
            return false;
        };
        let moved_id = moved_tab.id();
        let source_ws = self.workspace;

        crate::ui::tree_sync::transfer_tab(
            cx,
            source_ws,
            target_ws,
            moved_id,
            fallback_tree,
            false,
        );

        // If the target workspace is open in another window, hand the live Tab
        // directly to that window so zero views or processes are recreated.
        if let (Some(target_app), Some(target_handle)) = (
            WindowRegistry::app_for(cx, target_ws).and_then(|w| w.upgrade()),
            WindowRegistry::window_for(cx, target_ws),
        ) {
            let mut moved = Some(moved_tab);
            let _ = target_handle.update(cx, |_, target_window, cx| {
                target_window.activate_window();
                if let Some(tab) = moved.take() {
                    target_app.update(cx, |app, cx| {
                        app.accept_transferred_tab(tab, target_window, cx);
                    });
                }
            });
        }

        self.finish_source_after_transfer(window, cx);
        true
    }

    /// Receive a live `Tab` transferred from another window/workspace.
    pub(crate) fn accept_transferred_tab(
        &mut self,
        tab: Tab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        tab.group.set(None);
        let at = self.tabs.len();
        self.tabs.push(tab);
        self.tabs.select(at);
        self.maximized = None;
        self.focus_active(window, cx);
        self.save_session(cx);
        cx.notify();
    }

    fn take_tab_for_transfer(
        &mut self,
        index: usize,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<(Tab, Option<lyrel_core::core::machine::Tab>)> {
        if index >= self.tabs.len() {
            return None;
        }
        let remote_window = WorkspaceStore::remote_ref(cx, self.workspace).is_some();
        let fallback_tree = self.tabs.get(index).and_then(|tab| {
            let root =
                crate::ui::tree_sync::projection::logical_node(&tab.pane, remote_window, cx)?;
            Some(lyrel_core::core::machine::Tab {
                id: tab.id(),
                name: tab.name().clone(),
                group: None,
                last_auto: tab.auto_group.borrow().clone(),
                root,
                presentation: tab.presentation().clone(),
                hibernated: tab.is_asleep(),
            })
        });
        let moved = self.tabs.remove(index);
        if self.maximized.as_ref().is_some_and(|view| {
            moved
                .pane
                .leaves()
                .iter()
                .any(|slot| slot.entity_id() == view.entity_id())
        }) {
            self.maximized = None;
        }
        if self.renaming.as_ref().is_some_and(|r| r.tab == moved.id()) {
            self.renaming = None;
        }
        Some((moved, fallback_tree))
    }

    fn finish_source_after_transfer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.wake_active_if_asleep(window, cx);
        self.focus_active(window, cx);
        self.save_session(cx);
        cx.notify();
    }
}
