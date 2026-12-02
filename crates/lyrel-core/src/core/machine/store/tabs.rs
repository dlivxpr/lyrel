//! Tab identity, ordering, hibernation, and recently-closed transactions.

use std::io;

use crate::core::group_key::{AutoKey, GroupId};
use crate::core::session::WorkspaceId;

use super::{MachineStore, SubscriberId};
use crate::core::machine::operations::{
    collect_orphan_panes, find_tab, find_workspace, heal_active_tab, not_found, prune_closed,
    references, refuse, register_pane,
};
use crate::core::machine::{
    AcceptedReopen, CLOSED_TAB_TTL, ClosedTab, LayoutDelta, Machine, PaneSeed, Remembered,
    ReopenedTab, Tab, TabCloseReason, TabId,
};

impl MachineStore {
    pub fn tab_create(
        &self,
        workspace: WorkspaceId,
        at: Option<usize>,
        pane: PaneSeed,
        id: Option<TabId>,
        origin: Option<SubscriberId>,
    ) -> io::Result<Tab> {
        self.tab_create_with_focus(workspace, at, pane, id, true, origin)
    }

    pub fn tab_create_with_focus(
        &self,
        workspace: WorkspaceId,
        at: Option<usize>,
        pane: PaneSeed,
        id: Option<TabId>,
        focus: bool,
        origin: Option<SubscriberId>,
    ) -> io::Result<Tab> {
        let live = self.seed_is_live(pane.pane);
        self.mutate(origin, |m| {
            if let Some(id) = id
                && m.workspaces.iter().any(|w| {
                    w.tabs.iter().any(|t| t.id == id) || w.closed.iter().any(|c| c.tab.id == id)
                })
            {
                return Err(refuse(format!("tab {id} already exists")));
            }
            register_pane(m, pane.clone(), live)?;
            let ws = find_workspace(m, workspace)?;
            let mut tab = Tab::leaf(pane.pane);
            if let Some(id) = id {
                tab.id = id;
            }
            let tab = tab;
            let at = at.unwrap_or(ws.tabs.len()).min(ws.tabs.len());
            let should_activate = focus || ws.active_tab.is_none();
            ws.tabs.insert(at, tab.clone());
            let mut deltas = vec![(
                workspace,
                LayoutDelta::TabCreated {
                    at,
                    tab: tab.clone(),
                    focus,
                },
            )];
            if should_activate {
                let active = tab.id;
                ws.active_tab = Some(active);
                deltas.push((workspace, LayoutDelta::ActiveTabChanged { tab: active }));
            }
            Ok((tab, deltas))
        })
    }

    pub fn tab_close(
        &self,
        workspace: WorkspaceId,
        tab: TabId,
        origin: Option<SubscriberId>,
    ) -> io::Result<Vec<u64>> {
        self.mutate(origin, |m| {
            let ws = find_workspace(m, workspace)?;
            let index = ws
                .tabs
                .iter()
                .position(|t| t.id == tab)
                .ok_or_else(|| not_found(format!("workspace {workspace} has no tab {tab}")))?;
            ws.tabs.remove(index);
            ws.accepted_reopen = ws.accepted_reopen.filter(|receipt| receipt.tab != tab);
            let mut deltas = vec![(
                workspace,
                LayoutDelta::TabClosed {
                    tab,
                    reason: TabCloseReason::Explicit,
                },
            )];
            if let Some(active) = heal_active_tab(ws, index) {
                deltas.push((workspace, LayoutDelta::ActiveTabChanged { tab: active }));
            }
            let orphans = collect_orphan_panes(m);
            m.panes.retain(|p| !orphans.contains(&p.id));
            Ok((orphans, deltas))
        })
    }

    /// [`Self::tab_close`] for a tab the user closed and may want back: the tab
    /// leaves the workspace exactly as a close takes it, and lands at the end
    /// of the workspace's [`closed`](Workspace::closed) list instead of being
    /// forgotten, with its panes' records kept for the reopen to read.
    ///
    /// `held` is every pane the closing client had in the tab. Ones the tree
    /// never recorded there come back as strays, for the caller to end
    /// outright. The list is trimmed to [`MAX_CLOSED_TABS`] and
    /// [`CLOSED_TAB_TTL`] in the same mutation, measured from `now` (seconds
    /// since the epoch) so the rule can be tested without a clock.
    ///
    /// Other windows hear the same explicit `TabClosed` a plain close raises.
    pub fn tab_close_remembered(
        &self,
        workspace: WorkspaceId,
        tab: TabId,
        held: &[u64],
        now: u64,
        origin: Option<SubscriberId>,
    ) -> io::Result<Remembered> {
        self.mutate(origin, |m| {
            let ws = find_workspace(m, workspace)?;
            let index = ws
                .tabs
                .iter()
                .position(|t| t.id == tab)
                .ok_or_else(|| not_found(format!("workspace {workspace} has no tab {tab}")))?;
            let mut closed = ws.tabs.remove(index);
            ws.accepted_reopen = ws.accepted_reopen.filter(|receipt| receipt.tab != tab);
            // A tab closed asleep comes back awake: reopening is itself the
            // wake, through the same restore.
            closed.hibernated = false;
            let stopped = closed.root.pane_ids();
            ws.closed.push(ClosedTab {
                tab: closed,
                closed_at: now,
                reopening_since: None,
                reopen_attempt: None,
            });
            let mut deltas = vec![(
                workspace,
                LayoutDelta::TabClosed {
                    tab,
                    reason: TabCloseReason::Explicit,
                },
            )];
            if let Some(active) = heal_active_tab(ws, index) {
                deltas.push((workspace, LayoutDelta::ActiveTabChanged { tab: active }));
            }
            // The caller stops these panes as soon as this returns. The records
            // stay for the reopen, but must not go on saying the panes run:
            // `lyrel wait` reads `live` to tell a shell from an exited pane, and
            // would otherwise wait on a closed one forever.
            for record in m.panes.iter_mut().filter(|p| stopped.contains(&p.id)) {
                record.live = false;
                record.reopening = false;
            }
            let outgrown = prune_closed(m, now);
            let orphans = collect_orphan_panes(m);
            m.panes.retain(|p| !orphans.contains(&p.id));
            let strays = held
                .iter()
                .copied()
                .filter(|p| !stopped.contains(p) && !references(m, *p))
                .collect();
            let dropped = outgrown
                .into_iter()
                .filter(|p| orphans.contains(p))
                .collect();
            Ok((
                Remembered {
                    stopped,
                    strays,
                    dropped,
                },
                deltas,
            ))
        })
    }

    /// Reserve one reopen per workspace. The bounded reservation continues
    /// to reference every predecessor until the original layout is accepted.
    pub fn tab_reopen(
        &self,
        workspace: WorkspaceId,
        tab: Option<TabId>,
        now: u64,
        origin: Option<SubscriberId>,
    ) -> io::Result<(Option<ReopenedTab>, Vec<u64>)> {
        self.mutate(origin, |m| {
            find_workspace(m, workspace)?;
            let outgrown = prune_closed(m, now);
            let orphans = collect_orphan_panes(m);
            m.panes.retain(|p| !orphans.contains(&p.id));
            let dropped: Vec<u64> = outgrown
                .into_iter()
                .filter(|p| orphans.contains(p))
                .collect();
            let ws = find_workspace(m, workspace)?;
            if let Some(receipt) = ws.accepted_reopen {
                if tab.is_some_and(|id| id != receipt.tab) {
                    return Err(refuse("another reopened tab is awaiting confirmation"));
                }
                let position = ws.tabs.iter().position(|t| t.id == receipt.tab).unwrap();
                let tab = ws.tabs[position].clone();
                let reopened =
                    reopen_result(m, tab, receipt.attempt, receipt.closed_at, Some(position));
                return Ok(((Some(reopened), dropped), Vec::new()));
            }
            let at = match tab {
                Some(id) => ws.closed.iter().rposition(|c| c.tab.id == id),
                None => ws
                    .closed
                    .iter()
                    .position(|c| c.reopening_since.is_some())
                    .or_else(|| ws.closed.len().checked_sub(1)),
            };
            let Some(at) = at else {
                return Ok(((None, dropped), Vec::new()));
            };
            if ws.closed[at].reopening_since.is_none()
                && ws.closed.iter().any(|c| c.reopening_since.is_some())
            {
                return Err(refuse("another closed tab is already being reopened"));
            }
            let entry = &mut ws.closed[at];
            entry.reopening_since.get_or_insert(now);
            let attempt = *entry.reopen_attempt.get_or_insert_with(uuid::Uuid::new_v4);
            let tab = entry.tab.clone();
            let closed_at = entry.closed_at;
            let reopened = reopen_result(m, tab, attempt, closed_at, None);
            Ok(((Some(reopened), dropped), Vec::new()))
        })
    }

    pub fn tab_accept_reopen(
        &self,
        workspace: WorkspaceId,
        tab: TabId,
        attempt: uuid::Uuid,
        at: usize,
        now: u64,
        origin: Option<SubscriberId>,
    ) -> io::Result<ReopenedTab> {
        self.mutate(origin, |m| {
            let ws = find_workspace(m, workspace)?;
            if let Some(receipt) = ws.accepted_reopen {
                if receipt.tab == tab
                    && receipt.attempt == attempt
                    && let Some(position) = ws.tabs.iter().position(|t| t.id == tab)
                {
                    let open = ws.tabs[position].clone();
                    return Ok((
                        reopen_result(m, open, attempt, receipt.closed_at, Some(position)),
                        Vec::new(),
                    ));
                }
                if now.saturating_sub(receipt.accepted_at) < CLOSED_TAB_TTL.as_secs()
                    && ws.tabs.iter().any(|t| t.id == receipt.tab)
                {
                    return Err(refuse("another reopened tab is awaiting confirmation"));
                }
            }
            let closed = ws
                .closed
                .iter()
                .position(|c| {
                    c.tab.id == tab
                        && c.reopen_attempt == Some(attempt)
                        && c.reopening_since.is_some()
                        && crate::core::machine::operations::closed_tab_is_retained(c, now)
                })
                .ok_or_else(|| {
                    not_found(format!("workspace {workspace} has no reserved tab {tab}"))
                })?;
            let closed = ws.closed.remove(closed);
            let restored = closed.tab;
            let at = at.min(ws.tabs.len());
            ws.tabs.insert(at, restored.clone());
            ws.active_tab = Some(tab);
            ws.accepted_reopen = Some(AcceptedReopen {
                tab,
                attempt,
                closed_at: closed.closed_at,
                accepted_at: now,
            });
            for record in m.panes.iter_mut().filter(|p| restored.root.contains(p.id)) {
                record.reopening = true;
            }
            let deltas = vec![
                (
                    workspace,
                    LayoutDelta::TabCreated {
                        at,
                        tab: restored.clone(),
                        focus: true,
                    },
                ),
                (workspace, LayoutDelta::ActiveTabChanged { tab }),
            ];
            Ok((
                reopen_result(m, restored, attempt, closed.closed_at, Some(at)),
                deltas,
            ))
        })
    }

    pub fn tab_finish_reopen(
        &self,
        workspace: WorkspaceId,
        attempt: uuid::Uuid,
        origin: Option<SubscriberId>,
    ) -> io::Result<()> {
        self.mutate(origin, |m| {
            let ws = find_workspace(m, workspace)?;
            ws.accepted_reopen = ws
                .accepted_reopen
                .filter(|receipt| receipt.attempt != attempt);
            Ok(((), Vec::new()))
        })
    }

    /// Drop the closed tabs that have aged past [`CLOSED_TAB_TTL`], with their
    /// records. Answers the panes dropped, whose stored screens the caller
    /// forgets. Run by the daemon on a timer, so an entry expires on time
    /// whether or not anyone closes or reopens a tab.
    pub fn expire_closed_tabs(&self, now: u64) -> Vec<u64> {
        let expired = self.mutate(None, |m| {
            let outgrown = prune_closed(m, now);
            if outgrown.is_empty() {
                return Ok((Vec::new(), Vec::new()));
            }
            let orphans = collect_orphan_panes(m);
            m.panes.retain(|p| !orphans.contains(&p.id));
            let dropped = outgrown
                .into_iter()
                .filter(|p| orphans.contains(p))
                .collect();
            Ok((dropped, Vec::new()))
        });
        expired.unwrap_or_else(|e| {
            log::warn!("could not expire closed tabs: {e}");
            Vec::new()
        })
    }

    pub fn tab_rename(
        &self,
        workspace: WorkspaceId,
        tab: TabId,
        name: Option<String>,
        origin: Option<SubscriberId>,
    ) -> io::Result<()> {
        self.mutate(origin, |m| {
            let t = find_tab(m, workspace, tab)?;
            t.name = name.clone();
            Ok(((), vec![(workspace, LayoutDelta::TabRenamed { tab, name })]))
        })
    }

    pub fn tab_move(
        &self,
        workspace: WorkspaceId,
        tab: TabId,
        to: usize,
        origin: Option<SubscriberId>,
    ) -> io::Result<()> {
        self.mutate(origin, |m| {
            let ws = find_workspace(m, workspace)?;
            let from = ws
                .tabs
                .iter()
                .position(|t| t.id == tab)
                .ok_or_else(|| not_found(format!("workspace {workspace} has no tab {tab}")))?;
            let moved = ws.tabs.remove(from);
            let to = to.min(ws.tabs.len());
            ws.tabs.insert(to, moved);
            Ok(((), vec![(workspace, LayoutDelta::TabMoved { tab, to })]))
        })
    }

    /// Atomically transfer `tab` from workspace `from` to workspace `to` on the
    /// same machine, keeping every pane record and running process intact.
    ///
    /// Workspace-scoped sidebar group membership is cleared because `GroupId`s
    /// belong to the source workspace. Emits `TabClosed` (plus `ActiveTabChanged`
    /// if healed) on `from` and `TabCreated` + `ActiveTabChanged` on `to`.
    pub fn tab_move_to_workspace(
        &self,
        from: WorkspaceId,
        to: WorkspaceId,
        tab: TabId,
        at: Option<usize>,
        origin: Option<SubscriberId>,
    ) -> io::Result<Tab> {
        if from == to {
            return Err(refuse("cannot move a tab to the same workspace"));
        }
        self.mutate(origin, |m| {
            let from_idx = m
                .workspaces
                .iter()
                .position(|w| w.id == from)
                .ok_or_else(|| not_found(format!("no workspace {from} on this machine")))?;
            let to_idx = m
                .workspaces
                .iter()
                .position(|w| w.id == to)
                .ok_or_else(|| not_found(format!("no workspace {to} on this machine")))?;
            if m.workspaces[from_idx].foreign_view.is_some()
                || m.workspaces[to_idx].foreign_view.is_some()
            {
                return Err(refuse(
                    "cannot transfer tabs across foreign-view sidecar workspaces",
                ));
            }
            if m.workspaces[to_idx].tabs.iter().any(|t| t.id == tab) {
                return Err(refuse(format!(
                    "target workspace {to} already contains tab {tab}"
                )));
            }
            let tab_idx = m.workspaces[from_idx]
                .tabs
                .iter()
                .position(|t| t.id == tab)
                .ok_or_else(|| not_found(format!("workspace {from} has no tab {tab}")))?;

            let mut moved = m.workspaces[from_idx].tabs.remove(tab_idx);
            m.workspaces[from_idx].accepted_reopen = m.workspaces[from_idx]
                .accepted_reopen
                .filter(|receipt| receipt.tab != tab);
            let healed_active = heal_active_tab(&mut m.workspaces[from_idx], tab_idx);

            // Sidebar groups are workspace-scoped; clear pinned group ID.
            moved.group = None;

            let insert_at = at
                .unwrap_or(m.workspaces[to_idx].tabs.len())
                .min(m.workspaces[to_idx].tabs.len());
            m.workspaces[to_idx].tabs.insert(insert_at, moved.clone());
            m.workspaces[to_idx].active_tab = Some(moved.id);

            let mut deltas = vec![(
                from,
                LayoutDelta::TabClosed {
                    tab,
                    reason: TabCloseReason::Explicit,
                },
            )];
            if let Some(active) = healed_active {
                deltas.push((from, LayoutDelta::ActiveTabChanged { tab: active }));
            }
            deltas.push((
                to,
                LayoutDelta::TabCreated {
                    at: insert_at,
                    tab: moved.clone(),
                    focus: true,
                },
            ));
            deltas.push((to, LayoutDelta::ActiveTabChanged { tab: moved.id }));
            Ok((moved, deltas))
        })
    }

    /// Put a tab to sleep, or mark it awake again. Answers the panes the tab
    /// holds, which for a tab going to sleep are the ones whoever asked is now
    /// expected to stop — see [`ControlRequest::TabSetHibernated`].
    ///
    /// Only the mark changes here. The panes stay in the tab and in the pane
    /// list, so the facts a wake needs survive the processes: waking hands the
    /// same ids to the ordinary restore, which spawns successors and swaps
    /// them in with `pane_replace`. Setting the mark a tab already has is not
    /// a change and raises no delta.
    ///
    /// The delta is `TabRestructured` carrying the whole tab rather than a
    /// variant of its own, so a client that predates the mark still decodes
    /// it — it reads the same tab back, minus a field it does not know.
    ///
    /// [`ControlRequest::TabSetHibernated`]: crate::daemon::control::ControlRequest::TabSetHibernated
    /// Read a tab's current pane IDs and hibernation flag without mutating the
    /// tree. Used by phase 1 of two-phase hibernation to save every pane's
    /// history before marking the tab asleep or stopping any process.
    pub fn tab_hibernation_panes(
        &self,
        workspace: WorkspaceId,
        tab: TabId,
    ) -> io::Result<(Vec<u64>, bool)> {
        let m = self.machine();
        let ws = m
            .workspaces
            .iter()
            .find(|w| w.id == workspace)
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "workspace not found"))?;
        let t = ws
            .tabs
            .iter()
            .find(|t| t.id == tab)
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "tab not found"))?;
        Ok((t.root.pane_ids(), t.hibernated))
    }

    /// Read every non-hibernated tab in `workspace` together with its pane IDs.
    /// Used by `ControlRequest::WorkspaceStop` to stop every shell in a
    /// workspace while keeping its layout intact (#558).
    pub fn workspace_active_tabs(
        &self,
        workspace: WorkspaceId,
    ) -> io::Result<Vec<(TabId, Vec<u64>)>> {
        let m = self.machine();
        let ws = m
            .workspaces
            .iter()
            .find(|w| w.id == workspace)
            .ok_or_else(|| not_found(format!("no workspace {workspace} on this machine")))?;
        Ok(ws
            .tabs
            .iter()
            .filter(|t| !t.hibernated)
            .map(|t| (t.id, t.root.pane_ids()))
            .collect())
    }

    pub fn tab_set_hibernated(
        &self,
        workspace: WorkspaceId,
        tab: TabId,
        hibernated: bool,
        origin: Option<SubscriberId>,
    ) -> io::Result<Vec<u64>> {
        self.mutate(origin, |m| {
            let t = find_tab(m, workspace, tab)?;
            let panes = t.root.pane_ids();
            if t.hibernated == hibernated {
                return Ok((panes, Vec::new()));
            }
            t.hibernated = hibernated;
            let delta = LayoutDelta::TabRestructured {
                tab: Box::new(t.clone()),
                pane: None,
                focus: false,
            };
            Ok((panes, vec![(workspace, delta)]))
        })
    }

    pub fn tab_set_group(
        &self,
        workspace: WorkspaceId,
        tab: TabId,
        group: Option<GroupId>,
        last_auto: Option<AutoKey>,
        origin: Option<SubscriberId>,
    ) -> io::Result<()> {
        self.mutate(origin, |m| {
            let t = find_tab(m, workspace, tab)?;
            t.group = group;
            t.last_auto = last_auto.clone();
            Ok((
                (),
                vec![(
                    workspace,
                    LayoutDelta::TabRegrouped {
                        tab,
                        group,
                        last_auto,
                    },
                )],
            ))
        })
    }
}

fn reopen_result(
    m: &Machine,
    tab: Tab,
    attempt: uuid::Uuid,
    closed_at: u64,
    position: Option<usize>,
) -> ReopenedTab {
    let panes = m
        .panes
        .iter()
        .filter(|p| tab.root.contains(p.id))
        .cloned()
        .collect();
    ReopenedTab {
        tab,
        attempt,
        closed_at,
        position: position.map(|at| at as u64),
        panes,
    }
}
