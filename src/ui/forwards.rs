//! Desktop SSH Port Forward lifecycle manager backed by real `lyrel_host::ssh_forward::ActiveTunnel`
//! processes (no fake UI-only state arrays).
//!
//! Each entry owns its live `ActiveTunnel` handle, probes TCP readiness on startup,
//! tracks real liveness via `check_alive()`, and terminates cleanly on toggle-off,
//! delete, session disconnect, or drop.

use lyrel_host::ssh_forward::{ActiveTunnel, TunnelKind, TunnelSpec};
use lyrel_wire::terminal::SshHost;

use crate::ui::right_panel::{ForwardKindUi, ManagedForwardItem};

pub(crate) fn ui_kind_to_tunnel_kind(kind: ForwardKindUi) -> TunnelKind {
    match kind {
        ForwardKindUi::Local => TunnelKind::Local,
        ForwardKindUi::Remote => TunnelKind::Remote,
        ForwardKindUi::Dynamic => TunnelKind::Dynamic,
    }
}

pub(crate) fn tunnel_kind_to_ui_kind(kind: TunnelKind) -> ForwardKindUi {
    match kind {
        TunnelKind::Local => ForwardKindUi::Local,
        TunnelKind::Remote => ForwardKindUi::Remote,
        TunnelKind::Dynamic => ForwardKindUi::Dynamic,
    }
}

struct ForwardEntry {
    id: u64,
    spec: TunnelSpec,
    enabled: bool,
    starting: bool,
    error: Option<String>,
    tunnel: Option<ActiveTunnel>,
}

impl ForwardEntry {
    fn stop_tunnel(&mut self) {
        if let Some(tunnel) = self.tunnel.take() {
            tunnel.stop();
        }
        self.starting = false;
    }
}

/// Manages real SSH port forwarding tunnels for a workbench window.
#[derive(Default)]
pub(crate) struct ForwardManager {
    next_id: u64,
    entries: Vec<ForwardEntry>,
}

impl ForwardManager {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    #[allow(dead_code)]
    pub(crate) fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub(crate) fn has_running(&self) -> bool {
        self.entries
            .iter()
            .any(|e| e.tunnel.is_some() || e.starting)
    }

    /// Registers a new forward entry in `starting` state and returns `(id, TunnelSpec)`.
    /// The caller must spawn `start_tunnel_blocking(host, spec)` off the UI thread and
    /// pass the outcome to [`Self::finish_start`].
    pub(crate) fn add_pending(
        &mut self,
        kind: ForwardKindUi,
        bind_port: u16,
        target_host: String,
        target_port: u16,
    ) -> (u64, TunnelSpec) {
        self.next_id = self.next_id.wrapping_add(1).max(1);
        let id = self.next_id;
        let spec = TunnelSpec {
            kind: ui_kind_to_tunnel_kind(kind),
            bind_host: "127.0.0.1".into(),
            bind_port,
            target_host,
            target_port,
        };
        self.entries.push(ForwardEntry {
            id,
            spec: spec.clone(),
            enabled: true,
            starting: true,
            error: None,
            tunnel: None,
        });
        (id, spec)
    }

    /// Records the asynchronous result of starting a tunnel.
    /// If the entry was toggled off or deleted while starting, any newly-created
    /// tunnel is immediately stopped so no child process leaks.
    pub(crate) fn finish_start(&mut self, id: u64, result: Result<ActiveTunnel, String>) {
        let Some(entry) = self.entries.iter_mut().find(|e| e.id == id) else {
            if let Ok(tunnel) = result {
                tunnel.stop();
            }
            return;
        };
        entry.starting = false;
        if !entry.enabled {
            if let Ok(tunnel) = result {
                tunnel.stop();
            }
            return;
        }
        match result {
            Ok(tunnel) => {
                entry.stop_tunnel();
                entry.tunnel = Some(tunnel);
                entry.error = None;
            }
            Err(err) => {
                entry.stop_tunnel();
                entry.error = Some(err);
            }
        }
    }

    /// Marks an entry as failed without spawning (e.g. local-only route has no SSH host).
    pub(crate) fn fail_entry(&mut self, id: u64, err: String) {
        if let Some(entry) = self.entries.iter_mut().find(|e| e.id == id) {
            entry.stop_tunnel();
            entry.error = Some(err);
        }
    }

    /// Toggles the entry at `ix`.
    /// - If enabled: immediately stops the active tunnel and returns `None`.
    /// - If disabled: marks `enabled = true, starting = true` and returns `Some((id, spec))`
    ///   for the caller to start off the UI thread.
    pub(crate) fn toggle_at(&mut self, ix: usize) -> Option<(u64, TunnelSpec)> {
        let entry = self.entries.get_mut(ix)?;
        if entry.enabled {
            entry.enabled = false;
            entry.error = None;
            entry.stop_tunnel();
            None
        } else {
            entry.enabled = true;
            entry.starting = true;
            entry.error = None;
            Some((entry.id, entry.spec.clone()))
        }
    }

    /// Deletes the entry at `ix`, cleanly stopping its tunnel process first.
    pub(crate) fn delete_at(&mut self, ix: usize) -> bool {
        if ix >= self.entries.len() {
            return false;
        }
        let mut removed = self.entries.remove(ix);
        removed.stop_tunnel();
        true
    }

    /// Stops all live tunnels (called on disconnect, route change, or window close).
    pub(crate) fn stop_all(&mut self) {
        for entry in &mut self.entries {
            entry.enabled = false;
            entry.stop_tunnel();
        }
    }

    /// Polls every active tunnel for unexpected child-process exit.
    /// Returns `true` if any entry's live status changed.
    pub(crate) fn refresh_liveness(&mut self) -> bool {
        let mut changed = false;
        for entry in &mut self.entries {
            if let Some(ref mut tunnel) = entry.tunnel {
                if let Err(err) = tunnel.check_alive() {
                    entry.tunnel = None;
                    entry.error = Some(err.to_string());
                    changed = true;
                }
            }
        }
        changed
    }

    /// Produces the immutable view items for `render_info_tab`.
    pub(crate) fn to_ui_items(&self) -> Vec<ManagedForwardItem> {
        self.entries
            .iter()
            .map(|entry| ManagedForwardItem {
                kind: tunnel_kind_to_ui_kind(entry.spec.kind),
                bind_port: entry.spec.bind_port,
                target_host: entry.spec.target_host.clone(),
                target_port: entry.spec.target_port,
                enabled: entry.enabled,
                active: entry.enabled && entry.tunnel.is_some(),
                starting: entry.enabled && entry.starting,
                error: entry.error.clone(),
            })
            .collect()
    }
}

impl Drop for ForwardManager {
    fn drop(&mut self) {
        self.stop_all();
    }
}

/// Blocking helper to be invoked on a background thread.
pub(crate) fn start_tunnel_blocking(
    host: &SshHost,
    spec: TunnelSpec,
) -> Result<ActiveTunnel, String> {
    ActiveTunnel::start(host, spec).map_err(|e| format!("{e:#}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn forward_manager_tracks_pending_fail_toggle_and_delete_without_fake_active() {
        let mut mgr = ForwardManager::new();
        let (id, spec) = mgr.add_pending(ForwardKindUi::Local, 18080, "127.0.0.1".into(), 8080);
        assert_eq!(spec.bind_port, 18080);
        let items = mgr.to_ui_items();
        assert_eq!(items.len(), 1);
        assert!(items[0].enabled);
        assert!(items[0].starting);
        assert!(!items[0].active, "pending tunnel must never report active");

        mgr.fail_entry(id, "port busy".into());
        let items = mgr.to_ui_items();
        assert!(!items[0].starting);
        assert!(!items[0].active);
        assert_eq!(items[0].error.as_deref(), Some("port busy"));

        // Toggle off clears error & stops tunnel.
        assert!(mgr.toggle_at(0).is_none());
        let items = mgr.to_ui_items();
        assert!(!items[0].enabled);
        assert!(!items[0].active);
        assert!(items[0].error.is_none());

        // Toggle back on returns spec to restart.
        let restart = mgr.toggle_at(0);
        assert!(restart.is_some());
        assert!(mgr.to_ui_items()[0].starting);

        // Delete cleans up entry.
        assert!(mgr.delete_at(0));
        assert!(mgr.is_empty());
    }
}
