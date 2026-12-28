//! Plugin-backed `AccessAuthenticator` registry implementing [`SignInPluginHook`] at Step ②
//! of the daemon's 5-step connection admission state machine.
//!
//! Strictly supports allow, deny, and abstain semantics, enforces defense-in-depth rejection of
//! reserved `plugin:<id>` impersonation, never leaks host passwords or local credentials to
//! plugins, and preserves `PasswordAttemptLimiter` queue-full `1013` fast-fail precedence
//! (enforced by [`crate::access::AccessService::admit_network_hello`] before calling Step ②).

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock, Weak};
use std::time::Duration;

use lyrel_plugin_sdk::extensions::AccessAuthenticatorDescriptor;
use lyrel_plugin_sdk::protocol::{IpcControlMessage, PluginSdkError, RpcCaller};
use lyrel_protocol::envelope::{DaemonPermission, WsHelloAuth, WsHelloMessage};
use lyrel_protocol::session::plugins::PluginLogLevel;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::oneshot;

use crate::access::{
    AccessTransport, HelloRejectionSpec, SignInPluginHook, SignInPluginOutcome,
    is_reserved_plugin_principal,
};
use crate::plugins::PluginRuntimeService;
use crate::plugins::logs::redact_sensitive_text;
use crate::plugins::process::PluginProcessHandle;

/// Reserved IPC RPC method invoked on a plugin subprocess to evaluate Step ② access admission.
pub const IPC_ACCESS_AUTHENTICATE_METHOD: &str = "__lyrel.access.authenticate";

const ACCESS_IPC_TIMEOUT: Duration = Duration::from_secs(10);

/// Async backend evaluating one plugin-registered `AccessAuthenticator`.
pub trait AccessAuthenticatorBackend: Send + Sync {
    /// Returns `Allow`, `Deny`, or `None` (abstain) for the incoming network `hello`.
    fn authenticate<'a>(
        &'a self,
        authenticator_id: &'a str,
        hello: &'a WsHelloMessage,
        transport: AccessTransport,
    ) -> Pin<Box<dyn Future<Output = SignInPluginOutcome> + Send + 'a>>;
}

type PendingAccessEntry = (String, u64, oneshot::Sender<Result<Value, PluginSdkError>>);

#[derive(Default)]
struct PendingAccessCalls {
    next_id: AtomicU64,
    pending: Mutex<HashMap<String, PendingAccessEntry>>,
}

impl PendingAccessCalls {
    fn allocate(
        &self,
        plugin_id: &str,
        instance_id: u64,
    ) -> (String, oneshot::Receiver<Result<Value, PluginSdkError>>) {
        let seq = self.next_id.fetch_add(1, Ordering::Relaxed) + 1;
        let request_id = format!("acc_{seq}");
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
                    guard.remove(request_id).map(|(_, _, s)| s)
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

struct IpcAccessAuthenticatorBackend {
    handle: Arc<PluginProcessHandle>,
    pending: Arc<PendingAccessCalls>,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
enum IpcAuthDecision {
    None,
    Abstain,
    #[serde(rename_all = "camelCase")]
    Allow {
        account_id: String,
        label: String,
        #[serde(default)]
        permissions: Vec<DaemonPermission>,
    },
    #[serde(rename_all = "camelCase")]
    Deny {
        reason: String,
        #[serde(default)]
        message: Option<String>,
        #[serde(default)]
        accepts: Vec<String>,
    },
}

fn redacted_hello_auth(auth: Option<&WsHelloAuth>) -> Value {
    match auth {
        None => Value::Null,
        // Never leak plaintext host passwords or local credentials to plugins.
        Some(WsHelloAuth::Password { .. }) => json!({ "kind": "password" }),
        Some(WsHelloAuth::LocalCredential { .. }) => json!({ "kind": "local_credential" }),
        Some(WsHelloAuth::Plugin { plugin_id, payload }) => json!({
            "kind": "plugin",
            "pluginId": plugin_id,
            "payload": payload,
        }),
    }
}

impl AccessAuthenticatorBackend for IpcAccessAuthenticatorBackend {
    fn authenticate<'a>(
        &'a self,
        authenticator_id: &'a str,
        hello: &'a WsHelloMessage,
        transport: AccessTransport,
    ) -> Pin<Box<dyn Future<Output = SignInPluginOutcome> + Send + 'a>> {
        Box::pin(async move {
            // Skip unrelated plugins when the client explicitly targeted a specific pluginId.
            if let Some(WsHelloAuth::Plugin {
                plugin_id: Some(target),
                ..
            }) = &hello.auth
                && target != &self.handle.plugin_id
            {
                return SignInPluginOutcome::None;
            }

            let (request_id, rx) = self
                .pending
                .allocate(&self.handle.plugin_id, self.handle.instance_id);
            let input = json!({
                "authenticatorId": authenticator_id,
                "clientId": hello.client_id,
                "clientType": hello.client_type,
                "transport": match transport {
                    AccessTransport::Direct => "direct",
                    AccessTransport::Relay => "relay",
                },
                "auth": redacted_hello_auth(hello.auth.as_ref()),
            });
            let msg = IpcControlMessage::RpcInvokeRequest {
                request_id: request_id.clone(),
                method: IPC_ACCESS_AUTHENTICATE_METHOD.to_owned(),
                input: Some(input),
                caller: RpcCaller {
                    account_id: self.handle.service_account.clone(),
                    client_id: Some(hello.client_id.clone()),
                    is_local: false,
                },
            };
            if let Err(err) = self.handle.send_control(msg).await {
                self.pending.drop_key(&request_id);
                return SignInPluginOutcome::Deny(HelloRejectionSpec {
                    reason: "plugin_auth_error".to_owned(),
                    accepts: Vec::new(),
                    message: Some(redact_sensitive_text(&err)),
                    action: None,
                });
            }

            match tokio::time::timeout(ACCESS_IPC_TIMEOUT, rx).await {
                Ok(Ok(Ok(value))) => match serde_json::from_value::<IpcAuthDecision>(value) {
                    Ok(IpcAuthDecision::None | IpcAuthDecision::Abstain) => {
                        SignInPluginOutcome::None
                    }
                    Ok(IpcAuthDecision::Allow {
                        account_id,
                        label,
                        permissions,
                    }) => SignInPluginOutcome::Allow {
                        account_id,
                        label,
                        permissions,
                    },
                    Ok(IpcAuthDecision::Deny {
                        reason,
                        message,
                        accepts,
                    }) => SignInPluginOutcome::Deny(HelloRejectionSpec {
                        reason,
                        accepts,
                        message: message.map(|m| redact_sensitive_text(&m)),
                        action: None,
                    }),
                    Err(err) => SignInPluginOutcome::Deny(HelloRejectionSpec {
                        reason: "plugin_auth_error".to_owned(),
                        accepts: Vec::new(),
                        message: Some(format!("invalid plugin authenticator response: {err}")),
                        action: None,
                    }),
                },
                Ok(Ok(Err(err))) => SignInPluginOutcome::Deny(HelloRejectionSpec {
                    reason: "plugin_auth_error".to_owned(),
                    accepts: Vec::new(),
                    message: Some(redact_sensitive_text(&err.message)),
                    action: None,
                }),
                Ok(Err(_)) => SignInPluginOutcome::Deny(HelloRejectionSpec {
                    reason: "plugin_auth_error".to_owned(),
                    accepts: Vec::new(),
                    message: Some("plugin authenticator subprocess stopped".to_owned()),
                    action: None,
                }),
                Err(_) => {
                    self.pending.drop_key(&request_id);
                    SignInPluginOutcome::Deny(HelloRejectionSpec {
                        reason: "plugin_auth_timeout".to_owned(),
                        accepts: Vec::new(),
                        message: Some("plugin authenticator timed out".to_owned()),
                        action: None,
                    })
                }
            }
        })
    }
}

#[derive(Clone)]
struct RegisteredAuthenticator {
    id: String,
    plugin_id: String,
    instance_id: u64,
    backend: Arc<dyn AccessAuthenticatorBackend>,
}

/// Registry implementing [`SignInPluginHook`] by delegating sequentially to plugin-registered
/// `AccessAuthenticator`s in deterministic `(plugin_id, id)` order.
pub struct PluginAccessAuthenticatorRegistry {
    authenticators: Mutex<HashMap<String, RegisteredAuthenticator>>,
    pending_calls: Arc<PendingAccessCalls>,
    runtime: RwLock<Weak<PluginRuntimeService>>,
}

impl Default for PluginAccessAuthenticatorRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl PluginAccessAuthenticatorRegistry {
    /// Creates an empty registry (abstains from all connections until a plugin registers).
    pub fn new() -> Self {
        Self {
            authenticators: Mutex::new(HashMap::new()),
            pending_calls: Arc::new(PendingAccessCalls::default()),
            runtime: RwLock::new(Weak::new()),
        }
    }

    /// Binds a weak reference to the owning [`PluginRuntimeService`] for structured warnings.
    pub(crate) fn bind_runtime(&self, runtime: &Arc<PluginRuntimeService>) {
        *self.runtime.write().unwrap_or_else(|e| e.into_inner()) = Arc::downgrade(runtime);
    }

    fn log_warn(&self, plugin_id: &str, message: &str, fields: Value) {
        if let Some(rt) = self
            .runtime
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .upgrade()
        {
            rt.logs().append_entry(
                rt.lyrel_home(),
                plugin_id,
                PluginLogLevel::Warn,
                message,
                Some(fields),
            );
        }
    }

    /// Registers an authenticator backend (rejecting cross-plugin ID collisions).
    pub fn register_authenticator(
        &self,
        plugin_id: &str,
        instance_id: u64,
        descriptor: AccessAuthenticatorDescriptor,
        backend: Arc<dyn AccessAuthenticatorBackend>,
    ) -> Result<(), String> {
        let id = descriptor.id.trim().to_owned();
        if id.is_empty() {
            return Err("access authenticator id must not be empty".to_owned());
        }
        let mut guard = self
            .authenticators
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some(existing) = guard.get(&id)
            && existing.plugin_id != plugin_id
        {
            return Err(format!(
                "access authenticator '{id}' is already registered by plugin '{}'",
                existing.plugin_id
            ));
        }
        guard.insert(
            id.clone(),
            RegisteredAuthenticator {
                id,
                plugin_id: plugin_id.to_owned(),
                instance_id,
                backend,
            },
        );
        Ok(())
    }

    /// Registers all `AccessAuthenticator` descriptors declared in `PluginHello`.
    pub fn on_plugin_started(&self, plugin_id: &str, handle: Arc<PluginProcessHandle>) {
        if handle.registration.access_authenticators.is_empty() {
            return;
        }
        let descriptors = handle.registration.access_authenticators.clone();
        let backend: Arc<dyn AccessAuthenticatorBackend> =
            Arc::new(IpcAccessAuthenticatorBackend {
                handle: Arc::clone(&handle),
                pending: Arc::clone(&self.pending_calls),
            });
        for desc in descriptors {
            let desc_id = desc.id.clone();
            if let Err(err) = self.register_authenticator(
                plugin_id,
                handle.instance_id,
                desc,
                Arc::clone(&backend),
            ) {
                self.log_warn(
                    plugin_id,
                    "failed to register plugin access authenticator",
                    json!({ "authenticatorId": desc_id, "error": err }),
                );
            }
        }
    }

    /// Removes all authenticators owned by `(plugin_id, instance_id)` and cancels pending IPC calls.
    pub fn on_plugin_stopped(&self, plugin_id: &str, instance_id: u64) {
        self.pending_calls.cancel_plugin(plugin_id, instance_id);
        let mut guard = self
            .authenticators
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        guard
            .retain(|_, entry| !(entry.plugin_id == plugin_id && entry.instance_id == instance_id));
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

    /// Returns the number of currently registered access authenticators.
    pub fn len(&self) -> usize {
        self.authenticators
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .len()
    }

    /// Returns `true` when no plugin access authenticators are registered.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    fn snapshot_sorted(&self) -> Vec<RegisteredAuthenticator> {
        let guard = self
            .authenticators
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let mut list: Vec<RegisteredAuthenticator> = guard.values().cloned().collect();
        list.sort_by(|a, b| a.plugin_id.cmp(&b.plugin_id).then_with(|| a.id.cmp(&b.id)));
        list
    }
}

impl SignInPluginHook for PluginAccessAuthenticatorRegistry {
    fn authenticate(
        &self,
        hello: &WsHelloMessage,
        transport: AccessTransport,
    ) -> Pin<Box<dyn Future<Output = SignInPluginOutcome> + Send + '_>> {
        let snapshot = self.snapshot_sorted();
        let hello = hello.clone();
        Box::pin(async move {
            for entry in snapshot {
                match entry
                    .backend
                    .authenticate(&entry.id, &hello, transport)
                    .await
                {
                    SignInPluginOutcome::None => continue,
                    SignInPluginOutcome::Allow {
                        account_id,
                        label,
                        permissions,
                    } => {
                        // Defense-in-depth: never let a sign-in plugin impersonate `plugin:<id>`.
                        if is_reserved_plugin_principal(&account_id) {
                            return SignInPluginOutcome::Deny(HelloRejectionSpec {
                                reason: "reserved_identity".to_owned(),
                                accepts: Vec::new(),
                                message: Some(
                                    "Sign-in plugins may not impersonate reserved 'plugin:<id>' accounts"
                                        .to_owned(),
                                ),
                                action: None,
                            });
                        }
                        return SignInPluginOutcome::Allow {
                            account_id,
                            label,
                            permissions,
                        };
                    }
                    SignInPluginOutcome::Deny(spec) => return SignInPluginOutcome::Deny(spec),
                }
            }
            SignInPluginOutcome::None
        })
    }
}
