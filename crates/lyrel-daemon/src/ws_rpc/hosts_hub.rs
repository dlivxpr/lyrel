//! Session RPC dispatcher for the **Hub** domain (`hub.management.daemon.*` and
//! `hub.execution.*`) plus the outbound **Hub** WebSocket [`HubSessionHandler`].
//!
//! Security invariants:
//! - A **Hub** session is ALWAYS forbidden from mutating its own relationship or permissions.
//! - Default enrollment grants **zero** execution permissions; explicit `hub.execute` is required
//!   before `hub.execution.{agent.create,agent.validate,control}` are accepted.
//! - Agent creation and initial prompt delivery always pass through `CreationReceiptStore`
//!   (`idempotencyKey`) and `MessageReceiptStore` (`messageId`), storing only SHA-256 request
//!   fingerprints and sanitized IDs (never raw prompts or secrets). Restart-interrupted in-flight
//!   requests return `agent_request_outcome_unknown` instead of replaying automatically.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, Mutex, Weak};

use chrono::Utc;
use lyrel_protocol::envelope::DaemonPermission;
use lyrel_protocol::session::hosts_hub::{
    HostAddInput, HostUpdatePatch, HostsHubInbound, HostsHubOutbound, HostsLinkOpenResponsePayload,
    HubExecutionAgentCreateError, HubExecutionAgentCreateRequest, HubExecutionAgentValidateRequest,
    HubExecutionAgentValidationIssue, HubExecutionControlAction, HubExecutionControlRequest,
};
use serde_json::{Value, json};
use tokio::sync::{broadcast, mpsc};
use uuid::Uuid;

use super::access::AccessCallerContext;
use super::outbound_sender::{OutboundSender, send_rpc_error_pub, send_session_json_pub};
use crate::agents::{AgentManagerEvent, CreateAgentInput};
use crate::agents::{AgentPromptInput, ToolPolicy};
use crate::authorization::{ResourceTarget, SessionAuthorization};
use crate::connected_hosts::{HostLinkEndpoint, actor_for_caller};
use crate::context::{ServerTimingConfig, SharedDaemonState};
use crate::file_guard::CODE_PATH_FORBIDDEN;
use crate::hub_controller::{BoxFuture, HubExecutionRegistry, HubSessionHandler, is_hub_principal};
use crate::owned_subscriptions::SourceId;
use crate::receipts::{
    CODE_AGENT_REQUEST_OUTCOME_UNKNOWN, CreationKind, CreationPhase, CreationSnapshot,
    ReceiptError, SendAdmission,
};
use crate::triggers::{is_forbidden_trigger_project_root, validate_project_triggers};
use crate::workflows_runtime::user_paseo_home;
use lyrel_protocol::extension_tags::validate_lyrel_extension_tag;
use tokio_util::sync::CancellationToken;

/// Per-session routing context supplied to [`handle_hosts_hub_message`].
pub struct HostsRpcContext<'a> {
    /// Physical or virtual session `SourceId`.
    pub source_id: SourceId,
    /// `true` when this session is already routed (hard forbids second hop!).
    pub is_routed: bool,
    /// Provenance source ID `route:<principal>:<serverId>:<producer>` when `is_routed == true`.
    pub routed_source_id: Option<&'a str>,
    /// `true` when authenticated via host password only.
    pub is_password_only: bool,
    /// `true` when authenticated via unprotected relay open mode.
    pub is_unprotected_relay: bool,
    /// Physical transport kind (`Direct` or `Relay`) of the parent session.
    pub transport_kind: crate::access::AccessTransport,
    /// Lazily-created server-side [`HostLinkEndpoint`] owned by this physical session.
    pub link_endpoint: &'a mut Option<Arc<HostLinkEndpoint>>,
    /// Transport timing config inherited by virtual routed channels.
    pub timing: ServerTimingConfig,
    /// Listener shutdown token inherited by virtual routed channels.
    pub shutdown: &'a CancellationToken,
}

/// Outbound **Hub** WS session handler wired into [`HubRelationshipController`].
pub struct DaemonHubSessionHandler {
    state: Weak<SharedDaemonState>,
    executions: Arc<HubExecutionRegistry>,
    observer_started: Mutex<bool>,
}

impl DaemonHubSessionHandler {
    /// Creates a new handler backed by `state` (held as `Weak` to avoid reference cycles).
    pub fn new(state: Arc<SharedDaemonState>, executions: Arc<HubExecutionRegistry>) -> Self {
        Self {
            state: Arc::downgrade(&state),
            executions,
            observer_started: Mutex::new(false),
        }
    }

    fn ensure_event_forwarder(&self, state: &Arc<SharedDaemonState>) {
        let mut started = self
            .observer_started
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if *started {
            return;
        }
        *started = true;
        drop(started);

        let mut rx = state.agents.subscribe();
        let hub = Arc::clone(&state.hub);
        let executions = Arc::clone(&self.executions);
        let shutdown = state.daemon_shutdown.clone();
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    biased;
                    _ = shutdown.cancelled() => break,
                    evt = rx.recv() => {
                        match evt {
                            Ok(AgentManagerEvent::AgentUpdated { agent }) => {
                                if let Some(exec_id) = executions.execution_for_agent(&agent.id) {
                                    let out = HostsHubOutbound::HubExecutionAgentUpdate {
                                        payload: json!({
                                            "executionId": exec_id,
                                            "agentId": agent.id,
                                            "agent": agent,
                                        }),
                                    };
                                    if let Ok(text) = serde_json::to_string(&out) {
                                        let _ = hub.send_to_hub(text);
                                    }
                                }
                            }
                            Ok(AgentManagerEvent::AgentStream { agent_id, payload }) => {
                                if let Some(exec_id) = executions.execution_for_agent(&agent_id) {
                                    let out = HostsHubOutbound::HubExecutionAgentStream {
                                        payload: json!({
                                            "executionId": exec_id,
                                            "agentId": agent_id,
                                            "event": payload,
                                        }),
                                    };
                                    if let Ok(text) = serde_json::to_string(&out) {
                                        let _ = hub.send_to_hub(text);
                                    }
                                }
                            }
                            Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => {}
                            Err(broadcast::error::RecvError::Closed) => break,
                        }
                    }
                }
            }
        });
    }
}

impl HubSessionHandler for DaemonHubSessionHandler {
    fn handle_message<'a>(
        &'a self,
        _daemon_id: &'a str,
        effective_permissions: Vec<DaemonPermission>,
        raw_json: String,
        tx: mpsc::UnboundedSender<String>,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            let Some(state) = self.state.upgrade() else {
                return;
            };
            self.ensure_event_forwarder(&state);
            let Ok(value) = serde_json::from_str::<Value>(&raw_json) else {
                return;
            };
            let Some(msg_type) = value.get("type").and_then(Value::as_str).map(str::to_owned)
            else {
                return;
            };
            let msg_type = msg_type.as_str();
            let request_id = value
                .get("requestId")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();

            // Hard security boundary: Hub session is NEVER allowed to mutate its own relationship,
            // permissions, or daemon access policy.
            if msg_type.starts_with("hub.management.") || msg_type.starts_with("access.") {
                let _ = tx.send(rpc_error_json(
                    &request_id,
                    Some(msg_type),
                    "permission_denied",
                    "Hub session cannot manage its own relationship or permissions",
                ));
                return;
            }

            let has_hub_execute = effective_permissions.contains(&DaemonPermission::HubExecute);

            match msg_type {
                "hub.execution.agent.create.request" => {
                    if !has_hub_execute {
                        let _ = tx.send(rpc_error_json(
                            &request_id,
                            Some(msg_type),
                            "permission_denied",
                            "Hub session requires explicit 'hub.execute' permission",
                        ));
                        return;
                    }
                    let Ok(req) =
                        serde_json::from_value::<HubExecutionAgentCreateRequest>(value.clone())
                    else {
                        let _ = tx.send(rpc_error_json(
                            &request_id,
                            Some(msg_type),
                            "invalid_request",
                            "Malformed hub.execution.agent.create.request payload",
                        ));
                        return;
                    };
                    let idempotency_key = value
                        .get("idempotencyKey")
                        .and_then(Value::as_str)
                        .map(str::to_owned);
                    let message_id = value
                        .get("messageId")
                        .and_then(Value::as_str)
                        .map(str::to_owned);
                    let resp = execute_hub_agent_create(
                        &state,
                        &self.executions,
                        req,
                        idempotency_key.as_deref(),
                        message_id.as_deref(),
                    )
                    .await;
                    if let Ok(text) = serde_json::to_string(&resp) {
                        let _ = tx.send(text);
                    }
                }
                "hub.execution.agent.validate.request" => {
                    if !has_hub_execute {
                        let _ = tx.send(rpc_error_json(
                            &request_id,
                            Some(msg_type),
                            "permission_denied",
                            "Hub session requires explicit 'hub.execute' permission",
                        ));
                        return;
                    }
                    let Ok(req) = serde_json::from_value::<HubExecutionAgentValidateRequest>(value)
                    else {
                        let _ = tx.send(rpc_error_json(
                            &request_id,
                            Some(msg_type),
                            "invalid_request",
                            "Malformed hub.execution.agent.validate.request payload",
                        ));
                        return;
                    };
                    let resp = execute_hub_agent_validate(&state, req);
                    if let Ok(text) = serde_json::to_string(&resp) {
                        let _ = tx.send(text);
                    }
                }
                "hub.execution.control.request" => {
                    if !has_hub_execute {
                        let _ = tx.send(rpc_error_json(
                            &request_id,
                            Some(msg_type),
                            "permission_denied",
                            "Hub session requires explicit 'hub.execute' permission",
                        ));
                        return;
                    }
                    let Ok(req) = serde_json::from_value::<HubExecutionControlRequest>(value)
                    else {
                        let _ = tx.send(rpc_error_json(
                            &request_id,
                            Some(msg_type),
                            "invalid_request",
                            "Malformed hub.execution.control.request payload",
                        ));
                        return;
                    };
                    let resp = execute_hub_control(&state, &self.executions, req).await;
                    if let Ok(text) = serde_json::to_string(&resp) {
                        let _ = tx.send(text);
                    }
                }
                _ => {
                    let _ = tx.send(rpc_error_json(
                        &request_id,
                        Some(msg_type),
                        "unsupported_operation",
                        "Unsupported Hub session operation",
                    ));
                }
            }
        })
    }
}

/// Dispatches `HostsHubInbound` messages arriving on a daemon WebSocket session.
///
/// Handles all `hub.management.daemon.*`, `hub.execution.*`, and `hosts.*` Connected-host RPCs.
pub async fn handle_hosts_hub_message(
    msg: HostsHubInbound,
    caller: &AccessCallerContext,
    authz: &SessionAuthorization,
    hosts_ctx: &mut HostsRpcContext<'_>,
    state: &Arc<SharedDaemonState>,
    sender: &OutboundSender,
) {
    let wire_tag = msg.wire_type();
    let is_hub_caller = caller.is_hub_session || is_hub_principal(&caller.account_id);

    match msg {
        HostsHubInbound::HubManagementDaemonConnectRequest(req) => {
            if is_hub_caller {
                send_rpc_error_pub(
                    sender,
                    &req.request_id,
                    Some(wire_tag),
                    "permission_denied",
                    "Hub session cannot manage its own relationship or permissions",
                );
                return;
            }
            let caller_perms = authz.list_permissions();
            state.attach_hub_session_handler();
            match state
                .hub
                .connect(&req.hub_url, &req.token, &req.permissions, &caller_perms)
                .await
            {
                Ok(status) => {
                    send_session_json_pub(
                        sender,
                        &HostsHubOutbound::HubManagementDaemonConnectResponse {
                            payload: json!({
                                "requestId": req.request_id,
                                "status": status,
                            }),
                        },
                    );
                }
                Err(err) => {
                    send_rpc_error_pub(
                        sender,
                        &req.request_id,
                        Some(wire_tag),
                        err.code(),
                        &err.to_string(),
                    );
                }
            }
        }
        HostsHubInbound::HubManagementDaemonGetStatusRequest(req) => {
            if is_hub_caller {
                send_rpc_error_pub(
                    sender,
                    &req.request_id,
                    Some(wire_tag),
                    "permission_denied",
                    "Hub session cannot query its own management status",
                );
                return;
            }
            let status = state.hub.status();
            send_session_json_pub(
                sender,
                &HostsHubOutbound::HubManagementDaemonGetStatusResponse {
                    payload: json!({
                        "requestId": req.request_id,
                        "status": status,
                    }),
                },
            );
        }
        HostsHubInbound::HubManagementDaemonDisconnectRequest(req) => {
            if is_hub_caller {
                send_rpc_error_pub(
                    sender,
                    &req.request_id,
                    Some(wire_tag),
                    "permission_denied",
                    "Hub session cannot disconnect its own relationship",
                );
                return;
            }
            match state.hub.disconnect(req.force.unwrap_or(false)).await {
                Ok((status, warning)) => {
                    let mut payload = json!({
                        "requestId": req.request_id,
                        "status": status,
                    });
                    if let Some(w) = warning
                        && let Some(obj) = payload.as_object_mut()
                    {
                        obj.insert("warning".to_owned(), json!(w));
                    }
                    send_session_json_pub(
                        sender,
                        &HostsHubOutbound::HubManagementDaemonDisconnectResponse { payload },
                    );
                }
                Err(err) => {
                    send_rpc_error_pub(
                        sender,
                        &req.request_id,
                        Some(wire_tag),
                        err.code(),
                        &err.to_string(),
                    );
                }
            }
        }
        HostsHubInbound::HubManagementDaemonPermissionsUpdateRequest(req) => {
            if is_hub_caller {
                send_rpc_error_pub(
                    sender,
                    &req.request_id,
                    Some(wire_tag),
                    "permission_denied",
                    "Hub session cannot modify its own permissions",
                );
                return;
            }
            let caller_perms = authz.list_permissions();
            match state
                .hub
                .update_permissions(&req.grant, &req.revoke, &caller_perms)
                .await
            {
                Ok(status) => {
                    send_session_json_pub(
                        sender,
                        &HostsHubOutbound::HubManagementDaemonPermissionsUpdateResponse {
                            payload: json!({
                                "requestId": req.request_id,
                                "status": status,
                            }),
                        },
                    );
                }
                Err(err) => {
                    send_rpc_error_pub(
                        sender,
                        &req.request_id,
                        Some(wire_tag),
                        err.code(),
                        &err.to_string(),
                    );
                }
            }
        }
        HostsHubInbound::HubExecutionAgentCreateRequest(req) => {
            let resp =
                execute_hub_agent_create(state, &state.hub_executions, req, None, None).await;
            send_session_json_pub(sender, &resp);
        }
        HostsHubInbound::HubExecutionAgentValidateRequest(req) => {
            let resp = execute_hub_agent_validate(state, req);
            send_session_json_pub(sender, &resp);
        }
        HostsHubInbound::HubExecutionControlRequest(req) => {
            let resp = execute_hub_control(state, &state.hub_executions, req).await;
            send_session_json_pub(sender, &resp);
        }
        HostsHubInbound::HostsListRequest(req) => {
            let directory = state.connected_hosts.list();
            let subscription_id = if req.observe == Some(true) {
                let sub_id = format!("hsub_{}", Uuid::new_v4().simple());
                state.connected_hosts.add_observer(
                    hosts_ctx.source_id,
                    sub_id.clone(),
                    sender.clone(),
                );
                Some(sub_id)
            } else {
                None
            };
            let mut payload = json!({
                "requestId": req.request_id,
                "directory": directory,
            });
            if let Some(sub_id) = subscription_id
                && let Some(obj) = payload.as_object_mut()
            {
                obj.insert("subscriptionId".to_owned(), json!(sub_id));
            }
            send_session_json_pub(sender, &HostsHubOutbound::HostsListResponse { payload });
        }
        HostsHubInbound::HostsAddRequest(req) => {
            let input: HostAddInput = match serde_json::from_value(req.input) {
                Ok(i) => i,
                Err(err) => {
                    send_rpc_error_pub(
                        sender,
                        &req.request_id,
                        Some(wire_tag),
                        "invalid_connection",
                        &err.to_string(),
                    );
                    return;
                }
            };
            let manage_sources = authz
                .allows_permission_for(DaemonPermission::AccessManage, &ResourceTarget::Global);
            let actor = actor_for_caller(caller, hosts_ctx.routed_source_id, manage_sources);
            match state.connected_hosts.add(input, &actor) {
                Ok(host) => send_session_json_pub(
                    sender,
                    &HostsHubOutbound::HostsAddResponse {
                        payload: json!({
                            "requestId": req.request_id,
                            "host": host,
                        }),
                    },
                ),
                Err(err) => send_rpc_error_pub(
                    sender,
                    &req.request_id,
                    Some(wire_tag),
                    &err.code,
                    &err.message,
                ),
            }
        }
        HostsHubInbound::HostsUpdateRequest(req) => {
            let patch: HostUpdatePatch = match serde_json::from_value(req.patch) {
                Ok(p) => p,
                Err(err) => {
                    send_rpc_error_pub(
                        sender,
                        &req.request_id,
                        Some(wire_tag),
                        "invalid_connection",
                        &err.to_string(),
                    );
                    return;
                }
            };
            let manage_sources = authz
                .allows_permission_for(DaemonPermission::AccessManage, &ResourceTarget::Global);
            let actor = actor_for_caller(caller, hosts_ctx.routed_source_id, manage_sources);
            match state
                .connected_hosts
                .update(&req.registration_id, patch, &actor)
            {
                Ok(host) => send_session_json_pub(
                    sender,
                    &HostsHubOutbound::HostsUpdateResponse {
                        payload: json!({
                            "requestId": req.request_id,
                            "host": host,
                        }),
                    },
                ),
                Err(err) => send_rpc_error_pub(
                    sender,
                    &req.request_id,
                    Some(wire_tag),
                    &err.code,
                    &err.message,
                ),
            }
        }
        HostsHubInbound::HostsRemoveRequest(req) => {
            let manage_sources = authz
                .allows_permission_for(DaemonPermission::AccessManage, &ResourceTarget::Global);
            let actor = actor_for_caller(caller, hosts_ctx.routed_source_id, manage_sources);
            match state.connected_hosts.remove(&req.registration_id, &actor) {
                Ok(()) => send_session_json_pub(
                    sender,
                    &HostsHubOutbound::HostsRemoveResponse {
                        payload: json!({
                            "requestId": req.request_id,
                        }),
                    },
                ),
                Err(err) => send_rpc_error_pub(
                    sender,
                    &req.request_id,
                    Some(wire_tag),
                    &err.code,
                    &err.message,
                ),
            }
        }
        HostsHubInbound::HostsLinkOpenRequest(req) => {
            // Hard forbid second hop!
            if hosts_ctx.is_routed {
                send_rpc_error_pub(
                    sender,
                    &req.request_id,
                    Some(wire_tag),
                    "unsupported_capability",
                    "Connected hosts support one hop",
                );
                return;
            }
            let endpoint = hosts_ctx.link_endpoint.get_or_insert_with(|| {
                Arc::new(HostLinkEndpoint::new(
                    hosts_ctx.source_id,
                    caller,
                    authz.list_permissions(),
                    hosts_ctx.transport_kind,
                    false,
                    caller.account_id.clone(),
                    sender.clone(),
                    state.connected_hosts.config(),
                ))
            });
            match endpoint.open_channel(&req, state, hosts_ctx.timing, hosts_ctx.shutdown.clone()) {
                Ok((route_id, flow_control)) => {
                    let payload = HostsLinkOpenResponsePayload {
                        request_id: req.request_id,
                        route_id,
                        flow_control: if flow_control { Some(true) } else { None },
                    };
                    send_session_json_pub(
                        sender,
                        &HostsHubOutbound::HostsLinkOpenResponse {
                            payload: serde_json::to_value(payload).unwrap_or(Value::Null),
                        },
                    );
                }
                Err(err) => send_rpc_error_pub(
                    sender,
                    &req.request_id,
                    Some(wire_tag),
                    &err.code,
                    &err.message,
                ),
            }
        }
        HostsHubInbound::HostsLinkAckRequest(req) => {
            if let Some(ep) = hosts_ctx.link_endpoint.as_ref() {
                ep.acknowledge(&req);
            }
        }
        HostsHubInbound::HostsRouteOpenRequest(req) => {
            // Hard forbid second hop!
            if hosts_ctx.is_routed {
                send_rpc_error_pub(
                    sender,
                    &req.request_id,
                    Some(wire_tag),
                    "unsupported_capability",
                    "Connected hosts support one hop. Connect to the managing daemon to select a host.",
                );
                return;
            }
            match state
                .connected_hosts
                .open_route(
                    req.clone(),
                    hosts_ctx.source_id,
                    caller,
                    hosts_ctx.is_password_only,
                    hosts_ctx.is_unprotected_relay,
                    authz.list_permissions(),
                    sender.clone(),
                )
                .await
            {
                Ok(route_id) => send_session_json_pub(
                    sender,
                    &HostsHubOutbound::HostsRouteOpenResponse {
                        payload: json!({
                            "requestId": req.request_id,
                            "routeId": route_id,
                        }),
                    },
                ),
                Err(err) => send_rpc_error_pub(
                    sender,
                    &req.request_id,
                    Some(wire_tag),
                    &err.code,
                    &err.message,
                ),
            }
        }
        HostsHubInbound::HostsRouteFrameRequest(req) => {
            if hosts_ctx.is_routed {
                send_rpc_error_pub(
                    sender,
                    "",
                    Some(wire_tag),
                    "unsupported_capability",
                    "Connected hosts support one hop",
                );
                return;
            }
            if req.binary {
                send_rpc_error_pub(
                    sender,
                    "",
                    Some(wire_tag),
                    "invalid_message",
                    "Binary route frames must use 0x30 host-route opcode, not JSON envelope",
                );
                return;
            }
            if let Some(ep) = hosts_ctx.link_endpoint.as_ref()
                && ep.feed_text(&req.route_id, &req.data)
            {
                return;
            }
            if let Err(err) = state
                .connected_hosts
                .forward_caller_text(hosts_ctx.source_id, &req)
            {
                send_rpc_error_pub(sender, "", Some(wire_tag), &err.code, &err.message);
            }
        }
        HostsHubInbound::HostsRouteCloseRequest(req) => {
            if let Some(ep) = hosts_ctx.link_endpoint.as_ref()
                && ep.close_matching(&req)
            {
                return;
            }
            let _ = state
                .connected_hosts
                .close_caller_route_request(hosts_ctx.source_id, &req);
        }
    }
}

/// Executes a **Hub** agent creation request backed by `CreationReceiptStore` and
/// `MessageReceiptStore`.
///
/// Only SHA-256 request fingerprints and sanitized IDs are stored in receipts — never raw prompts
/// or secrets. In-flight receipts interrupted by restart return `agent_request_outcome_unknown`.
pub async fn execute_hub_agent_create(
    state: &Arc<SharedDaemonState>,
    executions: &Arc<HubExecutionRegistry>,
    req: HubExecutionAgentCreateRequest,
    explicit_idempotency_key: Option<&str>,
    explicit_message_id: Option<&str>,
) -> HostsHubOutbound {
    if req.execution_id.trim().is_empty() {
        return create_failed_response(
            &req.request_id,
            &req.execution_id,
            "create_failed",
            "Hub agent executionId cannot be blank",
        );
    }
    if req.prompt.trim().is_empty() {
        return create_failed_response(
            &req.request_id,
            &req.execution_id,
            "create_failed",
            "Hub agent prompt cannot be blank",
        );
    }
    if req.cwd.trim().is_empty() || !Path::new(&req.cwd).is_absolute() {
        return create_failed_response(
            &req.request_id,
            &req.execution_id,
            "create_failed",
            "Hub agent cwd must be an absolute path",
        );
    }

    let idempotency_key = explicit_idempotency_key
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(&req.execution_id);
    let message_id = explicit_message_id
        .filter(|s| !s.trim().is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| format!("hub-exec:{}:init", req.execution_id));

    let fingerprint_payload = json!({
        "executionId": req.execution_id,
        "provider": req.provider,
        "cwd": req.cwd,
        "prompt": req.prompt,
        "model": req.model,
        "modeId": req.mode_id,
        "thinkingOptionId": req.thinking_option_id,
        "providerOptions": req.provider_options,
    });
    let candidate_agent_id = format!("agt_{}", Uuid::new_v4().simple());
    let now_ms = Utc::now().timestamp_millis();

    let admission = match state.creation_receipts.begin_or_lookup(
        CreationKind::Agent,
        idempotency_key,
        &fingerprint_payload,
        &candidate_agent_id,
        &[req.execution_id.as_str()],
        now_ms,
    ) {
        Ok(adm) => adm,
        Err(ReceiptError::OutcomeUnknown) => {
            return create_failed_response(
                &req.request_id,
                &req.execution_id,
                CODE_AGENT_REQUEST_OUTCOME_UNKNOWN,
                "Previous agent creation outcome is unknown; verify state before retrying",
            );
        }
        Err(err) => {
            return create_failed_response(
                &req.request_id,
                &req.execution_id,
                err.code(),
                &err.to_string(),
            );
        }
    };

    // Idempotent replay of an already settled creation receipt.
    if !admission.is_new() {
        return match admission.snapshot.phase {
            CreationPhase::Completed => {
                let agent_id = admission.snapshot.resource_id.clone();
                if let Some(ref aid) = agent_id {
                    executions.bind(&req.execution_id, aid);
                }
                let agent_val = agent_id
                    .as_deref()
                    .and_then(|aid| state.agents.get_agent(aid).ok().flatten())
                    .and_then(|r| serde_json::to_value(r).ok());
                HostsHubOutbound::HubExecutionAgentCreateResponse {
                    payload: json!({
                        "requestId": req.request_id,
                        "executionId": req.execution_id,
                        "agentId": agent_id,
                        "agent": agent_val,
                        "success": true,
                        "error": Value::Null,
                    }),
                }
            }
            CreationPhase::Failed => create_failed_response(
                &req.request_id,
                &req.execution_id,
                admission
                    .snapshot
                    .error_code
                    .as_deref()
                    .unwrap_or("create_failed"),
                admission
                    .snapshot
                    .error_message
                    .as_deref()
                    .unwrap_or("Agent creation failed"),
            ),
            CreationPhase::Pending => create_failed_response(
                &req.request_id,
                &req.execution_id,
                CODE_AGENT_REQUEST_OUTCOME_UNKNOWN,
                "Previous agent creation outcome is unknown; verify state before retrying",
            ),
        };
    }

    let mut provider_options = BTreeMap::new();
    if let Some(Value::Object(map)) = req.provider_options {
        for (k, v) in map {
            provider_options.insert(k, v);
        }
    }

    let created = match state
        .agents
        .create_agent(CreateAgentInput {
            id: Some(candidate_agent_id.clone()),
            provider: req.provider.clone(),
            cwd: req.cwd.clone(),
            workspace_id: req.workspace_id.clone(),
            title: None,
            model: req.model.clone(),
            mode: req.mode_id.clone(),
            thinking: req.thinking_option_id.clone(),
            provider_options,
            tool_policy: ToolPolicy::default(),
            background: false,
            internal: false,
            parent_agent_id: None,
        })
        .await
    {
        Ok(rec) => rec,
        Err(err) => {
            let _ = state.creation_receipts.complete(
                &admission.identity,
                CreationSnapshot {
                    kind: CreationKind::Agent,
                    phase: CreationPhase::Failed,
                    resource_id: None,
                    error_code: Some(err.code().to_owned()),
                    error_message: Some(err.to_string()),
                },
                Utc::now().timestamp_millis(),
            );
            return create_failed_response(
                &req.request_id,
                &req.execution_id,
                err.code(),
                &err.to_string(),
            );
        }
    };

    executions.bind(&req.execution_id, &created.id);

    // Admit initial message delivery through MessageReceiptStore (SHA-256 fingerprint only).
    let msg_fp_payload = json!({
        "agentId": created.id,
        "messageId": message_id,
        "prompt": req.prompt,
    });
    match state
        .message_receipts
        .begin_send(&created.id, &message_id, &msg_fp_payload, now_ms)
    {
        Ok(SendAdmission::Proceed { fingerprint }) => {
            let send_res = state
                .agents
                .send_message(
                    &created.id,
                    AgentPromptInput {
                        text: req.prompt.clone(),
                        client_message_id: Some(message_id.clone()),
                        attachments: Vec::new(),
                        source_agent_id: None,
                        author: None,
                    },
                    None,
                )
                .await;
            if let Err(err) = send_res {
                let _ = state
                    .message_receipts
                    .abort_before_dispatch(&created.id, &message_id);
                let _ = state.creation_receipts.complete(
                    &admission.identity,
                    CreationSnapshot {
                        kind: CreationKind::Agent,
                        phase: CreationPhase::Failed,
                        resource_id: Some(created.id.clone()),
                        error_code: Some(err.code().to_owned()),
                        error_message: Some(err.to_string()),
                    },
                    Utc::now().timestamp_millis(),
                );
                return create_failed_response(
                    &req.request_id,
                    &req.execution_id,
                    err.code(),
                    &err.to_string(),
                );
            }
            let _ = state.message_receipts.complete(
                &created.id,
                &message_id,
                &fingerprint,
                Utc::now().timestamp_millis(),
            );
        }
        Ok(SendAdmission::AlreadyDelivered) => {}
        Err(err) => {
            let _ = state.creation_receipts.complete(
                &admission.identity,
                CreationSnapshot {
                    kind: CreationKind::Agent,
                    phase: CreationPhase::Failed,
                    resource_id: Some(created.id.clone()),
                    error_code: Some(err.code().to_owned()),
                    error_message: Some(err.to_string()),
                },
                Utc::now().timestamp_millis(),
            );
            return create_failed_response(
                &req.request_id,
                &req.execution_id,
                err.code(),
                &err.to_string(),
            );
        }
    }

    let _ = state.creation_receipts.complete(
        &admission.identity,
        CreationSnapshot {
            kind: CreationKind::Agent,
            phase: CreationPhase::Completed,
            resource_id: Some(created.id.clone()),
            error_code: None,
            error_message: None,
        },
        Utc::now().timestamp_millis(),
    );

    let agent_val = serde_json::to_value(&created).unwrap_or(Value::Null);
    HostsHubOutbound::HubExecutionAgentCreateResponse {
        payload: json!({
            "requestId": req.request_id,
            "executionId": req.execution_id,
            "agentId": created.id,
            "agent": agent_val,
            "success": true,
            "error": Value::Null,
        }),
    }
}

/// Validates a **Hub** execution agent configuration request.
pub fn execute_hub_agent_validate(
    state: &Arc<SharedDaemonState>,
    req: HubExecutionAgentValidateRequest,
) -> HostsHubOutbound {
    let mut issues: Vec<HubExecutionAgentValidationIssue> = Vec::new();
    if req.provider.trim().is_empty() {
        issues.push(HubExecutionAgentValidationIssue {
            path: vec![json!("provider")],
            message: "provider must not be blank".to_owned(),
        });
    } else if state
        .agents
        .snapshots()
        .get_provider(&req.provider)
        .is_none()
    {
        issues.push(HubExecutionAgentValidationIssue {
            path: vec![json!("provider")],
            message: format!("unknown provider '{}'", req.provider),
        });
    }
    if let Some(ref cwd) = req.cwd {
        if cwd.trim().is_empty() || !Path::new(cwd).is_absolute() {
            issues.push(HubExecutionAgentValidationIssue {
                path: vec![json!("cwd")],
                message: "cwd must be an absolute path".to_owned(),
            });
        } else if !Path::new(cwd).is_dir() {
            issues.push(HubExecutionAgentValidationIssue {
                path: vec![json!("cwd")],
                message: "cwd directory does not exist".to_owned(),
            });
        }
    }
    let valid = issues.is_empty();
    HostsHubOutbound::HubExecutionAgentValidateResponse {
        payload: json!({
            "requestId": req.request_id,
            "valid": valid,
            "issues": issues,
            "error": Value::Null,
        }),
    }
}

/// Executes a **Hub** execution control action (`interrupt` or `archive`).
pub async fn execute_hub_control(
    state: &Arc<SharedDaemonState>,
    executions: &Arc<HubExecutionRegistry>,
    req: HubExecutionControlRequest,
) -> HostsHubOutbound {
    let parsed_action = serde_json::from_value::<HubExecutionControlAction>(req.action.clone());
    let action = match parsed_action {
        Ok(a) => a,
        Err(_) => {
            return HostsHubOutbound::HubExecutionControlResponse {
                payload: json!({
                    "requestId": req.request_id,
                    "executionId": req.execution_id,
                    "action": req.action,
                    "success": false,
                    "error": "Unsupported hub execution control action",
                }),
            };
        }
    };

    let Some(agent_id) = executions.agent_for_execution(&req.execution_id) else {
        return HostsHubOutbound::HubExecutionControlResponse {
            payload: json!({
                "requestId": req.request_id,
                "executionId": req.execution_id,
                "action": action,
                "success": false,
                "error": format!("Execution '{}' not found", req.execution_id),
            }),
        };
    };

    let res = match action {
        HubExecutionControlAction::Interrupt => {
            state.agents.interrupt_agent(&agent_id).await.map(|_| ())
        }
        HubExecutionControlAction::Archive => {
            state.agents.archive_agent(&agent_id).await.map(|_| ())
        }
    };
    let (success, error) = match res {
        Ok(()) => (true, Value::Null),
        Err(err) => (false, json!(err.to_string())),
    };
    HostsHubOutbound::HubExecutionControlResponse {
        payload: json!({
            "requestId": req.request_id,
            "executionId": req.execution_id,
            "action": action,
            "success": success,
            "error": error,
        }),
    }
}

fn create_failed_response(
    request_id: &str,
    execution_id: &str,
    code: &str,
    message: &str,
) -> HostsHubOutbound {
    let err = HubExecutionAgentCreateError::CreateFailed {
        message: if code == CODE_AGENT_REQUEST_OUTCOME_UNKNOWN {
            format!("{CODE_AGENT_REQUEST_OUTCOME_UNKNOWN}: {message}")
        } else {
            message.to_owned()
        },
    };
    HostsHubOutbound::HubExecutionAgentCreateResponse {
        payload: json!({
            "requestId": request_id,
            "executionId": execution_id,
            "agentId": Value::Null,
            "agent": Value::Null,
            "success": false,
            "error": err,
            "errorCode": code,
        }),
    }
}

fn rpc_error_json(
    request_id: &str,
    request_type: Option<&str>,
    code: &str,
    message: &str,
) -> String {
    json!({
        "type": "error",
        "payload": {
            "requestId": request_id,
            "requestType": request_type,
            "code": code,
            "message": message,
        }
    })
    .to_string()
}

/// Checks and dispatches `lyrel.triggers.*` extension tags before standard protocol decoding.
///
/// Reuses `lyrel-workflows` static validation via [`validate_project_triggers`] and enforces
/// [`is_forbidden_trigger_project_root`] before inspecting the filesystem.
pub fn try_handle_lyrel_triggers_extension(
    raw_json: &Value,
    authz: &SessionAuthorization,
    state: &Arc<SharedDaemonState>,
    sender: &OutboundSender,
) -> bool {
    let Some(tag) = raw_json.get("type").and_then(Value::as_str) else {
        return false;
    };
    if !tag.starts_with("lyrel.triggers.") {
        return false;
    }
    let request_id = raw_json
        .get("requestId")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    if let Err(err) = validate_lyrel_extension_tag(tag) {
        send_rpc_error_pub(sender, &request_id, Some(tag), "invalid_message", err);
        return true;
    }
    let allowed = authz
        .allows_permission_for(DaemonPermission::WorkspaceRead, &ResourceTarget::Global)
        || authz.allows_permission_for(DaemonPermission::AutomationManage, &ResourceTarget::Global);
    if !allowed {
        send_rpc_error_pub(
            sender,
            &request_id,
            Some(tag),
            "permission_denied",
            "workspace.read or automation.manage permission is required to validate triggers",
        );
        return true;
    }

    match tag {
        "lyrel.triggers.validate.request" => {
            let Some(project_root) = raw_json
                .get("projectRoot")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty() && !s.bytes().any(|b| b < 0x20 || b == 0x7f))
            else {
                send_rpc_error_pub(
                    sender,
                    &request_id,
                    Some(tag),
                    "invalid_trigger_path",
                    "projectRoot must be a non-empty path without control characters",
                );
                return true;
            };
            let path = Path::new(project_root);
            let paseo_home = user_paseo_home();
            if is_forbidden_trigger_project_root(
                path,
                &state.file_guard,
                &state.lyrel_home,
                paseo_home.as_deref(),
            ) {
                send_rpc_error_pub(
                    sender,
                    &request_id,
                    Some(tag),
                    CODE_PATH_FORBIDDEN,
                    "projectRoot path is forbidden",
                );
                return true;
            }
            if !path.is_dir() {
                send_rpc_error_pub(
                    sender,
                    &request_id,
                    Some(tag),
                    "invalid_trigger_path",
                    "projectRoot must refer to an existing directory",
                );
                return true;
            }
            match validate_project_triggers(path) {
                Ok(validation) => send_session_json_pub(
                    sender,
                    &json!({
                        "type": "lyrel.triggers.validate.response",
                        "payload": {
                            "requestId": request_id,
                            "validation": validation,
                        }
                    }),
                ),
                Err(err) => {
                    send_rpc_error_pub(sender, &request_id, Some(tag), err.code(), &err.to_string())
                }
            }
        }
        _ => send_rpc_error_pub(
            sender,
            &request_id,
            Some(tag),
            "unknown_message",
            "Unknown lyrel.triggers operation",
        ),
    }
    true
}
