//! Daemon-owned pending-close retention, undo, and expiry transactions (#547).

use std::io;
use std::time::{Duration, Instant};

use crate::core::session::WorkspaceId;

use super::{MachineStore, SubscriberId};
use crate::core::machine::operations::{
    collect_orphan_panes, find_workspace, heal_active_tab, not_found, prune_closed, references,
};
use crate::core::machine::{
    ClosedTab, LayoutDelta, PENDING_CLOSE_TTL, PendingClose, PendingCloseExpired, PendingCloseId,
    PendingCloseKind, Tab, TabCloseReason, TabId, UndoneClose,
};

/// Environment variable allowing integration tests to override the default
/// 60-second pending-close retention window (in milliseconds).
pub const PENDING_CLOSE_TTL_ENV: &str = "LYREL_PENDING_CLOSE_TTL_MS";

pub(super) fn default_pending_close_ttl() -> Duration {
    std::env::var(PENDING_CLOSE_TTL_ENV)
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .filter(|&ms| ms > 0)
        .map(Duration::from_millis)
        .unwrap_or(PENDING_CLOSE_TTL)
}

impl MachineStore {
    pub fn pending_close_ttl(&self) -> Duration {
        *self.pending_ttl.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn set_pending_close_ttl(&self, ttl: Duration) {
        *self.pending_ttl.lock().unwrap_or_else(|e| e.into_inner()) = ttl;
    }

    /// Close a tab into the daemon-owned pending-close retention table (#547).
    ///
    /// The tab leaves `ws.tabs` immediately and emits `TabClosed`, while its
    /// pane records stay `live` and its processes remain running in the daemon
    /// until either [`Self::undo_close`] restores them or
    /// [`Self::expire_pending_closes`] transitions the tab to 24-hour history.
    ///
    /// Returns `(entry, strays)` where `strays` are panes in `held` that the
    /// tree never recorded and that the caller should terminate immediately.
    pub fn tab_close_pending(
        &self,
        workspace: WorkspaceId,
        tab: TabId,
        held: &[u64],
        now_unix: u64,
        now_mono: Instant,
        origin: Option<SubscriberId>,
    ) -> io::Result<(PendingClose, Vec<u64>)> {
        let ttl = self.pending_close_ttl();
        let deadline = now_mono + ttl;
        let id = PendingCloseId::new_v4();
        let (entry, strays) = self.mutate(origin, |m| {
            let ws = find_workspace(m, workspace)?;
            let tab_index = ws
                .tabs
                .iter()
                .position(|t| t.id == tab)
                .ok_or_else(|| not_found(format!("workspace {workspace} has no tab {tab}")))?;
            let mut closed = ws.tabs.remove(tab_index);
            ws.accepted_reopen = ws.accepted_reopen.filter(|receipt| receipt.tab != tab);
            closed.hibernated = false;
            let pane_ids = closed.root.pane_ids();
            let entry = PendingClose {
                id,
                workspace,
                kind: PendingCloseKind::Tab {
                    tab: closed,
                    tab_index,
                },
                pane_ids: pane_ids.clone(),
                closed_at: now_unix,
                remaining_ms: ttl.as_millis() as u64,
            };
            ws.pending_closes.push(entry.clone());
            let mut deltas = vec![(
                workspace,
                LayoutDelta::TabClosed {
                    tab,
                    reason: TabCloseReason::Explicit,
                },
            )];
            if let Some(active) = heal_active_tab(ws, tab_index) {
                deltas.push((workspace, LayoutDelta::ActiveTabChanged { tab: active }));
            }
            let strays = held
                .iter()
                .copied()
                .filter(|p| !pane_ids.contains(p) && !references(m, *p))
                .collect();
            Ok(((entry, strays), deltas))
        })?;
        self.pending_deadlines
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(id, deadline);
        Ok((entry, strays))
    }

    /// Close a single pane into the daemon-owned pending-close retention table
    /// (#547). If removing the pane empties its tab, the whole tab is retained
    /// as [`PendingCloseKind::Tab`]; otherwise the split pane and its original
    /// sibling relationship are retained as [`PendingCloseKind::Pane`].
    pub fn pane_close_pending(
        &self,
        workspace: WorkspaceId,
        pane: u64,
        now_unix: u64,
        now_mono: Instant,
        origin: Option<SubscriberId>,
    ) -> io::Result<PendingClose> {
        let ttl = self.pending_close_ttl();
        let deadline = now_mono + ttl;
        let id = PendingCloseId::new_v4();
        let entry = self.mutate(origin, |m| {
            let ws = find_workspace(m, workspace)?;
            let tab_index = ws
                .tabs
                .iter()
                .position(|t| t.root.contains(pane))
                .ok_or_else(|| not_found(format!("workspace {workspace} has no pane {pane}")))?;
            let original_tab = ws.tabs[tab_index].clone();
            let position = ws.tabs[tab_index].root.pip_relationship(pane);
            let mut deltas = Vec::new();
            ws.tabs[tab_index].forget_presentation(pane);
            let entry = match ws.tabs[tab_index].root.remove_leaf(pane) {
                None => {
                    let mut closed = original_tab;
                    closed.hibernated = false;
                    ws.tabs.remove(tab_index);
                    ws.accepted_reopen = ws
                        .accepted_reopen
                        .filter(|receipt| receipt.tab != closed.id);
                    deltas.push((
                        workspace,
                        LayoutDelta::TabClosed {
                            tab: closed.id,
                            reason: TabCloseReason::Emptied,
                        },
                    ));
                    if let Some(active) = heal_active_tab(ws, tab_index) {
                        deltas.push((workspace, LayoutDelta::ActiveTabChanged { tab: active }));
                    }
                    PendingClose {
                        id,
                        workspace,
                        kind: PendingCloseKind::Tab {
                            tab: closed,
                            tab_index,
                        },
                        pane_ids: vec![pane],
                        closed_at: now_unix,
                        remaining_ms: ttl.as_millis() as u64,
                    }
                }
                Some(true) => {
                    let tab_id = ws.tabs[tab_index].id;
                    deltas.push((
                        workspace,
                        LayoutDelta::TabRestructured {
                            tab: Box::new(ws.tabs[tab_index].clone()),
                            pane: None,
                            focus: false,
                        },
                    ));
                    PendingClose {
                        id,
                        workspace,
                        kind: PendingCloseKind::Pane {
                            tab_id,
                            tab_index,
                            pane_id: pane,
                            position,
                        },
                        pane_ids: vec![pane],
                        closed_at: now_unix,
                        remaining_ms: ttl.as_millis() as u64,
                    }
                }
                Some(false) => unreachable!("the tab was chosen because it contains the pane"),
            };
            ws.pending_closes.push(entry.clone());
            Ok((entry, deltas))
        })?;
        self.pending_deadlines
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(id, deadline);
        Ok(entry)
    }

    /// List active (unexpired) pending closes for `workspace`, expiring any
    /// overdue entries first and computing fresh `remaining_ms` from the
    /// daemon's monotonic deadlines.
    pub fn pending_close_list(
        &self,
        workspace: WorkspaceId,
        now_unix: u64,
        now_mono: Instant,
    ) -> io::Result<(Vec<PendingClose>, PendingCloseExpired)> {
        let expired = self.expire_pending_closes(now_unix, now_mono);
        let m = self.locked();
        let ws = m
            .workspaces
            .iter()
            .find(|w| w.id == workspace)
            .ok_or_else(|| not_found(format!("no workspace {workspace} on this machine")))?;
        let deadlines = self
            .pending_deadlines
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let entries = ws
            .pending_closes
            .iter()
            .filter_map(|entry| {
                let deadline = deadlines.get(&entry.id).copied()?;
                let remaining = deadline.saturating_duration_since(now_mono);
                if remaining.is_zero() {
                    return None;
                }
                let mut out = entry.clone();
                out.remaining_ms = remaining.as_millis() as u64;
                Some(out)
            })
            .collect();
        Ok((entries, expired))
    }

    /// Undo a daemon-retained pending close (by id, or newest in `workspace`),
    /// restoring the original tab or split pane in its original position.
    /// Overdue entries are expired first so an expired close can never be undone.
    pub fn undo_close(
        &self,
        workspace: WorkspaceId,
        id: Option<PendingCloseId>,
        now_unix: u64,
        now_mono: Instant,
        origin: Option<SubscriberId>,
    ) -> io::Result<(Option<UndoneClose>, PendingCloseExpired)> {
        let expired = self.expire_pending_closes(now_unix, now_mono);
        let mut removed_id = None;
        let undone = self.mutate(origin, |m| {
            let ws = find_workspace(m, workspace)?;
            let pos = match id {
                Some(target) => ws.pending_closes.iter().rposition(|p| p.id == target),
                None => ws.pending_closes.len().checked_sub(1),
            };
            let Some(pos) = pos else {
                return Ok((None, Vec::new()));
            };
            let entry = ws.pending_closes.remove(pos);
            removed_id = Some(entry.id);
            let mut deltas = Vec::new();
            let (restored_tab, restored_index) = match &entry.kind {
                PendingCloseKind::Tab { tab, tab_index } => {
                    let at = (*tab_index).min(ws.tabs.len());
                    ws.tabs.insert(at, tab.clone());
                    ws.active_tab = Some(tab.id);
                    deltas.push((
                        workspace,
                        LayoutDelta::TabCreated {
                            at,
                            tab: tab.clone(),
                            focus: true,
                        },
                    ));
                    deltas.push((workspace, LayoutDelta::ActiveTabChanged { tab: tab.id }));
                    (tab.clone(), at)
                }
                PendingCloseKind::Pane {
                    tab_id,
                    tab_index,
                    pane_id,
                    position,
                } => {
                    if let Some(current_idx) = ws.tabs.iter().position(|t| t.id == *tab_id) {
                        let tab = &mut ws.tabs[current_idx];
                        let anchor = position
                            .siblings()
                            .iter()
                            .copied()
                            .find(|sib| tab.root.contains(*sib))
                            .or_else(|| {
                                tab.visible_root()
                                    .and_then(|root| root.first_other(*pane_id))
                            })
                            .or_else(|| tab.root.first_other(*pane_id));
                        if let Some(anchor) = anchor {
                            tab.root.split_leaf(
                                anchor,
                                *pane_id,
                                position.axis(),
                                position.ratio(),
                                position.first(),
                            );
                        }
                        let restored = tab.clone();
                        ws.active_tab = Some(restored.id);
                        let record = m.panes.iter().find(|p| p.id == *pane_id).cloned();
                        deltas.push((
                            workspace,
                            LayoutDelta::TabRestructured {
                                tab: Box::new(restored.clone()),
                                pane: record,
                                focus: true,
                            },
                        ));
                        deltas.push((
                            workspace,
                            LayoutDelta::ActiveTabChanged { tab: restored.id },
                        ));
                        (restored, current_idx)
                    } else {
                        let id_in_use = ws.tabs.iter().any(|t| t.id == *tab_id)
                            || ws.closed.iter().any(|c| c.tab.id == *tab_id);
                        let mut tab = Tab::leaf(*pane_id);
                        if !id_in_use {
                            tab.id = *tab_id;
                        }
                        let at = (*tab_index).min(ws.tabs.len());
                        ws.tabs.insert(at, tab.clone());
                        ws.active_tab = Some(tab.id);
                        deltas.push((
                            workspace,
                            LayoutDelta::TabCreated {
                                at,
                                tab: tab.clone(),
                                focus: true,
                            },
                        ));
                        deltas.push((workspace, LayoutDelta::ActiveTabChanged { tab: tab.id }));
                        (tab, at)
                    }
                }
            };
            let panes = entry
                .pane_ids
                .iter()
                .filter_map(|pid| m.panes.iter().find(|p| p.id == *pid).cloned())
                .collect();
            Ok((
                Some(UndoneClose {
                    entry,
                    tab: restored_tab,
                    tab_index: restored_index,
                    panes,
                }),
                deltas,
            ))
        })?;
        if let Some(id) = removed_id {
            self.pending_deadlines
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&id);
        }
        Ok((undone, expired))
    }

    /// Expire all pending-close entries whose monotonic deadline has passed.
    ///
    /// Expired tabs move into `ws.closed` (24-hour / 20-entry closed-tab
    /// history) and their panes are returned in `hibernated` so the daemon
    /// saves their screens and stops their processes. Expired single-pane
    /// closes and any history entries evicted by capacity/TTL are returned in
    /// `killed` so the daemon ends them and drops their screens.
    pub fn expire_pending_closes(&self, now_unix: u64, now_mono: Instant) -> PendingCloseExpired {
        let has_overdue = {
            let deadlines = self
                .pending_deadlines
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if deadlines.is_empty() {
                // Also verify no orphaned pending_closes exist without a deadline.
                let m = self.locked();
                m.workspaces.iter().any(|w| !w.pending_closes.is_empty())
            } else {
                deadlines.values().any(|&d| d <= now_mono)
            }
        };
        if !has_overdue {
            return PendingCloseExpired::default();
        }
        let result = self.mutate(None, |m| {
            let mut deadlines = self
                .pending_deadlines
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let mut hibernated = Vec::new();
            let mut killed = Vec::new();
            let mut any_expired = false;

            for ws in &mut m.workspaces {
                let mut remaining = Vec::with_capacity(ws.pending_closes.len());
                for entry in ws.pending_closes.drain(..) {
                    let is_expired = deadlines
                        .get(&entry.id)
                        .is_none_or(|&deadline| deadline <= now_mono);
                    if !is_expired {
                        remaining.push(entry);
                        continue;
                    }
                    any_expired = true;
                    deadlines.remove(&entry.id);
                    match entry.kind {
                        PendingCloseKind::Tab { tab, .. } => {
                            let pane_ids = tab.root.pane_ids();
                            ws.closed.push(ClosedTab {
                                tab,
                                closed_at: entry.closed_at,
                                reopening_since: None,
                                reopen_attempt: None,
                            });
                            for record in m.panes.iter_mut().filter(|p| pane_ids.contains(&p.id)) {
                                record.live = false;
                                record.reopening = false;
                            }
                            hibernated.extend(pane_ids);
                        }
                        PendingCloseKind::Pane { pane_id, .. } => {
                            killed.push(pane_id);
                        }
                    }
                }
                ws.pending_closes = remaining;
            }

            // Prune any deadline keys whose workspace was removed.
            deadlines.retain(|id, _| {
                m.workspaces
                    .iter()
                    .any(|ws| ws.pending_closes.iter().any(|p| p.id == *id))
            });
            drop(deadlines);

            if !any_expired {
                return Ok((PendingCloseExpired::default(), Vec::new()));
            }

            let outgrown = prune_closed(m, now_unix);
            let orphans = collect_orphan_panes(m);
            m.panes.retain(|p| !orphans.contains(&p.id));
            for pane in outgrown {
                if orphans.contains(&pane) {
                    hibernated.retain(|&id| id != pane);
                    if !killed.contains(&pane) {
                        killed.push(pane);
                    }
                }
            }
            Ok((PendingCloseExpired { hibernated, killed }, Vec::new()))
        });
        result.unwrap_or_else(|e| {
            log::warn!("could not expire pending closes: {e}");
            PendingCloseExpired::default()
        })
    }
}
