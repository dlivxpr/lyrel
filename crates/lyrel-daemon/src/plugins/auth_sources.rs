//! Plugin-backed **Authentication** sources and interactive login attempts.
//!
//! Backs all 7 inbound / 9 outbound `Authentication` Session RPCs, enforces cross-plugin
//! source ownership, validates interactive prompt responses without ever logging secret input
//! values, broadcasts `authentication.sources.update` and `authentication.attempt.update`, and
//! cleans up in-flight attempts on client disconnect or owning plugin exit.

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use lyrel_plugin_sdk::extensions::AuthenticationSourceDescriptor;
use lyrel_plugin_sdk::protocol::{IpcControlMessage, PluginSdkError, RpcCaller};
use lyrel_protocol::session::authentication::{
    AuthenticationAttempt, AuthenticationAttemptState, AuthenticationSource,
    AuthenticationSourceStatus, AuthenticationWireError,
};
use serde_json::{Value, json};
use thiserror::Error;
use tokio::sync::{broadcast, oneshot};

use crate::owned_subscriptions::SourceId;
use crate::plugins::logs::redact_sensitive_text;
use crate::plugins::process::PluginProcessHandle;
use crate::plugins::store::now_rfc3339;

/// Reserved IPC RPC method names used by the daemon to drive plugin `AuthenticationSource`s.
pub const IPC_AUTH_START_METHOD: &str = "__lyrel.auth.start";
/// Reserved IPC RPC method for submitting interactive prompt input.
pub const IPC_AUTH_INPUT_METHOD: &str = "__lyrel.auth.input";
/// Reserved IPC RPC method for cancelling an in-flight interactive attempt.
pub const IPC_AUTH_CANCEL_METHOD: &str = "__lyrel.auth.cancel";
/// Reserved IPC RPC method for disconnecting an authentication source.
pub const IPC_AUTH_DISCONNECT_METHOD: &str = "__lyrel.auth.disconnect";
/// Reserved IPC RPC method for revoking credentials held by an authentication source.
pub const IPC_AUTH_REVOKE_METHOD: &str = "__lyrel.auth.revoke";

const AUTH_IPC_TIMEOUT: Duration = Duration::from_secs(30);
const BROADCAST_CAPACITY: usize = 128;

/// Boxed async future returned by [`AuthenticationSourceBackend`] operations.
pub type AuthFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Structured error returned by [`PluginAuthSourceRegistry`] and backends.
#[derive(Debug, Clone, Error)]
#[error("{code}: {message}")]
pub struct AuthSourceError {
    /// Stable `snake_case` wire error code.
    pub code: String,
    /// Sanitized human-readable message (never contains submitted prompt secret values).
    pub message: String,
    /// Optional hint indicating whether retrying may succeed.
    pub retryable: Option<bool>,
}

impl AuthSourceError {
    /// Constructs a non-retryable structured error.
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: redact_sensitive_text(&message.into()),
            retryable: Some(false),
        }
    }

    /// Constructs a retryable structured error.
    pub fn retryable(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: redact_sensitive_text(&message.into()),
            retryable: Some(true),
        }
    }

    /// Converts to the wire DTO carried by `Authentication` RPC responses.
    pub fn to_wire(&self) -> AuthenticationWireError {
        AuthenticationWireError {
            code: self.code.clone(),
            message: self.message.clone(),
            retryable: self.retryable,
        }
    }
}

/// Async backend executing interactive login flows for one plugin `AuthenticationSource`.
pub trait AuthenticationSourceBackend: Send + Sync {
    /// Starts an interactive sign-in attempt for `(source_id, method_id)`.
    fn start<'a>(
        &'a self,
        source_id: &'a str,
        method_id: &'a str,
        is_local_client: bool,
    ) -> AuthFuture<'a, Result<AuthenticationAttempt, AuthSourceError>>;

    /// Submits a prompt response for an active attempt (implementations must never log `value`).
    fn input<'a>(
        &'a self,
        source_id: &'a str,
        attempt_id: &'a str,
        prompt_id: &'a str,
        value: &'a str,
    ) -> AuthFuture<'a, Result<AuthenticationAttempt, AuthSourceError>>;

    /// Cancels an active attempt.
    fn cancel<'a>(
        &'a self,
        source_id: &'a str,
        attempt_id: &'a str,
    ) -> AuthFuture<'a, Result<(), AuthSourceError>>;

    /// Disconnects the source without necessarily revoking upstream tokens.
    fn disconnect<'a>(
        &'a self,
        source_id: &'a str,
    ) -> AuthFuture<'a, Result<AuthenticationSourceStatus, AuthSourceError>>;

    /// Revokes credentials stored by the source.
    fn revoke<'a>(
        &'a self,
        source_id: &'a str,
    ) -> AuthFuture<'a, Result<AuthenticationSourceStatus, AuthSourceError>>;
}

type PendingAuthEntry = (String, u64, oneshot::Sender<Result<Value, PluginSdkError>>);
type CancelAttemptTarget = (String, String, Option<Arc<dyn AuthenticationSourceBackend>>);

/// Pending IPC RPC correlation table shared between [`PluginAuthSourceRegistry`] and its backends.
#[derive(Default)]
struct PendingAuthCalls {
    next_id: AtomicU64,
    pending: Mutex<HashMap<String, PendingAuthEntry>>,
}

impl PendingAuthCalls {
    fn allocate(
        &self,
        plugin_id: &str,
        instance_id: u64,
    ) -> (String, oneshot::Receiver<Result<Value, PluginSdkError>>) {
        let seq = self.next_id.fetch_add(1, Ordering::Relaxed) + 1;
        let request_id = format!("auth_{seq}");
        let (tx, rx) = oneshot::channel();
        self.pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(request_id.clone(), (plugin_id.to_owned(), instance_id, tx));
        (request_id, rx)
    }

    fn resolve(
        &self,
        plugin_id: &str,
        instance_id: u64,
        request_id: &str,
        result: Result<Value, PluginSdkError>,
    ) -> bool {
        let tx = {
            let mut guard = self.pending.lock().unwrap_or_else(|e| e.into_inner());
            match guard.get(request_id) {
                Some((owner, owner_inst, _))
                    if owner == plugin_id && *owner_inst == instance_id =>
                {
                    guard.remove(request_id).map(|(_, _, sender)| sender)
                }
                _ => None,
            }
        };
        if let Some(sender) = tx {
            let _ = sender.send(result);
            true
        } else {
            false
        }
    }

    fn cancel_plugin(&self, plugin_id: &str, instance_id: u64) {
        let cancelled: Vec<_> = {
            let mut guard = self.pending.lock().unwrap_or_else(|e| e.into_inner());
            let keys: Vec<String> = guard
                .iter()
                .filter(|(_, (owner, owner_inst, _))| {
                    owner == plugin_id && *owner_inst == instance_id
                })
                .map(|(k, _)| k.clone())
                .collect();
            keys.into_iter().filter_map(|k| guard.remove(&k)).collect()
        };
        for (_, _, tx) in cancelled {
            let _ = tx.send(Err(PluginSdkError::new(
                "plugin_stopped",
                "owning plugin subprocess stopped",
            )));
        }
    }

    fn drop_key(&self, request_id: &str) {
        self.pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(request_id);
    }
}

/// IPC-backed [`AuthenticationSourceBackend`] communicating with one running plugin subprocess.
struct IpcAuthSourceBackend {
    handle: Arc<PluginProcessHandle>,
    pending: Arc<PendingAuthCalls>,
}

impl IpcAuthSourceBackend {
    async fn invoke(&self, method: &str, input: Value) -> Result<Value, AuthSourceError> {
        let (request_id, rx) = self
            .pending
            .allocate(&self.handle.plugin_id, self.handle.instance_id);
        let msg = IpcControlMessage::RpcInvokeRequest {
            request_id: request_id.clone(),
            method: method.to_owned(),
            input: Some(input),
            caller: RpcCaller {
                account_id: self.handle.service_account.clone(),
                client_id: None,
                is_local: true,
            },
        };
        if let Err(err) = self.handle.send_control(msg).await {
            self.pending.drop_key(&request_id);
            return Err(AuthSourceError::retryable("plugin_ipc_closed", err));
        }
        match tokio::time::timeout(AUTH_IPC_TIMEOUT, rx).await {
            Ok(Ok(Ok(value))) => Ok(value),
            Ok(Ok(Err(err))) => Err(AuthSourceError {
                code: err.code,
                message: redact_sensitive_text(&err.message),
                retryable: err.retryable,
            }),
            Ok(Err(_)) => Err(AuthSourceError::retryable(
                "plugin_stopped",
                "owning plugin subprocess stopped",
            )),
            Err(_) => {
                self.pending.drop_key(&request_id);
                Err(AuthSourceError::retryable(
                    "auth_timeout",
                    format!("authentication source request '{method}' timed out"),
                ))
            }
        }
    }
}

impl AuthenticationSourceBackend for IpcAuthSourceBackend {
    fn start<'a>(
        &'a self,
        source_id: &'a str,
        method_id: &'a str,
        is_local_client: bool,
    ) -> AuthFuture<'a, Result<AuthenticationAttempt, AuthSourceError>> {
        Box::pin(async move {
            let val = self
                .invoke(
                    IPC_AUTH_START_METHOD,
                    json!({
                        "sourceId": source_id,
                        "methodId": method_id,
                        "isLocalClient": is_local_client,
                    }),
                )
                .await?;
            serde_json::from_value(val).map_err(|e| {
                AuthSourceError::new(
                    "invalid_plugin_response",
                    format!("invalid attempt payload: {e}"),
                )
            })
        })
    }

    fn input<'a>(
        &'a self,
        source_id: &'a str,
        attempt_id: &'a str,
        prompt_id: &'a str,
        value: &'a str,
    ) -> AuthFuture<'a, Result<AuthenticationAttempt, AuthSourceError>> {
        Box::pin(async move {
            let val = self
                .invoke(
                    IPC_AUTH_INPUT_METHOD,
                    json!({
                        "sourceId": source_id,
                        "attemptId": attempt_id,
                        "promptId": prompt_id,
                        "value": value,
                    }),
                )
                .await?;
            serde_json::from_value(val).map_err(|e| {
                AuthSourceError::new(
                    "invalid_plugin_response",
                    format!("invalid attempt payload: {e}"),
                )
            })
        })
    }

    fn cancel<'a>(
        &'a self,
        source_id: &'a str,
        attempt_id: &'a str,
    ) -> AuthFuture<'a, Result<(), AuthSourceError>> {
        Box::pin(async move {
            let _ = self
                .invoke(
                    IPC_AUTH_CANCEL_METHOD,
                    json!({
                        "sourceId": source_id,
                        "attemptId": attempt_id,
                    }),
                )
                .await?;
            Ok(())
        })
    }

    fn disconnect<'a>(
        &'a self,
        source_id: &'a str,
    ) -> AuthFuture<'a, Result<AuthenticationSourceStatus, AuthSourceError>> {
        Box::pin(async move {
            let val = self
                .invoke(IPC_AUTH_DISCONNECT_METHOD, json!({ "sourceId": source_id }))
                .await?;
            parse_status_value(val, AuthenticationSourceStatus::Disconnected)
        })
    }

    fn revoke<'a>(
        &'a self,
        source_id: &'a str,
    ) -> AuthFuture<'a, Result<AuthenticationSourceStatus, AuthSourceError>> {
        Box::pin(async move {
            let val = self
                .invoke(IPC_AUTH_REVOKE_METHOD, json!({ "sourceId": source_id }))
                .await?;
            parse_status_value(val, AuthenticationSourceStatus::Revoked)
        })
    }
}

fn parse_status_value(
    val: Value,
    default_status: AuthenticationSourceStatus,
) -> Result<AuthenticationSourceStatus, AuthSourceError> {
    if let Some(raw) = val.get("status") {
        serde_json::from_value(raw.clone()).map_err(|e| {
            AuthSourceError::new(
                "invalid_plugin_response",
                format!("invalid status payload: {e}"),
            )
        })
    } else if val.is_null() {
        Ok(default_status)
    } else {
        serde_json::from_value(val).or(Ok(default_status))
    }
}

#[derive(Clone)]
struct RegisteredAuthSource {
    plugin_id: String,
    instance_id: u64,
    source: AuthenticationSource,
    backend: Arc<dyn AuthenticationSourceBackend>,
}

#[derive(Clone)]
struct AttemptRecord {
    source_id: String,
    plugin_id: String,
    owner_client_source: Option<SourceId>,
    attempt: AuthenticationAttempt,
}

fn is_terminal_attempt_state(state: AuthenticationAttemptState) -> bool {
    matches!(
        state,
        AuthenticationAttemptState::Succeeded
            | AuthenticationAttemptState::Failed
            | AuthenticationAttemptState::Cancelled
            | AuthenticationAttemptState::Expired
    )
}

/// Central registry managing plugin-provided `AuthenticationSource`s and interactive login flows.
pub struct PluginAuthSourceRegistry {
    sources: Mutex<HashMap<String, RegisteredAuthSource>>,
    attempts: Mutex<HashMap<String, AttemptRecord>>,
    pending_calls: Arc<PendingAuthCalls>,
    sources_tx: broadcast::Sender<Vec<AuthenticationSource>>,
    attempt_tx: broadcast::Sender<AuthenticationAttempt>,
}

impl Default for PluginAuthSourceRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl PluginAuthSourceRegistry {
    /// Creates an empty registry.
    pub fn new() -> Self {
        let (sources_tx, _) = broadcast::channel(BROADCAST_CAPACITY);
        let (attempt_tx, _) = broadcast::channel(BROADCAST_CAPACITY);
        Self {
            sources: Mutex::new(HashMap::new()),
            attempts: Mutex::new(HashMap::new()),
            pending_calls: Arc::new(PendingAuthCalls::default()),
            sources_tx,
            attempt_tx,
        }
    }

    /// Registers an authentication source backed by `backend` (rejecting cross-plugin ID collisions).
    pub fn register_source(
        &self,
        plugin_id: &str,
        instance_id: u64,
        descriptor: AuthenticationSourceDescriptor,
        status: AuthenticationSourceStatus,
        backend: Arc<dyn AuthenticationSourceBackend>,
    ) -> Result<(), AuthSourceError> {
        let source_id = descriptor.id.trim().to_owned();
        if source_id.is_empty() {
            return Err(AuthSourceError::new(
                "invalid_source_id",
                "authentication source id must not be empty",
            ));
        }
        let snapshot = {
            let mut guard = self.sources.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(existing) = guard.get(&source_id)
                && existing.plugin_id != plugin_id
            {
                return Err(AuthSourceError::new(
                    "source_id_conflict",
                    format!(
                        "authentication source '{source_id}' is already registered by plugin '{}'",
                        existing.plugin_id
                    ),
                ));
            }
            guard.insert(
                source_id.clone(),
                RegisteredAuthSource {
                    plugin_id: plugin_id.to_owned(),
                    instance_id,
                    source: AuthenticationSource {
                        id: source_id,
                        plugin_id: plugin_id.to_owned(),
                        label: descriptor.label,
                        status,
                        description: descriptor.description,
                        account_label: None,
                        methods: descriptor.methods,
                        updated_at: Some(now_rfc3339()),
                    },
                    backend,
                },
            );
            sorted_source_snapshot(&guard)
        };
        let _ = self.sources_tx.send(snapshot);
        Ok(())
    }

    /// Registers every `AuthenticationSource` declared in a running plugin's `PluginHello`.
    pub fn on_plugin_started(&self, plugin_id: &str, handle: Arc<PluginProcessHandle>) {
        if handle.registration.authentication_sources.is_empty() {
            return;
        }
        let descriptors = handle.registration.authentication_sources.clone();
        let backend: Arc<dyn AuthenticationSourceBackend> = Arc::new(IpcAuthSourceBackend {
            handle: Arc::clone(&handle),
            pending: Arc::clone(&self.pending_calls),
        });
        for desc in descriptors {
            let _ = self.register_source(
                plugin_id,
                handle.instance_id,
                desc,
                AuthenticationSourceStatus::Disconnected,
                Arc::clone(&backend),
            );
        }
    }

    /// Removes sources owned by `(plugin_id, instance_id)`, cancels pending IPC calls, fails
    /// active attempts, and broadcasts updated snapshots.
    pub fn on_plugin_stopped(&self, plugin_id: &str, instance_id: u64) {
        self.pending_calls.cancel_plugin(plugin_id, instance_id);

        let (removed_ids, sources_snapshot) = {
            let mut guard = self.sources.lock().unwrap_or_else(|e| e.into_inner());
            let ids: Vec<String> = guard
                .iter()
                .filter(|(_, entry)| {
                    entry.plugin_id == plugin_id && entry.instance_id == instance_id
                })
                .map(|(id, _)| id.clone())
                .collect();
            for id in &ids {
                guard.remove(id);
            }
            let snap = (!ids.is_empty()).then(|| sorted_source_snapshot(&guard));
            (ids, snap)
        };

        if let Some(snap) = sources_snapshot {
            let _ = self.sources_tx.send(snap);
        }

        if removed_ids.is_empty() {
            return;
        }

        let failed_attempts = {
            let mut guard = self.attempts.lock().unwrap_or_else(|e| e.into_inner());
            let mut updates = Vec::new();
            let now = now_rfc3339();
            for record in guard.values_mut() {
                if record.plugin_id == plugin_id
                    && removed_ids.contains(&record.source_id)
                    && !is_terminal_attempt_state(record.attempt.state)
                {
                    record.attempt.state = AuthenticationAttemptState::Failed;
                    record.attempt.prompt = None;
                    record.attempt.error = Some("owning plugin stopped".to_owned());
                    record.attempt.updated_at = Some(now.clone());
                    updates.push(record.attempt.clone());
                }
            }
            updates
        };
        for attempt in failed_attempts {
            let _ = self.attempt_tx.send(attempt);
        }
    }

    /// Routes an `RpcInvokeResponse` from a plugin subprocess if it matches a pending auth call.
    pub fn handle_control_message(
        &self,
        plugin_id: &str,
        instance_id: u64,
        msg: &IpcControlMessage,
    ) -> bool {
        if let IpcControlMessage::RpcInvokeResponse {
            request_id,
            result,
            error,
            ..
        } = msg
        {
            let outcome = match error {
                Some(err) => Err(err.clone()),
                None => Ok(result.clone().unwrap_or(Value::Null)),
            };
            return self
                .pending_calls
                .resolve(plugin_id, instance_id, request_id, outcome);
        }
        false
    }

    /// Subscribes to live `authentication.sources.update` snapshots.
    pub fn subscribe_sources(&self) -> broadcast::Receiver<Vec<AuthenticationSource>> {
        self.sources_tx.subscribe()
    }

    /// Subscribes to live `authentication.attempt.update` snapshots.
    pub fn subscribe_attempts(&self) -> broadcast::Receiver<AuthenticationAttempt> {
        self.attempt_tx.subscribe()
    }

    /// Returns all currently registered sources ordered deterministically by `(plugin_id, id)`.
    pub fn list_sources(&self) -> Vec<AuthenticationSource> {
        let guard = self.sources.lock().unwrap_or_else(|e| e.into_inner());
        sorted_source_snapshot(&guard)
    }

    /// Looks up the latest snapshot for one interactive attempt.
    pub fn get_attempt(&self, attempt_id: &str) -> Option<AuthenticationAttempt> {
        self.attempts
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(attempt_id)
            .map(|r| r.attempt.clone())
    }

    /// Starts an interactive authentication attempt on `source_id` / `method_id`.
    pub async fn start(
        &self,
        owner_client_source: Option<SourceId>,
        source_id: &str,
        method_id: &str,
        is_local_client: bool,
    ) -> Result<AuthenticationAttempt, AuthSourceError> {
        let entry = self
            .sources
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(source_id)
            .cloned()
            .ok_or_else(|| {
                AuthSourceError::new(
                    "source_not_found",
                    format!("authentication source '{source_id}' not found"),
                )
            })?;

        let method = entry
            .source
            .methods
            .iter()
            .find(|m| m.id == method_id)
            .ok_or_else(|| {
                AuthSourceError::new(
                    "method_not_found",
                    format!(
                        "authentication method '{method_id}' not found on source '{source_id}'"
                    ),
                )
            })?;

        if method.requires_local_client == Some(true) && !is_local_client {
            return Err(AuthSourceError::new(
                "local_client_required",
                format!("authentication method '{method_id}' requires a local client"),
            ));
        }

        let mut attempt = entry
            .backend
            .start(source_id, method_id, is_local_client)
            .await?;
        attempt
            .source_id
            .get_or_insert_with(|| source_id.to_owned());
        attempt
            .method_id
            .get_or_insert_with(|| method_id.to_owned());
        attempt.updated_at.get_or_insert_with(now_rfc3339);

        {
            let mut guard = self.attempts.lock().unwrap_or_else(|e| e.into_inner());
            guard.insert(
                attempt.id.clone(),
                AttemptRecord {
                    source_id: source_id.to_owned(),
                    plugin_id: entry.plugin_id.clone(),
                    owner_client_source,
                    attempt: attempt.clone(),
                },
            );
        }

        if attempt.state == AuthenticationAttemptState::Succeeded {
            self.update_source_status(source_id, AuthenticationSourceStatus::Connected, None);
        }
        let _ = self.attempt_tx.send(attempt.clone());
        Ok(attempt)
    }

    /// Submits user input for a waiting prompt (never logs `value`).
    pub async fn input(
        &self,
        attempt_id: &str,
        prompt_id: &str,
        value: &str,
    ) -> Result<AuthenticationAttempt, AuthSourceError> {
        let (source_id, backend) = {
            let attempts = self.attempts.lock().unwrap_or_else(|e| e.into_inner());
            let record = attempts.get(attempt_id).ok_or_else(|| {
                AuthSourceError::new(
                    "attempt_not_found",
                    format!("authentication attempt '{attempt_id}' not found"),
                )
            })?;
            if record.attempt.state != AuthenticationAttemptState::Waiting {
                return Err(AuthSourceError::new(
                    "attempt_not_waiting",
                    format!("authentication attempt '{attempt_id}' is not waiting for input"),
                ));
            }
            if let Some(prompt) = &record.attempt.prompt
                && prompt.id != prompt_id
            {
                return Err(AuthSourceError::new(
                    "prompt_mismatch",
                    format!("prompt id '{prompt_id}' does not match active prompt"),
                ));
            }
            let src_id = record.source_id.clone();
            drop(attempts);

            let sources = self.sources.lock().unwrap_or_else(|e| e.into_inner());
            let entry = sources.get(&src_id).ok_or_else(|| {
                AuthSourceError::new(
                    "source_not_found",
                    format!("authentication source '{src_id}' is no longer available"),
                )
            })?;
            (src_id, Arc::clone(&entry.backend))
        };

        let mut updated = backend
            .input(&source_id, attempt_id, prompt_id, value)
            .await?;
        updated.source_id.get_or_insert_with(|| source_id.clone());
        updated.updated_at.get_or_insert_with(now_rfc3339);

        {
            let mut attempts = self.attempts.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(record) = attempts.get_mut(attempt_id) {
                if updated.method_id.is_none() {
                    updated.method_id = record.attempt.method_id.clone();
                }
                record.attempt = updated.clone();
            }
        }

        if updated.state == AuthenticationAttemptState::Succeeded {
            self.update_source_status(&source_id, AuthenticationSourceStatus::Connected, None);
        }
        let _ = self.attempt_tx.send(updated.clone());
        Ok(updated)
    }

    /// Cancels an active attempt and broadcasts `authentication.attempt.update`.
    pub async fn cancel(&self, attempt_id: &str) -> Result<bool, AuthSourceError> {
        let (source_id, backend, already_terminal) = {
            let attempts = self.attempts.lock().unwrap_or_else(|e| e.into_inner());
            let record = attempts.get(attempt_id).ok_or_else(|| {
                AuthSourceError::new(
                    "attempt_not_found",
                    format!("authentication attempt '{attempt_id}' not found"),
                )
            })?;
            if is_terminal_attempt_state(record.attempt.state) {
                return Ok(false);
            }
            let src_id = record.source_id.clone();
            drop(attempts);

            let backend = self
                .sources
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&src_id)
                .map(|e| Arc::clone(&e.backend));
            (src_id, backend, false)
        };
        let _ = already_terminal;

        if let Some(backend) = backend {
            backend.cancel(&source_id, attempt_id).await?;
        }

        let snapshot = self.mark_attempt_cancelled(attempt_id);
        if let Some(attempt) = snapshot {
            let _ = self.attempt_tx.send(attempt);
        }
        Ok(true)
    }

    /// Disconnects `source_id`, cancels its in-flight attempts, and broadcasts `sources.update`.
    pub async fn disconnect(&self, source_id: &str) -> Result<bool, AuthSourceError> {
        let backend = self
            .sources
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(source_id)
            .map(|e| Arc::clone(&e.backend))
            .ok_or_else(|| {
                AuthSourceError::new(
                    "source_not_found",
                    format!("authentication source '{source_id}' not found"),
                )
            })?;

        let status = backend.disconnect(source_id).await?;
        self.cancel_active_attempts_for_source(source_id, Some(Arc::clone(&backend)));
        self.update_source_status(source_id, status, None);
        Ok(true)
    }

    /// Revokes credentials on `source_id`, cancels its in-flight attempts, and broadcasts updates.
    pub async fn revoke(&self, source_id: &str) -> Result<bool, AuthSourceError> {
        let backend = self
            .sources
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(source_id)
            .map(|e| Arc::clone(&e.backend))
            .ok_or_else(|| {
                AuthSourceError::new(
                    "source_not_found",
                    format!("authentication source '{source_id}' not found"),
                )
            })?;

        let status = backend.revoke(source_id).await?;
        self.cancel_active_attempts_for_source(source_id, Some(Arc::clone(&backend)));
        self.update_source_status(source_id, status, None);
        Ok(true)
    }

    /// Updates a source's status and optional `account_label` and broadcasts `sources.update`.
    pub fn update_source_status(
        &self,
        source_id: &str,
        status: AuthenticationSourceStatus,
        account_label: Option<String>,
    ) {
        let snapshot = {
            let mut guard = self.sources.lock().unwrap_or_else(|e| e.into_inner());
            let Some(entry) = guard.get_mut(source_id) else {
                return;
            };
            entry.source.status = status;
            entry.source.account_label = account_label;
            entry.source.updated_at = Some(now_rfc3339());
            sorted_source_snapshot(&guard)
        };
        let _ = self.sources_tx.send(snapshot);
    }

    /// Cancels all active attempts started by a disconnected WS client (`source_id`).
    pub fn detach_source(&self, client_source_id: SourceId) {
        let to_cancel: Vec<CancelAttemptTarget> = {
            let mut attempts = self.attempts.lock().unwrap_or_else(|e| e.into_inner());
            let sources = self.sources.lock().unwrap_or_else(|e| e.into_inner());
            let mut list = Vec::new();
            let now = now_rfc3339();
            for record in attempts.values_mut() {
                if record.owner_client_source == Some(client_source_id)
                    && !is_terminal_attempt_state(record.attempt.state)
                {
                    record.attempt.state = AuthenticationAttemptState::Cancelled;
                    record.attempt.prompt = None;
                    record.attempt.message = Some("client disconnected".to_owned());
                    record.attempt.updated_at = Some(now.clone());
                    let backend = sources
                        .get(&record.source_id)
                        .map(|e| Arc::clone(&e.backend));
                    list.push((record.source_id.clone(), record.attempt.id.clone(), backend));
                }
            }
            drop(sources);
            let updates: Vec<AuthenticationAttempt> = list
                .iter()
                .filter_map(|(_, attempt_id, _)| {
                    attempts.get(attempt_id).map(|r| r.attempt.clone())
                })
                .collect();
            drop(attempts);
            for attempt in updates {
                let _ = self.attempt_tx.send(attempt);
            }
            list
        };

        for (src_id, attempt_id, backend) in to_cancel {
            if let Some(backend) = backend {
                tokio::spawn(async move {
                    let _ = backend.cancel(&src_id, &attempt_id).await;
                });
            }
        }
    }

    fn mark_attempt_cancelled(&self, attempt_id: &str) -> Option<AuthenticationAttempt> {
        let mut attempts = self.attempts.lock().unwrap_or_else(|e| e.into_inner());
        let record = attempts.get_mut(attempt_id)?;
        if is_terminal_attempt_state(record.attempt.state) {
            return None;
        }
        record.attempt.state = AuthenticationAttemptState::Cancelled;
        record.attempt.prompt = None;
        record.attempt.updated_at = Some(now_rfc3339());
        Some(record.attempt.clone())
    }

    fn cancel_active_attempts_for_source(
        &self,
        source_id: &str,
        backend: Option<Arc<dyn AuthenticationSourceBackend>>,
    ) {
        let cancelled: Vec<AuthenticationAttempt> = {
            let mut attempts = self.attempts.lock().unwrap_or_else(|e| e.into_inner());
            let now = now_rfc3339();
            let mut out = Vec::new();
            for record in attempts.values_mut() {
                if record.source_id == source_id && !is_terminal_attempt_state(record.attempt.state)
                {
                    record.attempt.state = AuthenticationAttemptState::Cancelled;
                    record.attempt.prompt = None;
                    record.attempt.updated_at = Some(now.clone());
                    out.push(record.attempt.clone());
                }
            }
            out
        };
        for attempt in cancelled {
            let _ = self.attempt_tx.send(attempt.clone());
            if let Some(backend) = &backend {
                let b = Arc::clone(backend);
                let src = source_id.to_owned();
                let id = attempt.id;
                tokio::spawn(async move {
                    let _ = b.cancel(&src, &id).await;
                });
            }
        }
    }
}

fn sorted_source_snapshot(
    sources: &HashMap<String, RegisteredAuthSource>,
) -> Vec<AuthenticationSource> {
    let mut list: Vec<AuthenticationSource> = sources.values().map(|e| e.source.clone()).collect();
    list.sort_by(|a, b| a.plugin_id.cmp(&b.plugin_id).then_with(|| a.id.cmp(&b.id)));
    list
}
