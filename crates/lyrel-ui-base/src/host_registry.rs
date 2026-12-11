use std::collections::HashMap;

use gpui_kit::{App, Global};
use lyrel_foundation::host::local::LocalHost;

pub use lyrel_foundation::host::{Host, HostId, SharedHost};

pub struct HostRegistry {
    hosts: HashMap<HostId, SharedHost>,
    aliases: HashMap<String, HostId>,
}

impl Global for HostRegistry {}

impl Default for HostRegistry {
    fn default() -> Self {
        let mut hosts = HashMap::new();
        hosts.insert(HostId::LOCAL, LocalHost::shared());
        HostRegistry {
            hosts,
            aliases: HashMap::new(),
        }
    }
}

impl HostRegistry {
    pub fn get(cx: &mut App, id: HostId) -> Option<SharedHost> {
        cx.default_global::<HostRegistry>().hosts.get(&id).cloned()
    }

    pub fn lookup(cx: &App, id: HostId) -> Option<SharedHost> {
        match cx.try_global::<HostRegistry>() {
            Some(reg) => reg.hosts.get(&id).cloned(),
            None => id.is_local().then(LocalHost::shared),
        }
    }

    /// Resolves a host by its wire `HostId` string (connection key or alias).
    /// Returns `None` if a non-local host is not actively registered — never
    /// falls back to the local filesystem or local runtime `state_dir`.
    pub fn lookup_by_key(cx: &App, key: &str) -> Option<SharedHost> {
        if key.is_empty() || key == "local" || key == "local-host" {
            return Self::lookup(cx, HostId::LOCAL);
        }
        let reg = cx.try_global::<HostRegistry>()?;
        if let Some(id) = reg.aliases.get(key)
            && let Some(host) = reg.hosts.get(id)
        {
            return Some(host.clone());
        }
        let derived = HostId::from_connection_key(key);
        reg.hosts.get(&derived).cloned()
    }

    pub fn local(cx: &mut App) -> SharedHost {
        HostRegistry::get(cx, HostId::LOCAL).expect("the local host is always registered")
    }

    pub fn insert(cx: &mut App, host: SharedHost) -> Option<SharedHost> {
        let id = host.id();
        cx.default_global::<HostRegistry>().hosts.insert(id, host)
    }

    pub fn insert_with_key(
        cx: &mut App,
        key: impl Into<String>,
        host: SharedHost,
    ) -> Option<SharedHost> {
        let id = host.id();
        let reg = cx.default_global::<HostRegistry>();
        reg.aliases.insert(key.into(), id);
        reg.hosts.insert(id, host)
    }

    pub fn remove(cx: &mut App, id: HostId) -> Option<SharedHost> {
        if id.is_local() {
            return None;
        }
        let reg = cx.default_global::<HostRegistry>();
        reg.aliases.retain(|_, v| *v != id);
        reg.hosts.remove(&id)
    }

    pub fn ids(cx: &mut App) -> Vec<HostId> {
        let mut ids: Vec<HostId> = cx
            .default_global::<HostRegistry>()
            .hosts
            .keys()
            .copied()
            .collect();
        ids.sort_unstable();
        ids
    }

    /// Returns all registered hosts: `HostId::LOCAL` first, followed by all
    /// remaining hosts sorted stably by `HostId`, each paired with its
    /// registered connection key / alias (if any).
    pub fn entries(cx: &App) -> Vec<(HostId, Option<String>, SharedHost)> {
        match cx.try_global::<HostRegistry>() {
            Some(reg) => reg.entries_snapshot(),
            None => vec![(HostId::LOCAL, None, LocalHost::shared())],
        }
    }

    fn entries_snapshot(&self) -> Vec<(HostId, Option<String>, SharedHost)> {
        let mut alias_by_id: HashMap<HostId, String> = HashMap::new();
        for (key, id) in &self.aliases {
            alias_by_id
                .entry(*id)
                .and_modify(|existing| {
                    if key < existing {
                        *existing = key.clone();
                    }
                })
                .or_insert_with(|| key.clone());
        }
        let mut out: Vec<(HostId, Option<String>, SharedHost)> = self
            .hosts
            .iter()
            .map(|(id, host)| (*id, alias_by_id.get(id).cloned(), host.clone()))
            .collect();
        out.sort_by_key(|(a, _, _)| (!a.is_local(), *a));
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_default_registry_already_holds_the_local_host() {
        let reg = HostRegistry::default();
        let local = reg.hosts.get(&HostId::LOCAL).expect("local is present");
        assert!(local.id().is_local());
        assert_eq!(reg.hosts.len(), 1);
    }

    #[test]
    fn remote_hosts_come_and_go_but_local_stays() {
        let mut reg = HostRegistry::default();
        let id = HostId::from_connection_key("ssh-direct:me@box:22");
        reg.hosts.insert(id, LocalHost::new());
        assert_eq!(reg.hosts.len(), 2);

        assert!(reg.hosts.remove(&id).is_some());
        assert!(reg.hosts.contains_key(&HostId::LOCAL));
        assert!(!reg.hosts.contains_key(&id));
    }

    #[test]
    fn entries_lists_local_first_then_sorted_remotes_with_aliases() {
        let mut reg = HostRegistry::default();
        let key_a = "ssh-direct:alice@alpha:22";
        let key_b = "ssh-direct:bob@beta:22";
        let id_a = HostId::from_connection_key(key_a);
        let id_b = HostId::from_connection_key(key_b);
        reg.aliases.insert(key_b.to_string(), id_b);
        reg.hosts.insert(id_b, LocalHost::new());
        reg.aliases.insert(key_a.to_string(), id_a);
        reg.hosts.insert(id_a, LocalHost::new());

        let entries = reg.entries_snapshot();
        assert_eq!(entries.len(), 3);
        assert_eq!(entries[0].0, HostId::LOCAL);
        assert_eq!(entries[0].1, None);

        let mut expected_remotes = [
            (id_a, Some(key_a.to_string())),
            (id_b, Some(key_b.to_string())),
        ];
        expected_remotes.sort_by_key(|(id, _)| *id);
        assert_eq!(entries[1].0, expected_remotes[0].0);
        assert_eq!(entries[1].1, expected_remotes[0].1);
        assert_eq!(entries[2].0, expected_remotes[1].0);
        assert_eq!(entries[2].1, expected_remotes[1].1);
    }
}
