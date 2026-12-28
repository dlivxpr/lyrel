//! Read-only adapter bridging plugin-registered **Usage sources** into [`crate::usage::service::UsageService`].
//!
//! Security and isolation invariants:
//! - Strictly gated by host **Check usage** (`daemon_config.usage_enabled()`): when disabled,
//!   [`crate::usage::service::UsageService`] never queries this provider and never calls
//!   `discover` or `fetch`.
//! - Rejects source IDs colliding with protected built-in usage sources or other plugins.
//! - Redacts raw secret values and sensitive tokens from every emitted label, detail, problem,
//!   and error message.
//! - **Never** triggers any lifecycle hooks during usage discovery or fetch.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use lyrel_plugin_sdk::extensions::UsageSourceDescriptor;
use lyrel_plugin_sdk::protocol::{IpcControlMessage, PluginSdkError, RpcCaller};
use lyrel_protocol::plugin_manifest::is_protected_builtin_plugin_id;
use lyrel_protocol::session::providers_usage::{
    AvailableUsageReport, UsageLoginErrorReport, UsageProblem, UsageRefresh, UsageReport,
};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::oneshot;

use crate::plugins::logs::redact_sensitive_text;
use crate::plugins::process::PluginProcessHandle;
use crate::usage::{
    UsageAccountRef, UsageDiscoveryResult, UsageDiscoveryScope, UsageFetchContext, UsageFuture,
    UsageLoginErrorEntry, redact_secrets,
};

/// Reserved IPC RPC method invoked on a plugin subprocess to discover usage accounts.
pub const IPC_USAGE_DISCOVER_METHOD: &str = "__lyrel.usage.discover";
/// Reserved IPC RPC method invoked on a plugin subprocess to fetch one usage report.
pub const IPC_USAGE_FETCH_METHOD: &str = "__lyrel.usage.fetch";

const USAGE_IPC_TIMEOUT: Duration = Duration::from_secs(30);

/// Dynamic built-in usage source IDs protected from plugin preemption.
const PROTECTED_BUILTIN_USAGE_IDS: &[&str] = &[
    "claude",
    "codex",
    "copilot",
    "cursor",
    "grok",
    "kimi",
    "minimax",
    "omp",
    "opencode-go",
    "openrouter-host",
    "zai",
    "antigravity",
    "fx",
    "goose",
    "hermes",
    "hoplite",
    "mistral-vibe",
    "muse",
];

/// Returns `true` when `source_id` collides with a built-in usage source identifier.
pub fn is_protected_usage_source_id(source_id: &str) -> bool {
    is_protected_builtin_plugin_id(source_id)
        || PROTECTED_BUILTIN_USAGE_IDS
            .iter()
            .any(|id| id.eq_ignore_ascii_case(source_id))
}

/// Async read-only **Usage source** adapter allowing runtime plugin IDs without `'static` leaks.
pub trait DynamicUsageSource: Send + Sync {
    /// Stable source identifier unique across built-in and plugin sources.
    fn id(&self) -> &str;
    /// Human-readable display label.
    fn label(&self) -> &str;
    /// Icon identifier.
    fn icon(&self) -> &str;
    /// Whether this source is enabled by default when **Check usage** is on.
    fn default_enabled(&self) -> bool {
        false
    }
    /// Refresh policy (`Automatic` unless source forbids background polling).
    fn refresh_policy(&self) -> UsageRefresh {
        UsageRefresh::Automatic
    }
    /// Read-only account discovery (never invokes lifecycle hooks).
    fn discover<'a>(
        &'a self,
        scope: &'a UsageDiscoveryScope,
    ) -> UsageFuture<'a, UsageDiscoveryResult>;
    /// Read-only quota fetch for one discovered account (never invokes lifecycle hooks).
    fn fetch<'a>(
        &'a self,
        account: &'a UsageAccountRef,
        ctx: &'a UsageFetchContext,
    ) -> UsageFuture<'a, UsageReport>;
}

/// Provider queried by [`crate::usage::service::UsageService`] only when **Check usage** is on.
pub trait DynamicUsageSourceProvider: Send + Sync {
    /// Returns a snapshot of currently active plugin usage sources.
    fn sources(&self) -> Vec<Arc<dyn DynamicUsageSource>>;
}

type PendingUsageEntry = (String, u64, oneshot::Sender<Result<Value, PluginSdkError>>);

#[derive(Default)]
struct PendingUsageCalls {
    next_id: AtomicU64,
    pending: Mutex<HashMap<String, PendingUsageEntry>>,
}

impl PendingUsageCalls {
    fn allocate(
        &self,
        plugin_id: &str,
        instance_id: u64,
    ) -> (String, oneshot::Receiver<Result<Value, PluginSdkError>>) {
        let seq = self.next_id.fetch_add(1, Ordering::Relaxed) + 1;
        let request_id = format!("usg_{seq}");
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

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct IpcDiscoveredAccount {
    account_key: String,
    #[serde(default)]
    label: Option<String>,
    #[serde(default)]
    locator_key: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct IpcDiscoveryPayload {
    #[serde(default)]
    accounts: Vec<IpcDiscoveredAccount>,
    #[serde(default)]
    login_errors: Vec<IpcLoginError>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct IpcLoginError {
    harness: String,
    report: UsageLoginErrorReport,
}

struct IpcUsageSourceAdapter {
    descriptor: UsageSourceDescriptor,
    icon: String,
    handle: Arc<PluginProcessHandle>,
    pending: Arc<PendingUsageCalls>,
}

impl IpcUsageSourceAdapter {
    async fn invoke(&self, method: &str, input: Value) -> Result<Value, String> {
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
            return Err(redact_sensitive_text(&err));
        }
        match tokio::time::timeout(USAGE_IPC_TIMEOUT, rx).await {
            Ok(Ok(Ok(value))) => Ok(value),
            Ok(Ok(Err(err))) => Err(redact_sensitive_text(&err.message)),
            Ok(Err(_)) => Err("plugin usage source subprocess stopped".to_owned()),
            Err(_) => {
                self.pending.drop_key(&request_id);
                Err(format!("plugin usage source request '{method}' timed out"))
            }
        }
    }
}

impl DynamicUsageSource for IpcUsageSourceAdapter {
    fn id(&self) -> &str {
        &self.descriptor.id
    }

    fn label(&self) -> &str {
        &self.descriptor.label
    }

    fn icon(&self) -> &str {
        &self.icon
    }

    fn default_enabled(&self) -> bool {
        self.descriptor.default_enabled
    }

    fn discover<'a>(
        &'a self,
        scope: &'a UsageDiscoveryScope,
    ) -> UsageFuture<'a, UsageDiscoveryResult> {
        Box::pin(async move {
            let input = json!({
                "sourceId": self.descriptor.id,
                "nowMs": scope.now_ms(),
            });
            match self.invoke(IPC_USAGE_DISCOVER_METHOD, input).await {
                Ok(val) => match serde_json::from_value::<IpcDiscoveryPayload>(val) {
                    Ok(payload) => UsageDiscoveryResult {
                        accounts: payload
                            .accounts
                            .into_iter()
                            .map(|a| UsageAccountRef {
                                locator_key: a.locator_key.unwrap_or_else(|| a.account_key.clone()),
                                account_key: a.account_key,
                                label: a.label.map(|l| redact_sensitive_text(&l)),
                                credentials: Default::default(),
                            })
                            .collect(),
                        login_errors: payload
                            .login_errors
                            .into_iter()
                            .map(|e| UsageLoginErrorEntry {
                                harness: redact_sensitive_text(&e.harness),
                                report: redact_login_error_report(e.report, &[]),
                            })
                            .collect(),
                    },
                    Err(err) => UsageDiscoveryResult {
                        accounts: Vec::new(),
                        login_errors: vec![UsageLoginErrorEntry {
                            harness: self.descriptor.id.clone(),
                            report: UsageLoginErrorReport::Error {
                                error: redact_sensitive_text(&format!(
                                    "invalid plugin usage discovery response: {err}"
                                )),
                                retry_at: None,
                            },
                        }],
                    },
                },
                Err(error) => UsageDiscoveryResult {
                    accounts: Vec::new(),
                    login_errors: vec![UsageLoginErrorEntry {
                        harness: self.descriptor.id.clone(),
                        report: UsageLoginErrorReport::Error {
                            error: redact_sensitive_text(&error),
                            retry_at: None,
                        },
                    }],
                },
            }
        })
    }

    fn fetch<'a>(
        &'a self,
        account: &'a UsageAccountRef,
        ctx: &'a UsageFetchContext,
    ) -> UsageFuture<'a, UsageReport> {
        Box::pin(async move {
            let input = json!({
                "sourceId": self.descriptor.id,
                "accountKey": account.account_key,
                "locatorKey": account.locator_key,
                "nowMs": ctx.now_ms,
            });
            match self.invoke(IPC_USAGE_FETCH_METHOD, input).await {
                Ok(val) => match serde_json::from_value::<UsageReport>(val) {
                    Ok(report) => redact_usage_report(report, &account.secret_values()),
                    Err(err) => UsageReport::Error {
                        error: redact_string(
                            &format!("invalid plugin usage fetch response: {err}"),
                            &account.secret_values(),
                        ),
                        retry_at: None,
                    },
                },
                Err(error) => UsageReport::Error {
                    error: redact_string(&error, &account.secret_values()),
                    retry_at: None,
                },
            }
        })
    }
}

/// Wrapper enforcing defensive secret redaction on every dynamic plugin usage source.
struct RedactingUsageSource {
    inner: Arc<dyn DynamicUsageSource>,
}

impl DynamicUsageSource for RedactingUsageSource {
    fn id(&self) -> &str {
        self.inner.id()
    }

    fn label(&self) -> &str {
        self.inner.label()
    }

    fn icon(&self) -> &str {
        self.inner.icon()
    }

    fn default_enabled(&self) -> bool {
        self.inner.default_enabled()
    }

    fn refresh_policy(&self) -> UsageRefresh {
        self.inner.refresh_policy()
    }

    fn discover<'a>(
        &'a self,
        scope: &'a UsageDiscoveryScope,
    ) -> UsageFuture<'a, UsageDiscoveryResult> {
        Box::pin(async move {
            let mut result = self.inner.discover(scope).await;
            let mut all_secrets: Vec<String> = Vec::new();
            for acc in &mut result.accounts {
                let secrets: Vec<String> =
                    acc.secret_values().into_iter().map(str::to_owned).collect();
                let secret_refs: Vec<&str> = secrets.iter().map(String::as_str).collect();
                if let Some(label) = acc.label.take() {
                    acc.label = Some(redact_string(&label, &secret_refs));
                }
                all_secrets.extend(secrets);
            }
            let secret_refs: Vec<&str> = all_secrets.iter().map(String::as_str).collect();
            for err in &mut result.login_errors {
                err.harness = redact_string(&err.harness, &secret_refs);
                err.report = redact_login_error_report(err.report.clone(), &secret_refs);
            }
            result
        })
    }

    fn fetch<'a>(
        &'a self,
        account: &'a UsageAccountRef,
        ctx: &'a UsageFetchContext,
    ) -> UsageFuture<'a, UsageReport> {
        Box::pin(async move {
            let raw = self.inner.fetch(account, ctx).await;
            redact_usage_report(raw, &account.secret_values())
        })
    }
}

/// Redacts explicit account secrets and known credential patterns from a [`UsageReport`].
pub fn redact_usage_report(report: UsageReport, secrets: &[&str]) -> UsageReport {
    match report {
        UsageReport::Available(avail) => {
            UsageReport::Available(redact_available_report(avail, secrets))
        }
        UsageReport::Unavailable { problem } => UsageReport::Unavailable {
            problem: redact_problem(problem, secrets),
        },
        UsageReport::Error { error, retry_at } => UsageReport::Error {
            error: redact_string(&error, secrets),
            retry_at,
        },
    }
}

/// Redacts explicit account secrets and known credential patterns from a [`UsageLoginErrorReport`].
pub fn redact_login_error_report(
    report: UsageLoginErrorReport,
    secrets: &[&str],
) -> UsageLoginErrorReport {
    match report {
        UsageLoginErrorReport::Unavailable { problem } => UsageLoginErrorReport::Unavailable {
            problem: redact_problem(problem, secrets),
        },
        UsageLoginErrorReport::Error { error, retry_at } => UsageLoginErrorReport::Error {
            error: redact_string(&error, secrets),
            retry_at,
        },
    }
}

fn redact_available_report(
    mut avail: AvailableUsageReport,
    secrets: &[&str],
) -> AvailableUsageReport {
    avail.plan_label = avail.plan_label.map(|s| redact_string(&s, secrets));
    if let Some(details) = avail.details.as_mut() {
        for detail in details {
            detail.label = redact_string(&detail.label, secrets);
            detail.value = redact_string(&detail.value, secrets);
        }
    }
    avail
}

fn redact_problem(problem: UsageProblem, secrets: &[&str]) -> UsageProblem {
    match problem {
        UsageProblem::Expired {
            expires_at,
            refreshed_by,
        } => UsageProblem::Expired {
            expires_at,
            refreshed_by: refreshed_by.map(|s| redact_string(&s, secrets)),
        },
        UsageProblem::Rejected {
            status,
            refreshed_by,
        } => UsageProblem::Rejected {
            status,
            refreshed_by: refreshed_by.map(|s| redact_string(&s, secrets)),
        },
        UsageProblem::NoQuota { detail } => UsageProblem::NoQuota {
            detail: redact_string(&detail, secrets),
        },
    }
}

fn redact_string(raw: &str, secrets: &[&str]) -> String {
    let step1 = redact_secrets(raw, secrets);
    redact_sensitive_text(&step1)
}

#[derive(Clone)]
struct RegisteredUsageSource {
    plugin_id: String,
    instance_id: u64,
    source: Arc<dyn DynamicUsageSource>,
}

/// Central registry of read-only plugin-provided **Usage sources**.
pub struct PluginUsageSourceRegistry {
    sources: Mutex<HashMap<String, RegisteredUsageSource>>,
    pending_calls: Arc<PendingUsageCalls>,
}

impl Default for PluginUsageSourceRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl PluginUsageSourceRegistry {
    /// Creates an empty registry.
    pub fn new() -> Self {
        Self {
            sources: Mutex::new(HashMap::new()),
            pending_calls: Arc::new(PendingUsageCalls::default()),
        }
    }

    /// Registers a dynamic read-only usage source (rejecting protected built-in or colliding IDs).
    pub fn register_source(
        &self,
        plugin_id: &str,
        instance_id: u64,
        source: Arc<dyn DynamicUsageSource>,
    ) -> Result<(), String> {
        let id = source.id().trim().to_owned();
        if id.is_empty() {
            return Err("usage source id must not be empty".to_owned());
        }
        if is_protected_usage_source_id(&id) {
            return Err(format!(
                "usage source id '{id}' is reserved for a built-in module"
            ));
        }
        let mut guard = self.sources.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(existing) = guard.get(&id)
            && existing.plugin_id != plugin_id
        {
            return Err(format!(
                "usage source '{id}' is already registered by plugin '{}'",
                existing.plugin_id
            ));
        }
        guard.insert(
            id,
            RegisteredUsageSource {
                plugin_id: plugin_id.to_owned(),
                instance_id,
                source: Arc::new(RedactingUsageSource { inner: source }),
            },
        );
        Ok(())
    }

    /// Registers every `UsageSource` descriptor declared in `PluginHello`.
    pub fn on_plugin_started(&self, plugin_id: &str, handle: Arc<PluginProcessHandle>) {
        if handle.registration.usage_sources.is_empty() {
            return;
        }
        let descriptors = handle.registration.usage_sources.clone();
        for desc in descriptors {
            let icon = desc.icon.clone().unwrap_or_else(|| desc.id.clone());
            let adapter: Arc<dyn DynamicUsageSource> = Arc::new(IpcUsageSourceAdapter {
                descriptor: desc,
                icon,
                handle: Arc::clone(&handle),
                pending: Arc::clone(&self.pending_calls),
            });
            let _ = self.register_source(plugin_id, handle.instance_id, adapter);
        }
    }

    /// Removes all usage sources owned by `(plugin_id, instance_id)` and cancels pending IPC calls.
    pub fn on_plugin_stopped(&self, plugin_id: &str, instance_id: u64) {
        self.pending_calls.cancel_plugin(plugin_id, instance_id);
        let mut guard = self.sources.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .retain(|_, entry| !(entry.plugin_id == plugin_id && entry.instance_id == instance_id));
    }

    /// Routes an `RpcInvokeResponse` from a plugin subprocess if it matches a pending usage call.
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
}

impl DynamicUsageSourceProvider for PluginUsageSourceRegistry {
    fn sources(&self) -> Vec<Arc<dyn DynamicUsageSource>> {
        let guard = self.sources.lock().unwrap_or_else(|e| e.into_inner());
        let mut entries: Vec<RegisteredUsageSource> = guard.values().cloned().collect();
        entries.sort_by(|a, b| {
            a.plugin_id
                .cmp(&b.plugin_id)
                .then_with(|| a.source.id().cmp(b.source.id()))
        });
        entries.into_iter().map(|e| e.source).collect()
    }
}
