//! Headless machine link management for CLI `machine connect` / `machine disconnect` (#558).

use std::collections::HashSet;
use std::io;

use lyrel_protocol::core::config::Config;
use lyrel_protocol::core::ssh_profile::{
    Algorithms, AuthMode, ForwardKind, ForwardRule, SshProfile, login_user, to_connect_string,
};
use lyrel_protocol::daemon::control::RouteInfo;
use lyrel_protocol::daemon::protocol::{
    NativeSshSpec, SshAlgorithms, SshAuthMode, SshForwardKind, SshForwardRule, SshProxy,
};
use uuid::Uuid;

use super::{ConnectionKey, ConnectionUse, PromptBroker, SshManager};

impl SshManager {
    /// Open or reuse an SSH connection without interactive prompts and retain
    /// it so CLI commands can route over it after this request returns.
    pub fn connect_host(&self, spec: &NativeSshSpec) -> io::Result<RouteInfo> {
        let broker = PromptBroker::new(Box::new(|_| false));
        let (conn, _reused) = self
            .runtime
            .block_on(self.open_connection_for(spec, &broker, ConnectionUse::Retain))
            .map_err(|err| io::Error::other(format!("{err:#}")))?;
        Ok(RouteInfo {
            key: conn.key().as_str().to_string(),
            kind: "ssh".to_string(),
            connected: conn.is_alive(),
        })
    }

    /// Resolve a saved SSH profile from the current config directory and open
    /// (or reuse) its daemon-managed SSH link.
    pub fn connect_profile(&self, profile_query: &str) -> io::Result<RouteInfo> {
        let cfg = Config::load();
        let profile = resolve_ssh_profile(profile_query, &cfg.ssh_profiles)?;
        let spec =
            build_native_ssh_spec_from_profile(profile, &cfg.ssh_profiles, cfg.verify_host_keys);
        self.connect_host(&spec)
    }

    /// Deliberately disconnect a daemon-managed machine link by route key or
    /// host name. The remote server keeps running; temporary forwards end.
    pub fn disconnect_machine(&self, machine_query: &str) -> io::Result<RouteInfo> {
        let routes = self.routes();
        let matches: Vec<&RouteInfo> = routes
            .iter()
            .filter(|r| r.key == machine_query || r.host() == Some(machine_query))
            .collect();
        match matches.as_slice() {
            [one] => {
                let key = ConnectionKey(one.key.clone());
                self.disconnect_host(&key)?;
                Ok(RouteInfo {
                    key: one.key.clone(),
                    kind: one.kind.clone(),
                    connected: false,
                })
            }
            [] if routes.is_empty() => Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!("no machine '{machine_query}' — the server holds no machine links"),
            )),
            [] => {
                let known: Vec<&str> = routes.iter().map(|r| r.key.as_str()).collect();
                Err(io::Error::new(
                    io::ErrorKind::NotFound,
                    format!(
                        "no machine '{machine_query}' — known machines: {}",
                        known.join(", ")
                    ),
                ))
            }
            many => {
                let keys: Vec<&str> = many.iter().map(|r| r.key.as_str()).collect();
                Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!(
                        "'{machine_query}' names {} machines — use the full key: {}",
                        many.len(),
                        keys.join(", ")
                    ),
                ))
            }
        }
    }
}

pub(crate) fn resolve_ssh_profile<'a>(
    query: &str,
    profiles: &'a [SshProfile],
) -> io::Result<&'a SshProfile> {
    let query = query.trim();
    if query.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "profile name cannot be empty",
        ));
    }
    if profiles.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!("no SSH profile '{query}' — no SSH profiles are configured"),
        ));
    }

    let pick = |matches: Vec<&'a SshProfile>| -> Option<io::Result<&'a SshProfile>> {
        match matches.as_slice() {
            [] => None,
            [one] => Some(Ok(*one)),
            many => {
                let names: Vec<String> = many
                    .iter()
                    .map(|p| {
                        if p.name.trim().is_empty() {
                            to_connect_string(p)
                        } else {
                            p.name.clone()
                        }
                    })
                    .collect();
                Some(Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!(
                        "'{query}' matches {} SSH profiles: {}",
                        many.len(),
                        names.join(", ")
                    ),
                )))
            }
        }
    };

    if let Some(res) = pick(profiles.iter().filter(|p| p.name == query).collect()) {
        return res;
    }
    if let Some(res) = pick(
        profiles
            .iter()
            .filter(|p| p.name.eq_ignore_ascii_case(query))
            .collect(),
    ) {
        return res;
    }
    if let Ok(uuid) = Uuid::parse_str(query)
        && let Some(p) = profiles.iter().find(|p| p.id == uuid)
    {
        return Ok(p);
    }
    if let Some(res) = pick(
        profiles
            .iter()
            .filter(|p| to_connect_string(p) == query || p.host == query)
            .collect(),
    ) {
        return res;
    }

    let known: Vec<String> = profiles
        .iter()
        .map(|p| {
            if p.name.trim().is_empty() {
                to_connect_string(p)
            } else {
                p.name.clone()
            }
        })
        .collect();
    Err(io::Error::new(
        io::ErrorKind::NotFound,
        format!(
            "no SSH profile '{query}' — saved profiles: {}",
            known.join(", ")
        ),
    ))
}

pub(crate) fn build_native_ssh_spec_from_profile(
    profile: &SshProfile,
    profiles: &[SshProfile],
    global_verify_host_keys: bool,
) -> NativeSshSpec {
    let mut visited = HashSet::new();
    visited.insert(profile.id);
    build_spec_inner(profile, profiles, global_verify_host_keys, &mut visited)
}

fn build_spec_inner(
    profile: &SshProfile,
    profiles: &[SshProfile],
    global_verify_host_keys: bool,
    visited: &mut HashSet<Uuid>,
) -> NativeSshSpec {
    let identity_files = profile.expanded_identity_files();
    let jump = profile
        .jump_host
        .and_then(|id| {
            if visited.contains(&id) {
                return None;
            }
            profiles.iter().find(|p| p.id == id)
        })
        .map(|jp| {
            visited.insert(jp.id);
            Box::new(build_spec_inner(
                jp,
                profiles,
                global_verify_host_keys,
                visited,
            ))
        });

    NativeSshSpec {
        host: profile.host.clone(),
        port: profile.port,
        user: login_user(&profile.user),
        auth_mode: map_auth_mode(profile.auth),
        identity_files,
        agent_forward: profile.agent_forward,
        password: None,
        key_passphrases: Default::default(),
        proxy: map_proxy(profile),
        jump,
        forwards: profile.forwards.iter().map(map_forward).collect(),
        keepalive_interval_s: profile.keepalive_interval_s,
        keepalive_count_max: profile.keepalive_count_max,
        connect_timeout_s: profile.connect_timeout_s,
        algorithms: map_algorithms(&profile.algorithms),
        x11: profile.x11,
        term: "xterm-256color".to_string(),
        verify_host_keys: profile.verify_host_keys.unwrap_or(global_verify_host_keys),
        skip_banner: profile.skip_banner,
        shell_integration: profile.shell_integration,
        remote_clipboard_write: profile.remote_clipboard_write,
        login_script: profile.login_scripts.clone(),
        display_name: Some(match profile.name.trim() {
            "" => to_connect_string(profile),
            name => name.to_string(),
        }),
        profile_id: Some(profile.id.to_string()),
    }
}

fn map_auth_mode(mode: AuthMode) -> SshAuthMode {
    match mode {
        AuthMode::Auto => SshAuthMode::Auto,
        AuthMode::Gssapi => SshAuthMode::Gssapi,
        AuthMode::Password => SshAuthMode::Password,
        AuthMode::PublicKey => SshAuthMode::PublicKey,
        AuthMode::Agent => SshAuthMode::Agent,
        AuthMode::KeyboardInteractive => SshAuthMode::KeyboardInteractive,
    }
}

fn map_proxy(profile: &SshProfile) -> SshProxy {
    if let Some(cmd) = profile
        .proxy_command
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return SshProxy::Command(cmd.to_string());
    }
    if let Some(socks) = &profile.socks_proxy
        && !socks.host.trim().is_empty()
        && socks.port != 0
    {
        return SshProxy::Socks {
            host: socks.host.clone(),
            port: socks.port,
        };
    }
    if let Some(http) = &profile.http_proxy
        && !http.host.trim().is_empty()
        && http.port != 0
    {
        return SshProxy::Http {
            host: http.host.clone(),
            port: http.port,
        };
    }
    SshProxy::None
}

fn map_forward(rule: &ForwardRule) -> SshForwardRule {
    SshForwardRule {
        kind: match rule.kind {
            ForwardKind::Local => SshForwardKind::Local,
            ForwardKind::Remote => SshForwardKind::Remote,
            ForwardKind::Dynamic => SshForwardKind::Dynamic,
        },
        bind_host: rule.bind.host.clone(),
        bind_port: rule.bind.port,
        target_host: rule.target.host.clone(),
        target_port: rule.target.port,
        description: (!rule.description.trim().is_empty()).then(|| rule.description.clone()),
        enabled: rule.enabled,
        saved: true,
    }
}

fn map_algorithms(alg: &Algorithms) -> SshAlgorithms {
    SshAlgorithms {
        kex: alg.kex.clone(),
        cipher: alg.cipher.clone(),
        mac: alg.mac.clone(),
        host_key: alg.hostkey.clone(),
        compression: alg.compression.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_ssh_profile_matches_name_case_insensitive_uuid_and_host_and_rejects_ambiguous() {
        let mut prod = SshProfile::new("prod-web");
        prod.host = "10.0.0.10".into();
        prod.user = "deploy".into();
        let mut dev = SshProfile::new("dev-box");
        dev.host = "10.0.0.20".into();
        dev.user = "alice".into();
        let profiles = vec![prod.clone(), dev.clone()];

        assert_eq!(
            resolve_ssh_profile("prod-web", &profiles).unwrap().id,
            prod.id
        );
        assert_eq!(
            resolve_ssh_profile("PROD-WEB", &profiles).unwrap().id,
            prod.id
        );
        assert_eq!(
            resolve_ssh_profile(&dev.id.to_string(), &profiles)
                .unwrap()
                .id,
            dev.id
        );
        assert_eq!(
            resolve_ssh_profile("10.0.0.20", &profiles).unwrap().id,
            dev.id
        );
        assert_eq!(
            resolve_ssh_profile("missing", &profiles)
                .unwrap_err()
                .kind(),
            io::ErrorKind::NotFound
        );

        let mut dup = SshProfile::new("prod-web");
        dup.host = "10.0.0.11".into();
        let ambiguous = vec![prod, dup];
        assert_eq!(
            resolve_ssh_profile("prod-web", &ambiguous)
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidInput
        );
    }

    #[test]
    fn connect_host_and_disconnect_machine_manage_real_ssh_link_lifecycle() {
        use std::collections::HashMap;
        use std::sync::Mutex;

        use crate::daemon::ssh::test_support::{Exec, FakeSshd};
        use crate::daemon::ssh::{ConnSlot, SshForwardRegistry};

        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .expect("build test runtime");
        let mgr = SshManager {
            runtime,
            conns: Mutex::new(HashMap::new()),
            forwards: SshForwardRegistry::default(),
            probes: Mutex::new(HashMap::new()),
        };

        let fake = mgr.handle().block_on(FakeSshd::connect(Exec::Hangs, None));
        let key = fake.conn.key().clone();
        let slot = ConnSlot::default();
        mgr.handle().block_on(async {
            slot.lock().await.add(&fake.conn);
        });
        mgr.conns.lock().unwrap().insert(key.clone(), slot.clone());

        // `connect_host` reuses the live link and reports it connected.
        let mut profile = SshProfile::new("loopback-fixture");
        let (user_part, host_port) = key.as_str().split_once('@').unwrap();
        let (host_part, port_part) = host_port.rsplit_once(':').unwrap();
        profile.user = user_part.into();
        profile.host = host_part.into();
        profile.port = port_part.parse().unwrap();
        profile.verify_host_keys = Some(false);
        let spec =
            build_native_ssh_spec_from_profile(&profile, std::slice::from_ref(&profile), false);

        let connected = mgr.connect_host(&spec).expect("connect_host must succeed");
        assert!(connected.connected, "expected live route: {connected:?}");
        assert_eq!(connected.key, key.as_str());
        assert_eq!(connected.kind, "ssh");
        drop(fake);
        assert!(
            mgr.routes()
                .iter()
                .any(|r| r.key == connected.key && r.connected),
            "routes must list the connected machine"
        );

        let dialing = slot.try_lock().unwrap();
        assert_eq!(
            mgr.disconnect_machine(&connected.key).unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
        drop(dialing);

        let disconnected = mgr
            .disconnect_machine(&connected.key)
            .expect("disconnect_machine must succeed");
        assert_eq!(disconnected.key, connected.key);
        assert!(!disconnected.connected);
        assert!(
            mgr.routes()
                .iter()
                .any(|r| r.key == connected.key && !r.connected),
            "route must report disconnected after deliberate disconnect"
        );
        assert_eq!(
            mgr.disconnect_machine("no-such-machine")
                .unwrap_err()
                .kind(),
            io::ErrorKind::NotFound
        );
    }
}
