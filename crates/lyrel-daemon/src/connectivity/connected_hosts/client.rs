//! Outbound **Connected host** client service: persisted host catalog, single-physical-link
//! multiplexer with exponential backoff, subscription reattachment, caller-side hello rewriting,
//! and revocation teardown.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, Weak};

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use bytes::Bytes;
use chrono::{SecondsFormat, Utc};
use futures_util::{SinkExt, StreamExt};
use lyrel_crypto::device_auth::sign_device_auth;
use lyrel_crypto::noise::NoiseKeyPair;
use lyrel_crypto::secure_channel::{
    ClientHandshake, DecodedApplicationFrame, NegotiatedParams, ProtectedChannel,
    ProtectedWireFrame,
};
use lyrel_protocol::binary::host_route::{decode_host_route_frame, encode_host_route_frame};
use lyrel_protocol::connection_offer::ConnectionOffer;
use lyrel_protocol::envelope::{
    DaemonPermission, DeviceKeyAlg, WsHelloProducer, WsHelloProofMessage,
};
use lyrel_protocol::frame_transport::TransportFrame;
use lyrel_protocol::invite_links::{
    ParsedPairingLink, RelayRole, build_relay_websocket_url, parse_host_port, parse_pairing_link,
};
use lyrel_protocol::limits::{MAX_ROUTED_PAYLOAD_BYTES, WS_PROTOCOL_VERSION};
use lyrel_protocol::session::hosts_hub::{
    HostAddInput, HostDirectory, HostDirectorySelf, HostErrorCode, HostErrorDetail, HostSource,
    HostStatus, HostSummary, HostUpdatePatch, HostsHubOutbound, HostsRouteCloseCode,
    HostsRouteCloseRequest, HostsRouteClosedPayload, HostsRouteFramePayload,
    HostsRouteFrameRequest, HostsRouteOpenRequest, validate_host_route_frame_request,
    validate_host_route_open_request,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::net::TcpStream;
use tokio::sync::{mpsc, oneshot};
use tokio_tungstenite::tungstenite::Message as TungsteniteMessage;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::access::AccessCallerContext;
use crate::agent_subscriptions::AgentSubscriptionStore;
use crate::atomic_fs::{read_file_with_retry, write_file_atomic};
use crate::context::SharedDaemonState;
use crate::owned_subscriptions::SourceId;
use crate::revocation::{RevocationBus, RevocationEvent};
use crate::ws_rpc::OutboundSender;

use super::{
    CODE_DAEMON_CONNECTION_LOST, ConnectedHostError, ConnectedHostsConfig,
    DEFAULT_LINK_RPC_TIMEOUT, HOSTS_REGISTRY_FILE, HostActor, intersect_permissions,
};

type OutboundWs = WebSocketStream<MaybeTlsStream<TcpStream>>;

/// On-disk record persisted in `$LYREL_HOME/hosts.json`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SavedHost {
    registration_id: String,
    server_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pinned_public_key_b64: Option<String>,
    connection: String,
    label: Option<String>,
    source: HostSource,
    metadata: BTreeMap<String, String>,
    enabled: bool,
    status: HostStatus,
    target_description: String,
    last_online_at: Option<String>,
    next_retry_at: Option<String>,
    error: Option<HostErrorDetail>,
}

impl SavedHost {
    fn to_summary(&self, live: Option<&LiveLinkMeta>) -> HostSummary {
        let is_online = self.status == HostStatus::Online;
        HostSummary {
            registration_id: self.registration_id.clone(),
            server_id: self.server_id.clone(),
            label: self.label.clone(),
            source: self.source.clone(),
            metadata: self.metadata.clone(),
            enabled: self.enabled,
            status: self.status,
            target_description: self.target_description.clone(),
            last_online_at: self.last_online_at.clone(),
            next_retry_at: self.next_retry_at.clone(),
            error: self.error.clone(),
            version: if is_online {
                live.and_then(|l| l.version.clone())
            } else {
                None
            },
            permissions: if is_online {
                live.and_then(|l| l.permissions.clone())
            } else {
                None
            },
            connected_at: if is_online {
                live.and_then(|l| l.connected_at.clone())
            } else {
                None
            },
        }
    }
}

#[derive(Debug, Clone, Default)]
struct LiveLinkMeta {
    version: Option<String>,
    permissions: Option<Vec<DaemonPermission>>,
    connected_at: Option<String>,
}

/// Parsed outbound physical link target.
#[derive(Debug, Clone)]
enum ParsedHostTarget {
    Direct {
        ws_url: String,
        target_description: String,
        password: Option<String>,
        invite: Option<String>,
    },
    Relay {
        ws_url: String,
        target_description: String,
        offer: ConnectionOffer,
        password: Option<String>,
    },
}

fn parse_host_connection(raw: &str) -> Result<ParsedHostTarget, ConnectedHostError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(ConnectedHostError::custom(
            "invalid_connection",
            "Host connection string must not be empty",
        ));
    }

    // Direct WebSocket URI (`ws://` or `wss://`).
    if let Ok(url) = url::Url::parse(trimmed)
        && matches!(url.scheme(), "ws" | "wss")
    {
        let host = url.host_str().ok_or_else(|| {
            ConnectedHostError::custom("invalid_connection", "WebSocket URL missing host")
        })?;
        let port = url.port_or_known_default().ok_or_else(|| {
            ConnectedHostError::custom("invalid_connection", "WebSocket URL missing port")
        })?;
        let mut password: Option<String> = None;
        let mut invite: Option<String> = None;
        let mut clean_url = url.clone();
        clean_url.set_password(None).ok();
        clean_url.set_username("").ok();
        let mut kept_pairs = Vec::new();
        for (k, v) in url.query_pairs() {
            match k.as_ref() {
                "password" => {
                    if !v.is_empty() {
                        password = Some(v.into_owned());
                    }
                }
                "invite" => {
                    if !v.is_empty() {
                        invite = Some(v.into_owned());
                    }
                }
                _ => kept_pairs.push((k.into_owned(), v.into_owned())),
            }
        }
        if kept_pairs.is_empty() {
            clean_url.set_query(None);
        } else {
            let mut qp = clean_url.query_pairs_mut();
            qp.clear();
            for (k, v) in kept_pairs {
                qp.append_pair(&k, &v);
            }
        }
        clean_url.set_fragment(None);
        if clean_url.path().is_empty() || clean_url.path() == "/" {
            clean_url.set_path("/ws");
        }
        let target_description = format!("{}://{}:{}", url.scheme(), format_host(host), port);
        return Ok(ParsedHostTarget::Direct {
            ws_url: clean_url.to_string(),
            target_description,
            password,
            invite,
        });
    }

    // Pairing / relay / tcp links parsed through `lyrel-protocol` (enforces `security=protected`).
    if let Ok(parsed) = parse_pairing_link(trimmed) {
        return match parsed {
            ParsedPairingLink::Direct(direct) => {
                let scheme = if direct.use_tls { "wss" } else { "ws" };
                let host_fmt = if direct.is_ipv6 {
                    format!("[{}]", direct.host)
                } else {
                    direct.host.clone()
                };
                let ws_url = format!("{scheme}://{host_fmt}:{}/ws", direct.port);
                let target_description = format!("{scheme}://{host_fmt}:{}", direct.port);
                Ok(ParsedHostTarget::Direct {
                    ws_url,
                    target_description,
                    password: direct.password,
                    invite: direct.invite,
                })
            }
            ParsedPairingLink::Relay { offer, password } => build_relay_target(offer, password),
            ParsedPairingLink::Offer { offer, .. } => build_relay_target(offer, None),
            ParsedPairingLink::InviteCode { .. } => {
                return Err(ConnectedHostError::custom(
                    "invalid_url",
                    "short invite codes require a relay offer (#offer= or #connect=) to establish a direct host connection",
                ));
            }
        };
    }

    // Bare `host:port` or `[ipv6]:port`.
    if let Ok(hp) = parse_host_port(trimmed) {
        let host_fmt = if hp.is_ipv6 {
            format!("[{}]", hp.host)
        } else {
            hp.host.clone()
        };
        let ws_url = format!("ws://{host_fmt}:{}/ws", hp.port);
        let target_description = format!("ws://{host_fmt}:{}", hp.port);
        return Ok(ParsedHostTarget::Direct {
            ws_url,
            target_description,
            password: None,
            invite: None,
        });
    }

    Err(ConnectedHostError::custom(
        "invalid_connection",
        "Unsupported or invalid host connection string",
    ))
}

fn build_relay_target(
    offer: ConnectionOffer,
    password: Option<String>,
) -> Result<ParsedHostTarget, ConnectedHostError> {
    let (endpoint, use_tls, route_id) = match &offer {
        ConnectionOffer::V2(v2) => (
            v2.relay.endpoint.as_str(),
            v2.relay.use_tls.unwrap_or(true),
            None,
        ),
        ConnectionOffer::V3(v3) => (
            v3.relay.endpoint.as_str(),
            v3.relay.use_tls.unwrap_or(true),
            Some(v3.relay.route_id.as_str()),
        ),
    };
    let conn_id = format!("hlk_{}", Uuid::new_v4().simple());
    let ws_url = build_relay_websocket_url(
        endpoint,
        use_tls,
        offer.server_id(),
        route_id,
        RelayRole::Client,
        Some(&conn_id),
        Some("2"),
    )
    .map_err(|err| ConnectedHostError::custom("invalid_connection", err.message))?;
    let target_description = format!("relay://{endpoint}/{}", offer.server_id());
    Ok(ParsedHostTarget::Relay {
        ws_url,
        target_description,
        offer,
        password,
    })
}

fn format_host(host: &str) -> String {
    if host.contains(':') && !host.starts_with('[') {
        format!("[{host}]")
    } else {
        host.to_owned()
    }
}

/// Commands dispatched into a single physical link worker task.
enum LinkCommand {
    OpenChannel {
        scope_id: String,
        local_route_id: String,
        reply: oneshot::Sender<Result<String, ConnectedHostError>>,
    },
    SendText {
        remote_route_id: String,
        data: String,
        /// Non-empty when this JSON frame is a tracked non-idempotent request.
        pending_request: Option<(String, String)>,
    },
    SendBinary {
        remote_route_id: String,
        payload: Bytes,
    },
    CloseChannel {
        remote_route_id: String,
    },
}

#[derive(Clone)]
struct LinkHandle {
    server_id: Arc<Mutex<Option<String>>>,
    cmd_tx: mpsc::UnboundedSender<LinkCommand>,
    cancel: CancellationToken,
    meta: Arc<Mutex<LiveLinkMeta>>,
}

struct ActiveCallerRoute {
    local_route_id: String,
    registration_id: String,
    scope_id: String,
    remote_route_id: String,
    caller_source_id: SourceId,
    caller_account_id: String,
    caller_session_id: String,
    caller_credential_id: Option<String>,
    caller_is_password_only: bool,
    caller_is_unprotected_relay: bool,
    caller_permissions: Vec<DaemonPermission>,
    caller_sender: OutboundSender,
    hello_intercepted: bool,
    link_tx: mpsc::UnboundedSender<LinkCommand>,
    buffered_bytes: Arc<AtomicUsize>,
    closed: Arc<AtomicBool>,
}

struct ObserverEntry {
    subscription_id: String,
    sender: OutboundSender,
    source_id: SourceId,
}

#[derive(Default)]
struct RegistryInner {
    rows: Vec<SavedHost>,
    links: HashMap<String, LinkHandle>,
    routes: HashMap<String, Arc<Mutex<ActiveCallerRoute>>>,
    observers: Vec<ObserverEntry>,
}

/// Manages persisted **Connected host** registrations, single-link multiplexing,
/// route lifecycle, caller revocations, and cross-host `agent_subscriptions` recovery.
pub struct ConnectedHostsService {
    lyrel_home: PathBuf,
    self_server_id: String,
    self_label: String,
    daemon_key_seed: [u8; 32],
    daemon_public_key_b64: String,
    config: ConnectedHostsConfig,
    inner: Arc<Mutex<RegistryInner>>,
    revocation: Arc<RevocationBus>,
    subscriptions: Arc<AgentSubscriptionStore>,
    shutdown: CancellationToken,
    revocation_watcher_started: AtomicBool,
    active_sub_reattach: Mutex<HashSet<String>>,
    /// Test/runtime override preventing `start()` from spawning duplicate tasks on re-init.
    started: AtomicBool,
    /// Optional weak back-reference (not required for routing, kept clean).
    _state_placeholder: Mutex<Option<Weak<SharedDaemonState>>>,
}

type PendingOpensMap =
    HashMap<String, (String, oneshot::Sender<Result<String, ConnectedHostError>>)>;

impl ConnectedHostsService {
    /// Loads `$LYREL_HOME/hosts.json` (if present) and constructs the service.
    ///
    /// Workers are started lazily once [`Self::start_background_tasks`] is called inside a
    /// Tokio runtime (automatically invoked by `DaemonHttpServer::bind`).
    #[allow(clippy::too_many_arguments)]
    pub fn initialize(
        lyrel_home: PathBuf,
        self_server_id: String,
        self_label: String,
        daemon_key_seed: [u8; 32],
        daemon_public_key_b64: String,
        revocation: Arc<RevocationBus>,
        subscriptions: Arc<AgentSubscriptionStore>,
        shutdown: CancellationToken,
        config: ConnectedHostsConfig,
    ) -> Self {
        let mut rows = load_hosts_file(&lyrel_home);
        for row in &mut rows {
            row.status = if row.enabled {
                HostStatus::Connecting
            } else {
                HostStatus::Disabled
            };
            row.next_retry_at = None;
        }
        Self {
            lyrel_home,
            self_server_id,
            self_label,
            daemon_key_seed,
            daemon_public_key_b64,
            config,
            inner: Arc::new(Mutex::new(RegistryInner {
                rows,
                ..RegistryInner::default()
            })),
            revocation,
            subscriptions,
            shutdown,
            revocation_watcher_started: AtomicBool::new(false),
            active_sub_reattach: Mutex::new(HashSet::new()),
            started: AtomicBool::new(false),
            _state_placeholder: Mutex::new(None),
        }
    }

    /// Returns the configured limits.
    pub fn config(&self) -> &ConnectedHostsConfig {
        &self.config
    }

    /// Starts outbound link workers for all enabled saved hosts and attaches the `RevocationBus`
    /// listener for caller route eviction. Safe to call multiple times.
    pub fn start_background_tasks(self: &Arc<Self>) {
        if !self.revocation_watcher_started.swap(true, Ordering::AcqRel) {
            let svc = Arc::clone(self);
            let mut rx = self.revocation.subscribe();
            let stop = self.shutdown.clone();
            tokio::spawn(async move {
                loop {
                    tokio::select! {
                        biased;
                        _ = stop.cancelled() => break,
                        evt = rx.recv() => {
                            if let Ok(event) = evt {
                                svc.handle_revocation_event(&event);
                            }
                        }
                    }
                }
            });
        }

        if self.started.swap(true, Ordering::AcqRel) {
            return;
        }

        let to_start: Vec<SavedHost> = {
            let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            guard.rows.iter().filter(|r| r.enabled).cloned().collect()
        };
        for row in to_start {
            self.spawn_link_worker(row);
        }
    }

    /// Returns the current [`HostDirectory`] snapshot.
    pub fn list(&self) -> HostDirectory {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let hosts = guard
            .rows
            .iter()
            .map(|row| {
                let meta = guard
                    .links
                    .get(&row.registration_id)
                    .map(|l| l.meta.lock().unwrap_or_else(|e| e.into_inner()).clone());
                row.to_summary(meta.as_ref())
            })
            .collect();
        HostDirectory {
            self_info: HostDirectorySelf {
                server_id: self.self_server_id.clone(),
                label: self.self_label.clone(),
            },
            hosts,
        }
    }

    /// Registers a `hosts.list { observe: true }` observer that receives `hosts.changed` events.
    pub fn add_observer(
        &self,
        source_id: SourceId,
        subscription_id: String,
        sender: OutboundSender,
    ) {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.observers.push(ObserverEntry {
            subscription_id,
            sender,
            source_id,
        });
    }

    /// Adds a new **Connected host** registration, persists `hosts.json`, and spawns its link.
    pub fn add(
        self: &Arc<Self>,
        input: HostAddInput,
        actor: &HostActor,
    ) -> Result<HostSummary, ConnectedHostError> {
        input
            .validate()
            .map_err(|err| ConnectedHostError::custom("invalid_connection", err.to_string()))?;
        let parsed = parse_host_connection(&input.connection)?;
        let target_description = match &parsed {
            ParsedHostTarget::Direct {
                target_description, ..
            }
            | ParsedHostTarget::Relay {
                target_description, ..
            } => target_description.clone(),
        };
        let source = HostSource {
            id: actor.source_id.clone(),
            key: input
                .source_key
                .clone()
                .unwrap_or_else(|| Uuid::new_v4().to_string()),
        };

        let (summary, row_to_spawn) = {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(existing) = guard
                .rows
                .iter()
                .find(|r| r.source.id == source.id && r.source.key == source.key)
            {
                let same_meta = existing.metadata == input.metadata.clone().unwrap_or_default();
                if existing.connection == input.connection
                    && existing.label == input.label
                    && same_meta
                {
                    return Ok(existing.to_summary(None));
                }
                return Err(ConnectedHostError::typed(
                    HostErrorCode::SourceConflict,
                    "This source key already exists. Update its registration explicitly.",
                ));
            }
            if guard.rows.len() >= self.config.max_registrations {
                return Err(ConnectedHostError::typed(
                    HostErrorCode::ResourceLimit,
                    "Maximum connected host registrations reached",
                ));
            }

            let row = SavedHost {
                registration_id: format!("hst_{}", Uuid::new_v4().simple()),
                server_id: None,
                pinned_public_key_b64: None,
                connection: input.connection,
                label: input.label,
                source,
                metadata: input.metadata.unwrap_or_default(),
                enabled: true,
                status: HostStatus::Connecting,
                target_description,
                last_online_at: None,
                next_retry_at: None,
                error: None,
            };
            let mut next_rows = guard.rows.clone();
            next_rows.push(row.clone());
            persist_hosts_file(&self.lyrel_home, &next_rows)?;
            guard.rows = next_rows;
            (row.to_summary(None), row)
        };

        self.spawn_link_worker(row_to_spawn);
        self.notify_observers();
        Ok(summary)
    }

    /// Updates an existing **Connected host** registration enforcing ownership & `replaceIdentity`.
    pub fn update(
        self: &Arc<Self>,
        registration_id: &str,
        patch: HostUpdatePatch,
        actor: &HostActor,
    ) -> Result<HostSummary, ConnectedHostError> {
        patch
            .validate()
            .map_err(|err| ConnectedHostError::custom("invalid_connection", err.to_string()))?;

        let requires_owner_or_access = patch.connection.is_some()
            || patch.metadata.is_some()
            || patch.replace_identity == Some(true);

        let (summary, stop_handle, restart_row, routes_to_close) = {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let Some(idx) = guard
                .rows
                .iter()
                .position(|r| r.registration_id == registration_id)
            else {
                return Err(ConnectedHostError::typed(
                    HostErrorCode::HostUnknown,
                    "Unknown host registration",
                ));
            };
            let previous = &guard.rows[idx];
            if requires_owner_or_access
                && actor.source_id != previous.source.id
                && !actor.manage_sources
            {
                return Err(ConnectedHostError::typed(
                    HostErrorCode::PermissionDenied,
                    "Only the original producer or access.manage may modify connection, metadata, or identity",
                ));
            }

            let mut row = previous.clone();
            if let Some(label_opt) = patch.label {
                row.label = label_opt;
            }
            if let Some(meta) = patch.metadata {
                row.metadata = meta;
            }
            if let Some(enabled) = patch.enabled {
                row.enabled = enabled;
            }
            if let Some(conn) = patch.connection {
                let parsed = parse_host_connection(&conn)?;
                row.target_description = match parsed {
                    ParsedHostTarget::Direct {
                        target_description, ..
                    }
                    | ParsedHostTarget::Relay {
                        target_description, ..
                    } => target_description,
                };
                row.connection = conn;
            }
            if patch.replace_identity == Some(true) {
                row.server_id = None;
                row.pinned_public_key_b64 = None;
            }

            let restart = requires_owner_or_access || patch.enabled.is_some();
            if restart {
                row.status = if row.enabled {
                    HostStatus::Connecting
                } else {
                    HostStatus::Disabled
                };
                row.error = None;
                row.next_retry_at = None;
            }

            let mut next_rows = guard.rows.clone();
            next_rows[idx] = row.clone();
            persist_hosts_file(&self.lyrel_home, &next_rows)?;
            guard.rows = next_rows;

            let stop_handle = if restart {
                guard.links.remove(registration_id)
            } else {
                None
            };
            let routes_to_close = if restart {
                take_routes_for_registration(&mut guard.routes, registration_id)
            } else {
                Vec::new()
            };
            let restart_row = if restart && row.enabled {
                Some(row.clone())
            } else {
                None
            };
            let meta = guard
                .links
                .get(registration_id)
                .map(|l| l.meta.lock().unwrap_or_else(|e| e.into_inner()).clone());
            (
                row.to_summary(meta.as_ref()),
                stop_handle,
                restart_row,
                routes_to_close,
            )
        };

        if let Some(handle) = stop_handle {
            handle.cancel.cancel();
        }
        for route in routes_to_close {
            close_caller_route(
                &route,
                HostsRouteCloseCode::HostOffline,
                "Host connection updated",
            );
        }
        if let Some(row) = restart_row {
            self.spawn_link_worker(row);
        }
        self.notify_observers();
        Ok(summary)
    }

    /// Removes a **Connected host** registration, stops its physical link, closes active routes,
    /// and deletes persisted cross-host `agent_subscriptions` targeting that removed host.
    pub fn remove(
        self: &Arc<Self>,
        registration_id: &str,
        actor: &HostActor,
    ) -> Result<(), ConnectedHostError> {
        let (stop_handle, routes_to_close, removed_server_id) = {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let Some(idx) = guard
                .rows
                .iter()
                .position(|r| r.registration_id == registration_id)
            else {
                return Err(ConnectedHostError::typed(
                    HostErrorCode::HostUnknown,
                    "Unknown host registration",
                ));
            };
            if actor.source_id != guard.rows[idx].source.id && !actor.manage_sources {
                return Err(ConnectedHostError::typed(
                    HostErrorCode::PermissionDenied,
                    "Only the original producer or access.manage may remove this host registration",
                ));
            }
            let mut next_rows = guard.rows.clone();
            let removed = next_rows.remove(idx);
            persist_hosts_file(&self.lyrel_home, &next_rows)?;
            guard.rows = next_rows;
            let stop_handle = guard.links.remove(registration_id);
            let routes_to_close = take_routes_for_registration(&mut guard.routes, registration_id);
            (stop_handle, routes_to_close, removed.server_id)
        };

        if let Some(handle) = stop_handle {
            handle.cancel.cancel();
        }
        for route in routes_to_close {
            close_caller_route(&route, HostsRouteCloseCode::HostOffline, "Host removed");
        }
        // Only confirmed host removal terminates cross-host agent_subscriptions.
        if let Some(server_id) = removed_server_id {
            let _ = self.subscriptions.delete_for_server(&server_id);
        }
        self.notify_observers();
        Ok(())
    }

    /// Opens a logical virtual session routed to `server_id` over its single physical link.
    #[allow(clippy::too_many_arguments)]
    pub async fn open_route(
        self: &Arc<Self>,
        req: HostsRouteOpenRequest,
        caller_source_id: SourceId,
        caller: &AccessCallerContext,
        caller_is_password_only: bool,
        caller_is_unprotected_relay: bool,
        caller_permissions: Vec<DaemonPermission>,
        caller_sender: OutboundSender,
    ) -> Result<String, ConnectedHostError> {
        validate_host_route_open_request(&req)
            .map_err(|err| ConnectedHostError::custom("invalid_message", err.to_string()))?;

        let (registration_id, link_tx) = {
            let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let caller_count = guard
                .routes
                .values()
                .filter(|r| {
                    r.lock().unwrap_or_else(|e| e.into_inner()).caller_source_id == caller_source_id
                })
                .count();
            if caller_count >= self.config.max_routed_sessions_per_caller {
                return Err(ConnectedHostError::typed(
                    HostErrorCode::ResourceLimit,
                    "Too many routed sessions for this caller",
                ));
            }
            let Some(row) = guard
                .rows
                .iter()
                .find(|r| r.server_id.as_deref() == Some(req.server_id.as_str()))
            else {
                return Err(ConnectedHostError::typed(
                    HostErrorCode::HostUnknown,
                    "Unknown connected host serverId",
                ));
            };
            if row.status != HostStatus::Online {
                return Err(ConnectedHostError::typed(
                    HostErrorCode::HostOffline,
                    "Connected host is not online",
                ));
            }
            let Some(link) = guard.links.get(&row.registration_id) else {
                return Err(ConnectedHostError::typed(
                    HostErrorCode::HostOffline,
                    "Connected host physical link is unavailable",
                ));
            };
            (row.registration_id.clone(), link.cmd_tx.clone())
        };

        let local_route_id = format!("rt_{}", Uuid::new_v4().simple());
        let (reply_tx, reply_rx) = oneshot::channel();
        link_tx
            .send(LinkCommand::OpenChannel {
                scope_id: req.scope_id.clone(),
                local_route_id: local_route_id.clone(),
                reply: reply_tx,
            })
            .map_err(|_| {
                ConnectedHostError::typed(HostErrorCode::HostOffline, "Connected host link closed")
            })?;

        let remote_route_id = tokio::time::timeout(DEFAULT_LINK_RPC_TIMEOUT, reply_rx)
            .await
            .map_err(|_| {
                ConnectedHostError::typed(
                    HostErrorCode::HostOffline,
                    "Timed out opening host route",
                )
            })?
            .map_err(|_| {
                ConnectedHostError::typed(HostErrorCode::HostOffline, "Connected host link dropped")
            })??;

        let route = Arc::new(Mutex::new(ActiveCallerRoute {
            local_route_id: local_route_id.clone(),
            registration_id,
            scope_id: req.scope_id,
            remote_route_id,
            caller_source_id,
            caller_account_id: caller.account_id.clone(),
            caller_session_id: caller.session_id.clone(),
            caller_credential_id: caller.credential_id.clone(),
            caller_is_password_only,
            caller_is_unprotected_relay,
            caller_permissions,
            caller_sender,
            hello_intercepted: false,
            link_tx,
            buffered_bytes: Arc::new(AtomicUsize::new(0)),
            closed: Arc::new(AtomicBool::new(false)),
        }));

        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.routes.insert(local_route_id.clone(), route);
        Ok(local_route_id)
    }

    /// Forwards a caller's JSON text frame (`hosts.route.frame.request`) onto its remote host link.
    ///
    /// On the first frame (`hello`), enforces the caller's permission ceiling and strips any
    /// embedded `auth` field so a caller can NEVER escalate privileges through a routed channel.
    pub fn forward_caller_text(
        &self,
        caller_source_id: SourceId,
        req: &HostsRouteFrameRequest,
    ) -> Result<bool, ConnectedHostError> {
        validate_host_route_frame_request(req)
            .map_err(|err| ConnectedHostError::custom("invalid_message", err.to_string()))?;

        let route_arc = {
            let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            guard.routes.get(&req.route_id).cloned()
        };
        let Some(route_arc) = route_arc else {
            return Ok(false);
        };

        let (remote_route_id, link_tx, data_to_send, pending_request) = {
            let mut route = route_arc.lock().unwrap_or_else(|e| e.into_inner());
            if route.caller_source_id != caller_source_id || route.closed.load(Ordering::Acquire) {
                return Err(ConnectedHostError::typed(
                    HostErrorCode::HostUnknown,
                    "Unknown routed session",
                ));
            }
            let rewritten = if !route.hello_intercepted {
                route.hello_intercepted = true;
                rewrite_caller_routed_hello(
                    &req.data,
                    &route.caller_permissions,
                    &self.self_server_id,
                    &route.caller_account_id,
                )?
            } else {
                req.data.clone()
            };
            let pending = extract_non_idempotent_request_meta(&rewritten);
            (
                route.remote_route_id.clone(),
                route.link_tx.clone(),
                rewritten,
                pending,
            )
        };

        let _ = link_tx.send(LinkCommand::SendText {
            remote_route_id,
            data: data_to_send,
            pending_request,
        });
        Ok(true)
    }

    /// Forwards a caller's binary `0x30` `host-route` frame zero-copy onto its remote host link.
    ///
    /// Never base64-encodes and never double-compresses inner `FLAG_ENCODED` `0x31` frames.
    pub fn forward_caller_binary(&self, caller_source_id: SourceId, raw: Bytes) -> bool {
        let Ok(decoded) = decode_host_route_frame(raw) else {
            return false;
        };
        let route_arc = {
            let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            guard.routes.get(&decoded.route_id).cloned()
        };
        let Some(route_arc) = route_arc else {
            return false;
        };
        let (remote_route_id, link_tx) = {
            let route = route_arc.lock().unwrap_or_else(|e| e.into_inner());
            if route.caller_source_id != caller_source_id || route.closed.load(Ordering::Acquire) {
                return true;
            }
            (route.remote_route_id.clone(), route.link_tx.clone())
        };
        if decoded.payload.len() > MAX_ROUTED_PAYLOAD_BYTES {
            let removed = {
                let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                guard.routes.remove(&decoded.route_id)
            };
            if let Some(r) = removed {
                close_caller_route(
                    &r,
                    HostsRouteCloseCode::ResourceLimit,
                    "Routed binary payload exceeds maximum size",
                );
            }
            return true;
        }
        let _ = link_tx.send(LinkCommand::SendBinary {
            remote_route_id,
            payload: decoded.payload,
        });
        true
    }

    /// Closes a caller's route by `route_id` or `scope_id`. Returns `true` if a route matched.
    pub fn close_caller_route_request(
        &self,
        caller_source_id: SourceId,
        req: &HostsRouteCloseRequest,
    ) -> bool {
        let matched = {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let key = if let Some(ref rid) = req.route_id {
                guard
                    .routes
                    .get(rid)
                    .filter(|r| {
                        r.lock().unwrap_or_else(|e| e.into_inner()).caller_source_id
                            == caller_source_id
                    })
                    .map(|_| rid.clone())
            } else if let Some(ref sid) = req.scope_id {
                guard.routes.iter().find_map(|(k, r)| {
                    let g = r.lock().unwrap_or_else(|e| e.into_inner());
                    if g.caller_source_id == caller_source_id && g.scope_id == *sid {
                        Some(k.clone())
                    } else {
                        None
                    }
                })
            } else {
                None
            };
            key.and_then(|k| guard.routes.remove(&k))
        };
        if let Some(route) = matched {
            let (remote_route_id, link_tx) = {
                let r = route.lock().unwrap_or_else(|e| e.into_inner());
                r.closed.store(true, Ordering::Release);
                (r.remote_route_id.clone(), r.link_tx.clone())
            };
            let _ = link_tx.send(LinkCommand::CloseChannel { remote_route_id });
            true
        } else {
            false
        }
    }

    /// Releases all routes and observers owned by a disconnecting caller socket.
    pub fn detach_caller_source(&self, caller_source_id: SourceId) {
        let routes_to_close = {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            guard.observers.retain(|o| o.source_id != caller_source_id);
            let keys: Vec<String> = guard
                .routes
                .iter()
                .filter(|(_, r)| {
                    r.lock().unwrap_or_else(|e| e.into_inner()).caller_source_id == caller_source_id
                })
                .map(|(k, _)| k.clone())
                .collect();
            keys.into_iter()
                .filter_map(|k| guard.routes.remove(&k))
                .collect::<Vec<_>>()
        };
        for route in routes_to_close {
            let (remote_route_id, link_tx) = {
                let r = route.lock().unwrap_or_else(|e| e.into_inner());
                r.closed.store(true, Ordering::Release);
                (r.remote_route_id.clone(), r.link_tx.clone())
            };
            let _ = link_tx.send(LinkCommand::CloseChannel { remote_route_id });
        }
    }

    fn handle_revocation_event(&self, event: &RevocationEvent) {
        let matching_routes = {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let keys: Vec<String> = guard
                .routes
                .iter()
                .filter(|(_, r)| {
                    let g = r.lock().unwrap_or_else(|e| e.into_inner());
                    event.matches(
                        &g.caller_account_id,
                        &g.caller_session_id,
                        g.caller_credential_id.as_deref(),
                        g.caller_is_password_only,
                        g.caller_is_unprotected_relay,
                    )
                })
                .map(|(k, _)| k.clone())
                .collect();
            keys.into_iter()
                .filter_map(|k| guard.routes.remove(&k))
                .collect::<Vec<_>>()
        };
        for route in matching_routes {
            let (remote_route_id, link_tx) = {
                let r = route.lock().unwrap_or_else(|e| e.into_inner());
                (r.remote_route_id.clone(), r.link_tx.clone())
            };
            close_caller_route(
                &route,
                HostsRouteCloseCode::PermissionDenied,
                event.reason(),
            );
            let _ = link_tx.send(LinkCommand::CloseChannel { remote_route_id });
        }
    }

    fn notify_observers(&self) {
        let directory = self.list();
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.observers.retain(|obs| {
            let msg = HostsHubOutbound::HostsChanged {
                payload: json!({
                    "subscriptionId": obs.subscription_id,
                    "directory": directory,
                }),
            };
            let env = json!({ "type": "session", "message": msg });
            obs.sender.send_json(&env).is_ok()
        });
    }

    fn update_row_state(
        &self,
        registration_id: &str,
        status: HostStatus,
        error: Option<HostErrorDetail>,
        next_retry_at: Option<String>,
        online_pin: Option<(String, Option<String>, LiveLinkMeta)>,
    ) -> Result<Option<String>, HostErrorDetail> {
        let mut notify_online_server: Option<String> = None;
        {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if let Some((ref remote_server_id, ref remote_pub_key, _)) = online_pin {
                if remote_server_id == &self.self_server_id {
                    let detail = HostErrorDetail {
                        code: HostErrorCode::SelfHost.as_str().to_owned(),
                        message: "Connected host resolved to this daemon's own serverId".to_owned(),
                    };
                    if let Some(row) = guard
                        .rows
                        .iter_mut()
                        .find(|r| r.registration_id == registration_id)
                    {
                        row.status = HostStatus::Error;
                        row.error = Some(detail.clone());
                        row.next_retry_at = None;
                    }
                    let snapshot = guard.rows.clone();
                    let _ = persist_hosts_file(&self.lyrel_home, &snapshot);
                    drop(guard);
                    self.notify_observers();
                    return Err(detail);
                }

                // Check duplicate identity across other registrations.
                let dup = guard.rows.iter().any(|r| {
                    r.registration_id != registration_id
                        && r.server_id.as_deref() == Some(remote_server_id.as_str())
                });
                if dup {
                    let detail = HostErrorDetail {
                        code: HostErrorCode::DuplicateHost.as_str().to_owned(),
                        message: "Another registration already owns this remote serverId"
                            .to_owned(),
                    };
                    if let Some(row) = guard
                        .rows
                        .iter_mut()
                        .find(|r| r.registration_id == registration_id)
                    {
                        row.status = HostStatus::Error;
                        row.error = Some(detail.clone());
                        row.next_retry_at = None;
                    }
                    let snapshot = guard.rows.clone();
                    let _ = persist_hosts_file(&self.lyrel_home, &snapshot);
                    drop(guard);
                    self.notify_observers();
                    return Err(detail);
                }

                // Check pinned serverId and pinned public key.
                if let Some(row) = guard
                    .rows
                    .iter()
                    .find(|r| r.registration_id == registration_id)
                {
                    let server_mismatch = row
                        .server_id
                        .as_deref()
                        .is_some_and(|pinned| pinned != remote_server_id);
                    let key_mismatch = match (&row.pinned_public_key_b64, remote_pub_key) {
                        (Some(pinned), Some(actual)) => pinned != actual,
                        _ => false,
                    };
                    if server_mismatch || key_mismatch {
                        let detail = HostErrorDetail {
                            code: HostErrorCode::ServerIdMismatch.as_str().to_owned(),
                            message: "Remote daemon identity changed; explicit replaceIdentity is required".to_owned(),
                        };
                        drop(guard);
                        self.set_terminal_error(registration_id, detail.clone());
                        return Err(detail);
                    }
                }
            }

            let mut persist_needed = false;
            if let Some(row) = guard
                .rows
                .iter_mut()
                .find(|r| r.registration_id == registration_id)
            {
                row.status = status;
                row.error = error;
                row.next_retry_at = next_retry_at;
                if let Some((remote_server_id, remote_pub_key, meta)) = online_pin {
                    let newly_pinned = row.server_id.as_deref() != Some(remote_server_id.as_str())
                        || row.pinned_public_key_b64 != remote_pub_key;
                    row.server_id = Some(remote_server_id.clone());
                    if let Some(k) = remote_pub_key {
                        row.pinned_public_key_b64 = Some(k);
                    }
                    row.last_online_at = meta.connected_at.clone();
                    if let Some(link) = guard.links.get(registration_id) {
                        *link.server_id.lock().unwrap_or_else(|e| e.into_inner()) =
                            Some(remote_server_id.clone());
                        *link.meta.lock().unwrap_or_else(|e| e.into_inner()) = meta;
                    }
                    persist_needed = newly_pinned;
                    notify_online_server = Some(remote_server_id);
                }
            }
            if persist_needed {
                let snapshot = guard.rows.clone();
                let _ = persist_hosts_file(&self.lyrel_home, &snapshot);
            }
        }
        self.notify_observers();
        Ok(notify_online_server)
    }

    fn set_terminal_error(&self, registration_id: &str, detail: HostErrorDetail) {
        {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(row) = guard
                .rows
                .iter_mut()
                .find(|r| r.registration_id == registration_id)
            {
                row.status = HostStatus::Error;
                row.error = Some(detail);
                row.next_retry_at = None;
            }
            let snapshot = guard.rows.clone();
            let _ = persist_hosts_file(&self.lyrel_home, &snapshot);
        }
        self.notify_observers();
    }

    fn spawn_link_worker(self: &Arc<Self>, row: SavedHost) {
        let Ok(handle_rt) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
        let cancel = self.shutdown.child_token();
        let link_handle = LinkHandle {
            server_id: Arc::new(Mutex::new(row.server_id.clone())),
            cmd_tx: cmd_tx.clone(),
            cancel: cancel.clone(),
            meta: Arc::new(Mutex::new(LiveLinkMeta::default())),
        };
        {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(old) = guard.links.remove(&row.registration_id) {
                old.cancel.cancel();
            }
            guard.links.insert(row.registration_id.clone(), link_handle);
        }

        let svc = Arc::clone(self);
        handle_rt.spawn(async move {
            svc.run_link_supervisor(row, cmd_rx, cancel).await;
        });
    }

    async fn run_link_supervisor(
        self: Arc<Self>,
        row: SavedHost,
        mut cmd_rx: mpsc::UnboundedReceiver<LinkCommand>,
        cancel: CancellationToken,
    ) {
        let mut backoff = self.config.initial_backoff;

        loop {
            if cancel.is_cancelled() {
                break;
            }
            let parsed = match parse_host_connection(&row.connection) {
                Ok(p) => p,
                Err(err) => {
                    self.set_terminal_error(
                        &row.registration_id,
                        HostErrorDetail {
                            code: err.code,
                            message: err.message,
                        },
                    );
                    break;
                }
            };

            let _ = self.update_row_state(
                &row.registration_id,
                HostStatus::Connecting,
                None,
                None,
                None,
            );

            match self
                .run_single_link_session(&row.registration_id, parsed, &mut cmd_rx, &cancel)
                .await
            {
                LinkSessionExit::Cancelled => break,
                LinkSessionExit::TerminalError(detail) => {
                    self.set_terminal_error(&row.registration_id, detail);
                    // Fail any pending commands while halted in error state.
                    drain_pending_commands_offline(&mut cmd_rx, "Host halted in error state");
                    break;
                }
                LinkSessionExit::TransientOffline(reason) => {
                    backoff = backoff.min(self.config.max_backoff);
                    let next_retry = (Utc::now()
                        + chrono::Duration::from_std(backoff).unwrap_or_default())
                    .to_rfc3339_opts(SecondsFormat::Millis, true);
                    let _ = self.update_row_state(
                        &row.registration_id,
                        HostStatus::Offline,
                        Some(HostErrorDetail {
                            code: HostErrorCode::HostOffline.as_str().to_owned(),
                            message: reason,
                        }),
                        Some(next_retry),
                        None,
                    );
                    drain_pending_commands_offline(&mut cmd_rx, "Host is offline");
                    tokio::select! {
                        biased;
                        _ = cancel.cancelled() => break,
                        _ = tokio::time::sleep(backoff) => {}
                    }
                    backoff = (backoff * 2).min(self.config.max_backoff);
                }
                LinkSessionExit::ConnectedThenDropped(reason) => {
                    backoff = self.config.initial_backoff;
                    let next_retry = (Utc::now()
                        + chrono::Duration::from_std(backoff).unwrap_or_default())
                    .to_rfc3339_opts(SecondsFormat::Millis, true);
                    let _ = self.update_row_state(
                        &row.registration_id,
                        HostStatus::Offline,
                        Some(HostErrorDetail {
                            code: HostErrorCode::HostOffline.as_str().to_owned(),
                            message: reason,
                        }),
                        Some(next_retry),
                        None,
                    );
                    tokio::select! {
                        biased;
                        _ = cancel.cancelled() => break,
                        _ = tokio::time::sleep(backoff) => {}
                    }
                    backoff = (backoff * 2).min(self.config.max_backoff);
                }
            }
        }
    }

    async fn run_single_link_session(
        self: &Arc<Self>,
        registration_id: &str,
        target: ParsedHostTarget,
        cmd_rx: &mut mpsc::UnboundedReceiver<LinkCommand>,
        cancel: &CancellationToken,
    ) -> LinkSessionExit {
        let (ws_url, relay_offer, password, invite) = match target {
            ParsedHostTarget::Direct {
                ws_url,
                password,
                invite,
                ..
            } => (ws_url, None, password, invite),
            ParsedHostTarget::Relay {
                ws_url,
                offer,
                password,
                ..
            } => {
                let inv = offer.invite().map(ToOwned::to_owned);
                (ws_url, Some(offer), password, inv)
            }
        };

        let ws_connect = tokio::select! {
            biased;
            _ = cancel.cancelled() => return LinkSessionExit::Cancelled,
            res = connect_async(&ws_url) => res,
        };
        let (mut ws, _) = match ws_connect {
            Ok(pair) => pair,
            Err(_) => {
                return LinkSessionExit::TransientOffline(
                    "Unable to reach remote connected host".to_owned(),
                );
            }
        };

        // Optional Relay Noise NK protected handshake (mandatory protected mode; zero legacy box).
        let mut protected: Option<ProtectedChannel> = None;
        let pinned_noise_pk: Option<String> = if let Some(ref offer) = relay_offer {
            let pk_b64 = offer.daemon_public_key_b64().to_owned();
            let pk_bytes = match STANDARD.decode(&pk_b64) {
                Ok(b) if b.len() == 32 => {
                    let mut arr = [0u8; 32];
                    arr.copy_from_slice(&b);
                    arr
                }
                _ => {
                    return LinkSessionExit::TerminalError(HostErrorDetail {
                        code: HostErrorCode::AuthFailed.as_str().to_owned(),
                        message: "Invalid daemon public key in relay offer".to_owned(),
                    });
                }
            };
            let mut eph = [0u8; 32];
            if getrandom::fill(&mut eph).is_err() {
                return LinkSessionExit::TransientOffline(
                    "System randomness unavailable".to_owned(),
                );
            }
            let eph_kp = NoiseKeyPair::from_secret_bytes(eph);
            let (handshake, hello_json) = match ClientHandshake::start(
                pk_bytes,
                eph_kp,
                NegotiatedParams {
                    binary_ciphertext: true,
                },
            ) {
                Ok(h) => h,
                Err(_) => {
                    return LinkSessionExit::TerminalError(HostErrorDetail {
                        code: HostErrorCode::AuthFailed.as_str().to_owned(),
                        message: "Failed to initialize protected relay handshake".to_owned(),
                    });
                }
            };
            if ws
                .send(TungsteniteMessage::Text(hello_json.into()))
                .await
                .is_err()
            {
                return LinkSessionExit::TransientOffline(
                    "Relay closed during handshake".to_owned(),
                );
            }
            let ready_text = loop {
                tokio::select! {
                    biased;
                    _ = cancel.cancelled() => return LinkSessionExit::Cancelled,
                    frame = ws.next() => match frame {
                        Some(Ok(TungsteniteMessage::Text(t))) => break t.to_string(),
                        Some(Ok(TungsteniteMessage::Ping(p))) => {
                            let _ = ws.send(TungsteniteMessage::Pong(p)).await;
                        }
                        Some(Ok(TungsteniteMessage::Pong(_))) => {}
                        Some(Ok(TungsteniteMessage::Close(cf))) => {
                            let code = cf.as_ref().map(|c| u16::from(c.code));
                            if matches!(code, Some(1008) | Some(4002) | Some(4003)) {
                                return LinkSessionExit::TerminalError(HostErrorDetail {
                                    code: HostErrorCode::AuthFailed.as_str().to_owned(),
                                    message: "Relay protected handshake rejected".to_owned(),
                                });
                            }
                            return LinkSessionExit::TransientOffline("Relay closed before ready".to_owned());
                        }
                        _ => {
                            return LinkSessionExit::TransientOffline("Relay disconnected before ready".to_owned());
                        }
                    }
                }
            };
            match handshake.accept_ready(&ready_text) {
                Ok(ch) => {
                    protected = Some(ch);
                    Some(pk_b64)
                }
                Err(_) => {
                    return LinkSessionExit::TerminalError(HostErrorDetail {
                        code: HostErrorCode::AuthFailed.as_str().to_owned(),
                        message: "Protected relay E2EE handshake failed".to_owned(),
                    });
                }
            }
        } else {
            None
        };

        // Send physical host-link `hello`.
        let client_hello = json!({
            "type": "hello",
            "clientId": format!("host-link-{}", self.self_server_id),
            "clientType": "cli",
            "protocolVersion": WS_PROTOCOL_VERSION,
            "hostLink": true,
            "device": {
                "alg": "ed25519",
                "publicKeyB64": self.daemon_public_key_b64,
                "label": self.self_label,
            },
            "invite": invite,
            "auth": password.map(|pw| json!({ "kind": "password", "password": pw })),
            "capabilities": {
                "connectedHosts": true,
                "hostMultiplexing": true,
                "binaryChunkingV1": true,
                "frameCodecs": ["deflate-raw"],
            },
        });
        let hello_text = client_hello.to_string();
        if send_link_text(&mut ws, protected.as_mut(), hello_text)
            .await
            .is_err()
        {
            return LinkSessionExit::TransientOffline("Failed to send host-link hello".to_owned());
        }

        // Complete optional `hello.challenge` -> `hello.proof` and await `server_info`.
        let mut challenged_daemon_pk: Option<String> = None;
        let (remote_server_id, remote_key, live_meta) = loop {
            let decoded = match recv_link_frame(&mut ws, protected.as_mut(), cancel).await {
                RecvFrame::Cancelled => return LinkSessionExit::Cancelled,
                RecvFrame::Closed(code) => {
                    if matches!(code, Some(4401) | Some(1008) | Some(4002) | Some(4003)) {
                        return LinkSessionExit::TerminalError(HostErrorDetail {
                            code: HostErrorCode::AuthFailed.as_str().to_owned(),
                            message: "Remote daemon rejected host-link authentication".to_owned(),
                        });
                    }
                    return LinkSessionExit::TransientOffline(
                        "Remote daemon closed during hello".to_owned(),
                    );
                }
                RecvFrame::Frame(f) => f,
            };
            let TransportFrame::Text(text) = decoded else {
                continue;
            };
            let Ok(val) = serde_json::from_str::<Value>(&text) else {
                continue;
            };
            match val.get("type").and_then(Value::as_str) {
                Some("hello.challenge") => {
                    let nonce = val.get("nonce").and_then(Value::as_str).unwrap_or("");
                    let daemon_pk = val
                        .get("daemonPublicKeyB64")
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    if !daemon_pk.is_empty() {
                        challenged_daemon_pk = Some(daemon_pk.to_owned());
                    }
                    let srv_id = val.get("serverId").and_then(Value::as_str).unwrap_or("");
                    let sig = sign_device_auth(&self.daemon_key_seed, srv_id, daemon_pk, nonce);
                    let proof = WsHelloProofMessage {
                        alg: DeviceKeyAlg::Ed25519,
                        signature_b64: sig,
                    };
                    let proof_env = json!({
                        "type": "hello.proof",
                        "alg": proof.alg,
                        "signatureB64": proof.signature_b64,
                    });
                    if send_link_text(&mut ws, protected.as_mut(), proof_env.to_string())
                        .await
                        .is_err()
                    {
                        return LinkSessionExit::TransientOffline(
                            "Failed to send hello.proof".to_owned(),
                        );
                    }
                }
                Some("hello.rejected") => {
                    let msg = val
                        .get("message")
                        .and_then(Value::as_str)
                        .unwrap_or("Authentication rejected");
                    return LinkSessionExit::TerminalError(HostErrorDetail {
                        code: HostErrorCode::AuthFailed.as_str().to_owned(),
                        message: msg.to_owned(),
                    });
                }
                Some("session") => {
                    let Some(msg) = val.get("message") else {
                        continue;
                    };
                    if msg.get("type").and_then(Value::as_str) != Some("status") {
                        continue;
                    }
                    let Some(payload) = msg.get("payload") else {
                        continue;
                    };
                    if payload.get("status").and_then(Value::as_str) != Some("server_info") {
                        continue;
                    }
                    let features = payload.get("features");
                    let supports_hosts = features
                        .and_then(|f| f.get("connectedHosts"))
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    let supports_mux = features
                        .and_then(|f| f.get("hostMultiplexing"))
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    if !supports_hosts || !supports_mux {
                        return LinkSessionExit::TerminalError(HostErrorDetail {
                            code: HostErrorCode::UnsupportedCapability.as_str().to_owned(),
                            message: "Remote daemon does not advertise connectedHosts and hostMultiplexing".to_owned(),
                        });
                    }
                    let Some(srv_id) = payload
                        .get("serverId")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .map(ToOwned::to_owned)
                    else {
                        return LinkSessionExit::TerminalError(HostErrorDetail {
                            code: HostErrorCode::InvalidMessage.as_str().to_owned(),
                            message: "Remote server_info missing serverId".to_owned(),
                        });
                    };
                    let version = payload
                        .get("version")
                        .and_then(Value::as_str)
                        .map(ToOwned::to_owned);
                    let permissions = payload.get("permissions").and_then(|p| {
                        serde_json::from_value::<Vec<DaemonPermission>>(p.clone()).ok()
                    });
                    let connected_at =
                        Some(Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true));
                    let meta = LiveLinkMeta {
                        version,
                        permissions,
                        connected_at,
                    };
                    let key_to_pin = pinned_noise_pk.or(challenged_daemon_pk).or_else(|| {
                        payload
                            .get("daemonPublicKeyB64")
                            .and_then(Value::as_str)
                            .map(ToOwned::to_owned)
                    });
                    break (srv_id, key_to_pin, meta);
                }
                _ => {}
            }
        };

        // Enforce identity pinning, duplicate check, and self-host rejection.
        if let Err(detail) = self.update_row_state(
            registration_id,
            HostStatus::Online,
            None,
            None,
            Some((remote_server_id.clone(), remote_key, live_meta)),
        ) {
            return LinkSessionExit::TerminalError(detail);
        }

        // Trigger automatic reattachment of persisted cross-host agent_subscriptions.
        self.spawn_subscription_reattach(remote_server_id.clone());

        // Physical link multiplexing loop.
        // Reverse implicit auth invariant: this loop NEVER dispatches unsolicited RPCs or
        // `hosts.route.open.request` sent by Daemon B back toward Daemon A.
        let mut pending_opens: PendingOpensMap = HashMap::new();
        let mut remote_to_local: HashMap<String, String> = HashMap::new();
        // Per-remote-route map of in-flight non-idempotent request IDs -> requestType.
        let mut inflight_writes: HashMap<String, HashMap<String, String>> = HashMap::new();

        let drop_reason = loop {
            tokio::select! {
                biased;
                _ = cancel.cancelled() => {
                    fail_all_on_drop(
                        self,
                        &remote_server_id,
                        &mut pending_opens,
                        &remote_to_local,
                        &mut inflight_writes,
                        "Host link stopped",
                    );
                    return LinkSessionExit::Cancelled;
                }
                maybe_cmd = cmd_rx.recv() => {
                    let Some(cmd) = maybe_cmd else {
                        fail_all_on_drop(
                            self,
                            &remote_server_id,
                            &mut pending_opens,
                            &remote_to_local,
                            &mut inflight_writes,
                            "Host link command channel closed",
                        );
                        return LinkSessionExit::Cancelled;
                    };
                    match cmd {
                        LinkCommand::OpenChannel {
                            scope_id,
                            local_route_id,
                            reply,
                        } => {
                            let req_id = format!("hlopen_{}", Uuid::new_v4().simple());
                            let msg = json!({
                                "type": "session",
                                "message": {
                                    "type": "hosts.link.open.request",
                                    "requestId": req_id,
                                    "channelId": scope_id,
                                    "flowControl": true,
                                }
                            });
                            pending_opens.insert(req_id, (local_route_id, reply));
                            if send_link_text(&mut ws, protected.as_mut(), msg.to_string()).await.is_err() {
                                break "Physical link write failed".to_owned();
                            }
                        }
                        LinkCommand::SendText {
                            remote_route_id,
                            data,
                            pending_request,
                        } => {
                            if let Some((req_id, req_type)) = pending_request {
                                inflight_writes
                                    .entry(remote_route_id.clone())
                                    .or_default()
                                    .insert(req_id, req_type);
                            }
                            let msg = json!({
                                "type": "session",
                                "message": {
                                    "type": "hosts.route.frame.request",
                                    "routeId": remote_route_id,
                                    "data": data,
                                    "binary": false,
                                }
                            });
                            if send_link_text(&mut ws, protected.as_mut(), msg.to_string()).await.is_err() {
                                break "Physical link write failed".to_owned();
                            }
                        }
                        LinkCommand::SendBinary {
                            remote_route_id,
                            payload,
                        } => {
                            // Zero-copy `0x30` framing — NEVER base64-encoded, NEVER re-compressed.
                            let Ok(frame) = encode_host_route_frame(&remote_route_id, &payload) else {
                                if let Some(local_id) = remote_to_local.remove(&remote_route_id) {
                                    let removed = {
                                        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                                        g.routes.remove(&local_id)
                                    };
                                    if let Some(r) = removed {
                                        close_caller_route(
                                            &r,
                                            HostsRouteCloseCode::ResourceLimit,
                                            "Binary payload exceeds 0x30 host-route limit",
                                        );
                                    }
                                }
                                continue;
                            };
                            if send_link_binary(&mut ws, protected.as_mut(), frame).await.is_err() {
                                break "Physical link binary write failed".to_owned();
                            }
                        }
                        LinkCommand::CloseChannel { remote_route_id } => {
                            remote_to_local.remove(&remote_route_id);
                            inflight_writes.remove(&remote_route_id);
                            let msg = json!({
                                "type": "session",
                                "message": {
                                    "type": "hosts.route.close.request",
                                    "routeId": remote_route_id,
                                }
                            });
                            if send_link_text(&mut ws, protected.as_mut(), msg.to_string()).await.is_err() {
                                break "Physical link write failed".to_owned();
                            }
                        }
                    }
                }
                incoming = recv_link_frame(&mut ws, protected.as_mut(), cancel) => {
                    match incoming {
                        RecvFrame::Cancelled => {
                            fail_all_on_drop(
                                self,
                                &remote_server_id,
                                &mut pending_opens,
                                &remote_to_local,
                                &mut inflight_writes,
                                "Host link stopped",
                            );
                            return LinkSessionExit::Cancelled;
                        }
                        RecvFrame::Closed(_) => {
                            break "Physical link disconnected".to_owned();
                        }
                        RecvFrame::Frame(TransportFrame::Binary(bin)) => {
                            let Ok(routed) = decode_host_route_frame(bin) else {
                                continue;
                            };
                            let Some(local_id) = remote_to_local.get(&routed.route_id).cloned() else {
                                continue;
                            };
                            let route_arc = {
                                let g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                                g.routes.get(&local_id).cloned()
                            };
                            let Some(route_arc) = route_arc else {
                                continue;
                            };
                            let Ok(rewrapped) = encode_host_route_frame(&local_id, &routed.payload) else {
                                continue;
                            };
                            let overflow = {
                                let r = route_arc.lock().unwrap_or_else(|e| e.into_inner());
                                let cur = r.buffered_bytes.load(Ordering::Acquire);
                                cur.saturating_add(rewrapped.len()) > self.config.max_channel_buffered_bytes
                                    || r.caller_sender.send_binary(rewrapped).is_err()
                            };
                            if overflow {
                                remote_to_local.remove(&routed.route_id);
                                inflight_writes.remove(&routed.route_id);
                                let removed = {
                                    let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                                    g.routes.remove(&local_id)
                                };
                                if let Some(r) = removed {
                                    close_caller_route(
                                        &r,
                                        HostsRouteCloseCode::ResourceLimit,
                                        "Virtual host channel buffer limit reached",
                                    );
                                }
                                let close_msg = json!({
                                    "type": "session",
                                    "message": {
                                        "type": "hosts.route.close.request",
                                        "routeId": routed.route_id,
                                    }
                                });
                                let _ = send_link_text(&mut ws, protected.as_mut(), close_msg.to_string()).await;
                            }
                        }
                        RecvFrame::Frame(TransportFrame::Text(text)) => {
                            let Ok(val) = serde_json::from_str::<Value>(&text) else {
                                continue;
                            };
                            if val.get("type").and_then(Value::as_str) != Some("session") {
                                continue;
                            }
                            let Some(msg) = val.get("message") else {
                                continue;
                            };
                            match msg.get("type").and_then(Value::as_str) {
                                Some("hosts.link.open.response") => {
                                    let Some(payload) = msg.get("payload") else { continue };
                                    let req_id = payload.get("requestId").and_then(Value::as_str).unwrap_or("");
                                    let remote_id = payload.get("routeId").and_then(Value::as_str).unwrap_or("").to_owned();
                                    if let Some((local_id, reply)) = pending_opens.remove(req_id) {
                                        remote_to_local.insert(remote_id.clone(), local_id);
                                        let _ = reply.send(Ok(remote_id));
                                    }
                                }
                                Some("rpc_error") => {
                                    let Some(payload) = msg.get("payload") else { continue };
                                    let req_id = payload.get("requestId").and_then(Value::as_str).unwrap_or("");
                                    if let Some((_local_id, reply)) = pending_opens.remove(req_id) {
                                        let code = payload.get("code").and_then(Value::as_str).unwrap_or("host_offline");
                                        let err_msg = payload.get("error").and_then(Value::as_str).unwrap_or("Host link open rejected");
                                        let _ = reply.send(Err(ConnectedHostError::custom(code, err_msg)));
                                    }
                                }
                                Some("hosts.route.frame") => {
                                    let Some(payload) = msg.get("payload") else { continue };
                                    let remote_id = payload.get("subscriptionId").and_then(Value::as_str).unwrap_or("");
                                    let data = payload.get("data").and_then(Value::as_str).unwrap_or("");
                                    // Clear tracked in-flight request if this inner payload settles it.
                                    if let Some(req_id) = extract_settled_request_id(data)
                                        && let Some(map) = inflight_writes.get_mut(remote_id)
                                    {
                                        map.remove(&req_id);
                                    }
                                    let Some(local_id) = remote_to_local.get(remote_id).cloned() else {
                                        continue;
                                    };
                                    let route_arc = {
                                        let g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                                        g.routes.get(&local_id).cloned()
                                    };
                                    if let Some(route_arc) = route_arc {
                                        let out = HostsHubOutbound::HostsRouteFrame {
                                            payload: serde_json::to_value(HostsRouteFramePayload {
                                                subscription_id: local_id.clone(),
                                                data: data.to_owned(),
                                                binary: false,
                                            })
                                            .unwrap_or(Value::Null),
                                        };
                                        let env = json!({ "type": "session", "message": out });
                                        let send_ok = {
                                            let r = route_arc.lock().unwrap_or_else(|e| e.into_inner());
                                            r.caller_sender.send_json(&env).is_ok()
                                        };
                                        if !send_ok {
                                            remote_to_local.remove(remote_id);
                                            inflight_writes.remove(remote_id);
                                            let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                                            g.routes.remove(&local_id);
                                        }
                                    }
                                }
                                Some("hosts.route.closed") => {
                                    let Some(payload) = msg.get("payload") else { continue };
                                    let remote_id = payload.get("subscriptionId").and_then(Value::as_str).unwrap_or("");
                                    let code_str = payload.get("code").and_then(Value::as_str).unwrap_or("host_offline");
                                    let close_msg = payload.get("message").and_then(Value::as_str).unwrap_or("Route closed");
                                    let close_code = HostsRouteCloseCode::from_wire(code_str)
                                        .unwrap_or(HostsRouteCloseCode::HostOffline);
                                    if let Some(local_id) = remote_to_local.remove(remote_id) {
                                        let pending = inflight_writes.remove(remote_id).unwrap_or_default();
                                        let removed = {
                                            let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                                            g.routes.remove(&local_id)
                                        };
                                        if let Some(r) = removed {
                                            if close_code == HostsRouteCloseCode::HostOffline {
                                                emit_connection_lost_for_pending(
                                                    &r,
                                                    &local_id,
                                                    &remote_server_id,
                                                    &pending,
                                                );
                                            }
                                            close_caller_route(&r, close_code, close_msg);
                                        }
                                    }
                                }
                                // Unsolicited inbound RPCs or hosts.route.open from B are ignored
                                // unconditionally (hard forbid reverse implicit auth).
                                _ => {}
                            }
                        }
                    }
                }
            }
        };

        fail_all_on_drop(
            self,
            &remote_server_id,
            &mut pending_opens,
            &remote_to_local,
            &mut inflight_writes,
            &drop_reason,
        );
        LinkSessionExit::ConnectedThenDropped(drop_reason)
    }

    /// Reattaches persisted cross-host `agent_subscriptions` for `target_server_id` when the link
    /// becomes online. Stops ONLY if the host is removed or the remote agent is confirmed
    /// archived/deleted (`agent_not_found` or `archivedAt != null`).
    fn spawn_subscription_reattach(self: &Arc<Self>, target_server_id: String) {
        let Ok(records) = self.subscriptions.list_for_server(&target_server_id) else {
            return;
        };
        if records.is_empty() {
            return;
        }
        let svc = Arc::clone(self);
        tokio::spawn(async move {
            for rec in records {
                let guard_key = rec.id.clone();
                {
                    let mut active = svc
                        .active_sub_reattach
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    if !active.insert(guard_key.clone()) {
                        continue;
                    }
                }
                let svc_inner = Arc::clone(&svc);
                let srv = target_server_id.clone();
                tokio::spawn(async move {
                    let _ = svc_inner
                        .reattach_one_subscription(&rec.id, &srv, &rec.target_agent_id)
                        .await;
                    svc_inner
                        .active_sub_reattach
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .remove(&guard_key);
                });
            }
        });
    }

    async fn reattach_one_subscription(
        self: &Arc<Self>,
        sub_id: &str,
        target_server_id: &str,
        target_agent_id: &str,
    ) {
        let (registration_id, link_tx) = {
            let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let Some(row) = guard
                .rows
                .iter()
                .find(|r| r.server_id.as_deref() == Some(target_server_id))
            else {
                return;
            };
            let Some(link) = guard.links.get(&row.registration_id) else {
                return;
            };
            (row.registration_id.clone(), link.cmd_tx.clone())
        };
        let (out_tx, mut out_rx) = mpsc::unbounded_channel();
        let hc = CancellationToken::new();
        let sender = OutboundSender::new(out_tx, 1024 * 1024, hc);
        let local_route_id = format!("asub_rt_{}", Uuid::new_v4().simple());
        let (reply_tx, reply_rx) = oneshot::channel();
        if link_tx
            .send(LinkCommand::OpenChannel {
                scope_id: format!("agent-sub:{sub_id}"),
                local_route_id: local_route_id.clone(),
                reply: reply_tx,
            })
            .is_err()
        {
            return;
        }

        let Ok(Ok(Ok(remote_route_id))) =
            tokio::time::timeout(DEFAULT_LINK_RPC_TIMEOUT, reply_rx).await
        else {
            // Transient failure: preserve SQLite row for next reconnect attempt.
            return;
        };

        // Register the synthetic route so incoming `hosts.route.frame` delivers to `out_rx`.
        let route = Arc::new(Mutex::new(ActiveCallerRoute {
            local_route_id: local_route_id.clone(),
            registration_id,
            scope_id: format!("agent-sub:{sub_id}"),
            remote_route_id: remote_route_id.clone(),
            caller_source_id: SourceId::new(0),
            caller_account_id: "system".to_owned(),
            caller_session_id: "system".to_owned(),
            caller_credential_id: None,
            caller_is_password_only: false,
            caller_is_unprotected_relay: false,
            caller_permissions: vec![
                DaemonPermission::DaemonRead,
                DaemonPermission::WorkspaceRead,
            ],
            caller_sender: sender,
            hello_intercepted: true,
            link_tx: link_tx.clone(),
            buffered_bytes: Arc::new(AtomicUsize::new(0)),
            closed: Arc::new(AtomicBool::new(false)),
        }));
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .routes
            .insert(local_route_id.clone(), route);

        let svc = Arc::clone(self);
        let sub_id_owned = sub_id.to_owned();
        let target_agent_owned = target_agent_id.to_owned();
        let target_server_owned = target_server_id.to_owned();
        let local_id_owned = local_route_id.clone();
        let link_tx_cleanup = link_tx.clone();
        tokio::spawn(async move {
            while let Some((msg, _)) = out_rx.recv().await {
                let axum::extract::ws::Message::Text(txt) = msg else {
                    continue;
                };
                let Ok(env) = serde_json::from_str::<Value>(&txt) else {
                    continue;
                };
                let Some(smsg_outer) = env.get("message") else {
                    continue;
                };
                if smsg_outer.get("type").and_then(Value::as_str) == Some("hosts.route.closed") {
                    break;
                }
                let Some(data_str) = smsg_outer
                    .get("payload")
                    .and_then(|p| p.get("data"))
                    .and_then(Value::as_str)
                else {
                    continue;
                };
                let Ok(inner) = serde_json::from_str::<Value>(data_str) else {
                    continue;
                };
                if inner.get("type").and_then(Value::as_str) == Some("session")
                    && let Some(smsg) = inner.get("message")
                {
                    match smsg.get("type").and_then(Value::as_str) {
                        Some("rpc_error") => {
                            let code = smsg
                                .get("payload")
                                .and_then(|p| p.get("code"))
                                .and_then(Value::as_str);
                            if code == Some("agent_not_found") {
                                let _ = svc.subscriptions.delete(&sub_id_owned);
                                let _ = svc.subscriptions.delete_for_target(
                                    &target_agent_owned,
                                    Some(&target_server_owned),
                                );
                                break;
                            }
                        }
                        Some("fetch_agent_response") => {
                            let archived = smsg
                                .get("payload")
                                .and_then(|p| p.get("agent"))
                                .and_then(|a| a.get("archivedAt"))
                                .is_some_and(|v| !v.is_null());
                            if archived {
                                let _ = svc.subscriptions.delete(&sub_id_owned);
                                let _ = svc.subscriptions.delete_for_target(
                                    &target_agent_owned,
                                    Some(&target_server_owned),
                                );
                            }
                            break;
                        }
                        Some("agent_archived") => {
                            let _ = svc.subscriptions.delete(&sub_id_owned);
                            let _ = svc
                                .subscriptions
                                .delete_for_target(&target_agent_owned, Some(&target_server_owned));
                            break;
                        }
                        _ => {}
                    }
                }
            }
            let remote_id = {
                let mut g = svc.inner.lock().unwrap_or_else(|e| e.into_inner());
                g.routes.remove(&local_id_owned).map(|r| {
                    r.lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .remote_route_id
                        .clone()
                })
            };
            if let Some(rid) = remote_id {
                let _ = link_tx_cleanup.send(LinkCommand::CloseChannel {
                    remote_route_id: rid,
                });
            }
        });

        let hello = json!({
            "type": "hello",
            "clientId": format!("agent-sub-{}", sub_id),
            "clientType": "cli",
            "protocolVersion": WS_PROTOCOL_VERSION,
            "sessionPermissions": ["daemon.read", "workspace.read"],
            "producer": {
                "serverId": self.self_server_id,
                "sourceId": format!("agent-sub:{sub_id}"),
            },
        });
        let _ = link_tx.send(LinkCommand::SendText {
            remote_route_id: remote_route_id.clone(),
            data: hello.to_string(),
            pending_request: None,
        });
        let fetch = json!({
            "type": "session",
            "message": {
                "type": "fetch_agent_request",
                "requestId": format!("asub_fetch_{}", Uuid::new_v4().simple()),
                "agentId": target_agent_id,
            }
        });
        let _ = link_tx.send(LinkCommand::SendText {
            remote_route_id,
            data: fetch.to_string(),
            pending_request: None,
        });
    }
}

enum LinkSessionExit {
    Cancelled,
    TerminalError(HostErrorDetail),
    TransientOffline(String),
    ConnectedThenDropped(String),
}

enum RecvFrame {
    Frame(TransportFrame),
    Closed(Option<u16>),
    Cancelled,
}

async fn send_link_text(
    ws: &mut OutboundWs,
    protected: Option<&mut ProtectedChannel>,
    text: String,
) -> Result<(), ()> {
    if let Some(ch) = protected {
        let wire = ch.encrypt_text(&text).map_err(|_| ())?;
        match wire {
            ProtectedWireFrame::Binary(b) => ws
                .send(TungsteniteMessage::Binary(Bytes::from(b)))
                .await
                .map_err(|_| ()),
            ProtectedWireFrame::Base64Text(t) => ws
                .send(TungsteniteMessage::Text(t.into()))
                .await
                .map_err(|_| ()),
        }
    } else {
        ws.send(TungsteniteMessage::Text(text.into()))
            .await
            .map_err(|_| ())
    }
}

async fn send_link_binary(
    ws: &mut OutboundWs,
    protected: Option<&mut ProtectedChannel>,
    bytes: Bytes,
) -> Result<(), ()> {
    if let Some(ch) = protected {
        let wire = ch.encrypt_binary(&bytes).map_err(|_| ())?;
        match wire {
            ProtectedWireFrame::Binary(b) => ws
                .send(TungsteniteMessage::Binary(Bytes::from(b)))
                .await
                .map_err(|_| ()),
            ProtectedWireFrame::Base64Text(t) => ws
                .send(TungsteniteMessage::Text(t.into()))
                .await
                .map_err(|_| ()),
        }
    } else {
        ws.send(TungsteniteMessage::Binary(bytes))
            .await
            .map_err(|_| ())
    }
}

async fn recv_link_frame(
    ws: &mut OutboundWs,
    protected: Option<&mut ProtectedChannel>,
    cancel: &CancellationToken,
) -> RecvFrame {
    loop {
        let next = tokio::select! {
            biased;
            _ = cancel.cancelled() => return RecvFrame::Cancelled,
            item = ws.next() => item,
        };
        let msg = match next {
            Some(Ok(m)) => m,
            Some(Err(_)) | None => return RecvFrame::Closed(None),
        };
        match msg {
            TungsteniteMessage::Ping(p) => {
                let _ = ws.send(TungsteniteMessage::Pong(p)).await;
            }
            TungsteniteMessage::Pong(_) => {}
            TungsteniteMessage::Close(cf) => {
                return RecvFrame::Closed(cf.map(|c| u16::from(c.code)));
            }
            TungsteniteMessage::Text(text) => {
                if let Some(ch) = protected {
                    let wire = ProtectedWireFrame::Base64Text(text.to_string());
                    match ch.decrypt_frame(&wire) {
                        Ok(DecodedApplicationFrame::Text(t)) => {
                            return RecvFrame::Frame(TransportFrame::Text(t));
                        }
                        Ok(DecodedApplicationFrame::Binary(b)) => {
                            return RecvFrame::Frame(TransportFrame::Binary(Bytes::from(b)));
                        }
                        Err(_) => return RecvFrame::Closed(Some(4003)),
                    }
                }
                return RecvFrame::Frame(TransportFrame::Text(text.to_string()));
            }
            TungsteniteMessage::Binary(bin) => {
                if let Some(ch) = protected {
                    let wire = ProtectedWireFrame::Binary(bin.to_vec());
                    match ch.decrypt_frame(&wire) {
                        Ok(DecodedApplicationFrame::Text(t)) => {
                            return RecvFrame::Frame(TransportFrame::Text(t));
                        }
                        Ok(DecodedApplicationFrame::Binary(b)) => {
                            return RecvFrame::Frame(TransportFrame::Binary(Bytes::from(b)));
                        }
                        Err(_) => return RecvFrame::Closed(Some(4003)),
                    }
                }
                return RecvFrame::Frame(TransportFrame::Binary(bin));
            }
            _ => {}
        }
    }
}

fn take_routes_for_registration(
    routes: &mut HashMap<String, Arc<Mutex<ActiveCallerRoute>>>,
    registration_id: &str,
) -> Vec<Arc<Mutex<ActiveCallerRoute>>> {
    let keys: Vec<String> = routes
        .iter()
        .filter(|(_, r)| {
            r.lock().unwrap_or_else(|e| e.into_inner()).registration_id == registration_id
        })
        .map(|(k, _)| k.clone())
        .collect();
    keys.into_iter().filter_map(|k| routes.remove(&k)).collect()
}

fn close_caller_route(
    route_arc: &Arc<Mutex<ActiveCallerRoute>>,
    code: HostsRouteCloseCode,
    message: &str,
) {
    let (local_route_id, sender, was_open) = {
        let r = route_arc.lock().unwrap_or_else(|e| e.into_inner());
        let open = !r.closed.swap(true, Ordering::AcqRel);
        (r.local_route_id.clone(), r.caller_sender.clone(), open)
    };
    if was_open {
        let out = HostsHubOutbound::HostsRouteClosed {
            payload: serde_json::to_value(HostsRouteClosedPayload {
                subscription_id: local_route_id,
                code: code.as_str().to_owned(),
                message: message.to_owned(),
            })
            .unwrap_or(Value::Null),
        };
        let env = json!({ "type": "session", "message": out });
        let _ = sender.send_json(&env);
    }
}

fn close_caller_route_with_id(
    route_arc: &Arc<Mutex<ActiveCallerRoute>>,
    local_route_id: &str,
    code: HostsRouteCloseCode,
    message: &str,
) {
    let (sender, was_open) = {
        let r = route_arc.lock().unwrap_or_else(|e| e.into_inner());
        let open = !r.closed.swap(true, Ordering::AcqRel);
        (r.caller_sender.clone(), open)
    };
    if was_open {
        let out = HostsHubOutbound::HostsRouteClosed {
            payload: serde_json::to_value(HostsRouteClosedPayload {
                subscription_id: local_route_id.to_owned(),
                code: code.as_str().to_owned(),
                message: message.to_owned(),
            })
            .unwrap_or(Value::Null),
        };
        let env = json!({ "type": "session", "message": out });
        let _ = sender.send_json(&env);
    }
}

fn emit_connection_lost_for_pending(
    route_arc: &Arc<Mutex<ActiveCallerRoute>>,
    local_route_id: &str,
    server_id: &str,
    pending: &HashMap<String, String>,
) {
    if pending.is_empty() {
        return;
    }
    let sender = route_arc
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .caller_sender
        .clone();
    for (req_id, req_type) in pending {
        let inner = json!({
            "type": "session",
            "message": {
                "type": "rpc_error",
                "payload": {
                    "requestId": req_id,
                    "requestType": req_type,
                    "code": CODE_DAEMON_CONNECTION_LOST,
                    "outcome": "unknown",
                    "serverId": server_id,
                    "retryable": false,
                    "error": "Connected host link dropped before reply; outcome is unknown and will not be replayed",
                }
            }
        });
        let frame = HostsHubOutbound::HostsRouteFrame {
            payload: serde_json::to_value(HostsRouteFramePayload {
                subscription_id: local_route_id.to_owned(),
                data: inner.to_string(),
                binary: false,
            })
            .unwrap_or(Value::Null),
        };
        let env = json!({ "type": "session", "message": frame });
        let _ = sender.send_json(&env);
    }
}

fn fail_all_on_drop(
    svc: &ConnectedHostsService,
    remote_server_id: &str,
    pending_opens: &mut PendingOpensMap,
    remote_to_local: &HashMap<String, String>,
    inflight_writes: &mut HashMap<String, HashMap<String, String>>,
    reason: &str,
) {
    for (_, (_, reply)) in pending_opens.drain() {
        let _ = reply.send(Err(ConnectedHostError::typed(
            HostErrorCode::HostOffline,
            reason,
        )));
    }
    for (remote_id, local_id) in remote_to_local {
        let pending = inflight_writes.remove(remote_id).unwrap_or_default();
        let removed = {
            let mut g = svc.inner.lock().unwrap_or_else(|e| e.into_inner());
            g.routes.remove(local_id)
        };
        if let Some(r) = removed {
            emit_connection_lost_for_pending(&r, local_id, remote_server_id, &pending);
            close_caller_route_with_id(&r, local_id, HostsRouteCloseCode::HostOffline, reason);
        }
    }
}

fn drain_pending_commands_offline(cmd_rx: &mut mpsc::UnboundedReceiver<LinkCommand>, reason: &str) {
    while let Ok(cmd) = cmd_rx.try_recv() {
        if let LinkCommand::OpenChannel { reply, .. } = cmd {
            let _ = reply.send(Err(ConnectedHostError::typed(
                HostErrorCode::HostOffline,
                reason,
            )));
        }
    }
}

/// Rewrites a caller's first tunneled `hello` frame so the caller can never spoof `auth`,
/// escalate beyond its own `caller_permissions`, or drop provenance.
fn rewrite_caller_routed_hello(
    raw: &str,
    caller_permissions: &[DaemonPermission],
    self_server_id: &str,
    caller_account_id: &str,
) -> Result<String, ConnectedHostError> {
    let mut val: Value = serde_json::from_str(raw).map_err(|_| {
        ConnectedHostError::typed(HostErrorCode::InvalidMessage, "Malformed routed hello")
    })?;
    let Some(obj) = val.as_object_mut() else {
        return Err(ConnectedHostError::typed(
            HostErrorCode::InvalidMessage,
            "Routed hello must be a JSON object",
        ));
    };
    if obj.get("type").and_then(Value::as_str) != Some("hello") {
        return Err(ConnectedHostError::typed(
            HostErrorCode::InvalidMessage,
            "First frame on routed channel must be hello",
        ));
    }
    obj.remove("auth");
    obj.remove("invite");
    obj.insert("routed".to_owned(), Value::Bool(true));

    let effective_perms = match obj
        .get("sessionPermissions")
        .and_then(|v| serde_json::from_value::<Vec<DaemonPermission>>(v.clone()).ok())
    {
        Some(requested) => intersect_permissions(caller_permissions, &requested),
        None => caller_permissions.to_vec(),
    };
    obj.insert(
        "sessionPermissions".to_owned(),
        serde_json::to_value(effective_perms).unwrap_or(Value::Array(Vec::new())),
    );
    if !obj.contains_key("producer") {
        obj.insert(
            "producer".to_owned(),
            serde_json::to_value(WsHelloProducer {
                server_id: self_server_id.to_owned(),
                source_id: caller_account_id.to_owned(),
            })
            .unwrap_or(Value::Null),
        );
    }
    Ok(val.to_string())
}

fn extract_non_idempotent_request_meta(data: &str) -> Option<(String, String)> {
    let val: Value = serde_json::from_str(data).ok()?;
    if val.get("type").and_then(Value::as_str) != Some("session") {
        return None;
    }
    let msg = val.get("message")?;
    let msg_type = msg.get("type").and_then(Value::as_str)?;
    let req_id = msg.get("requestId").and_then(Value::as_str)?;
    if req_id.is_empty() || is_read_only_rpc(msg_type) {
        return None;
    }
    Some((req_id.to_owned(), msg_type.to_owned()))
}

fn is_read_only_rpc(msg_type: &str) -> bool {
    msg_type == "ping"
        || msg_type.contains(".list.")
        || msg_type.contains(".get.")
        || msg_type.starts_with("fetch_")
        || msg_type.ends_with(".status.get.request")
        || msg_type == "hosts.list.request"
}

fn extract_settled_request_id(data: &str) -> Option<String> {
    let val: Value = serde_json::from_str(data).ok()?;
    if val.get("type").and_then(Value::as_str) != Some("session") {
        return None;
    }
    let msg = val.get("message")?;
    msg.get("payload")
        .and_then(|p| p.get("requestId"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
}

fn load_hosts_file(lyrel_home: &Path) -> Vec<SavedHost> {
    let path = lyrel_home.join(HOSTS_REGISTRY_FILE);
    let Ok(bytes) = read_file_with_retry(&path) else {
        return Vec::new();
    };
    serde_json::from_slice::<Vec<SavedHost>>(&bytes).unwrap_or_default()
}

fn persist_hosts_file(lyrel_home: &Path, rows: &[SavedHost]) -> Result<(), ConnectedHostError> {
    let path = lyrel_home.join(HOSTS_REGISTRY_FILE);
    let encoded = serde_json::to_vec_pretty(rows)
        .map_err(|err| ConnectedHostError::custom("persist_error", err.to_string()))?;
    write_file_atomic(&path, &encoded)
        .map_err(|err| ConnectedHostError::custom("persist_error", err.to_string()))
}
