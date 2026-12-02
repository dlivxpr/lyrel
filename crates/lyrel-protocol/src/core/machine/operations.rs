//! Pure machine-tree validation and bookkeeping; no locks, disk, or publication.

use std::io;

use crate::core::session::WorkspaceId;

use super::{
    CLOSED_TAB_TTL, ClosedTab, MAX_CLOSED_TABS, MAX_PANES, Machine, PaneSeed, Tab, TabId, Workspace,
};

pub fn refuse(msg: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, msg.into())
}

pub fn not_found(msg: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::NotFound, msg.into())
}

pub fn find_workspace(m: &mut Machine, id: WorkspaceId) -> io::Result<&mut Workspace> {
    m.workspaces
        .iter_mut()
        .find(|w| w.id == id)
        .ok_or_else(|| not_found(format!("no workspace {id} on this machine")))
}

pub fn find_tab(m: &mut Machine, workspace: WorkspaceId, tab: TabId) -> io::Result<&mut Tab> {
    let ws = find_workspace(m, workspace)?;
    ws.tabs
        .iter_mut()
        .find(|t| t.id == tab)
        .ok_or_else(|| not_found(format!("workspace {workspace} has no tab {tab}")))
}

pub fn heal_active_tab(ws: &mut Workspace, removed: usize) -> Option<TabId> {
    let named = ws
        .active_tab
        .is_some_and(|active| ws.tabs.iter().any(|t| t.id == active));
    if named || ws.tabs.is_empty() {
        ws.active_tab = ws.active_tab.filter(|_| named);
        return None;
    }
    let active = ws.tabs[removed.min(ws.tabs.len() - 1)].id;
    ws.active_tab = Some(active);
    Some(active)
}

/// A pane registers once. The existing record, if unreferenced, still supplies
/// any facts its new seed does not know.
pub fn register_pane(m: &mut Machine, seed: PaneSeed, live: bool) -> io::Result<()> {
    if references(m, seed.pane) {
        return Err(refuse(format!(
            "pane {} is already part of this machine's tree",
            seed.pane
        )));
    }
    if let Some(record) = m.panes.iter_mut().find(|p| p.id == seed.pane) {
        let kept = std::mem::replace(record, seed.into_record(live));
        record.title = kept.title;
        record.osc_title = kept.osc_title;
        if record.cwd.is_none() {
            record.cwd = kept.cwd;
        }
        if record.agent.is_none() {
            record.agent = kept.agent;
        }
        if record.shell.is_none() {
            record.shell = kept.shell;
        }
        return Ok(());
    }
    if m.panes.len() >= MAX_PANES {
        return Err(refuse(format!(
            "this machine's tree already references {MAX_PANES} panes"
        )));
    }
    m.panes.push(seed.into_record(live));
    Ok(())
}

/// Whether a tab names `pane` — an open one, or one a workspace keeps to
/// reopen. A closed tab's panes are still the tree's: their records and stored
/// screens are what the reopen is made of.
pub fn references(m: &Machine, pane: u64) -> bool {
    m.workspaces.iter().any(|w| {
        w.tabs.iter().any(|t| t.root.contains(pane))
            || w.closed.iter().any(|c| c.tab.root.contains(pane))
            || w.pending_closes.iter().any(|p| p.pane_ids.contains(&pane))
    })
}

pub fn collect_orphan_panes(m: &Machine) -> Vec<u64> {
    m.panes
        .iter()
        .map(|p| p.id)
        .filter(|id| !references(m, *id))
        .collect()
}

pub fn closed_tab_is_retained(entry: &ClosedTab, now: u64) -> bool {
    now.saturating_sub(entry.reopening_since.unwrap_or(entry.closed_at)) < CLOSED_TAB_TTL.as_secs()
}

/// A pending reopen gets its own slot. Trim only the oldest ordinary closes.
pub fn trim_closed_tab_capacity(closed: &mut Vec<ClosedTab>, mut dropped: impl FnMut(&ClosedTab)) {
    let ordinary = closed
        .iter()
        .filter(|entry| entry.reopening_since.is_none())
        .count();
    let mut excess = ordinary.saturating_sub(MAX_CLOSED_TABS);
    closed.retain(|entry| {
        if excess == 0 || entry.reopening_since.is_some() {
            return true;
        }
        excess -= 1;
        dropped(entry);
        false
    });
}

/// Trim recently closed tabs to their TTL and newest [`MAX_CLOSED_TABS`]. A
/// reserved reopen keeps its own TTL starting at selection and has a separate
/// slot. Returns predecessor panes that lost this reference.
///
/// An entry stamped in the future — a clock set back since it closed — counts
/// as just closed rather than as expired: losing it to a clock change would be
/// a surprise, keeping it a little longer is not.
pub fn prune_closed(m: &mut Machine, now: u64) -> Vec<u64> {
    let ttl = CLOSED_TAB_TTL.as_secs();
    let mut dropped = Vec::new();
    for ws in &mut m.workspaces {
        ws.accepted_reopen = ws.accepted_reopen.filter(|receipt| {
            now.saturating_sub(receipt.accepted_at) < ttl
                && ws.tabs.iter().any(|tab| tab.id == receipt.tab)
        });
        ws.closed.retain(|c| {
            let keep = closed_tab_is_retained(c, now);
            if !keep {
                dropped.extend(c.tab.root.pane_ids());
            }
            keep
        });
        trim_closed_tab_capacity(&mut ws.closed, |entry| {
            dropped.extend(entry.tab.root.pane_ids())
        });
    }
    dropped
}

pub fn clamp_ratio(ratio: f32) -> io::Result<f32> {
    if !ratio.is_finite() {
        return Err(refuse("a split ratio must be a finite number"));
    }
    Ok(ratio.clamp(0.05, 0.95))
}
