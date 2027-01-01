//! Offline compilable Hello example plugin using `lyrel-plugin-sdk`.
//!
//! Covers:
//! - JSON RPC (`hello.echo`, `hello.settings_get`, `hello.sub_stats`, `hello.push_event`,
//!   `hello.notify`, `hello.notify_burst`, `hello.nested_bytes_result`)
//! - Zero-copy binary RPC (`0x22 Input` -> `0x21 Output` via `hello.binary_echo`)
//! - Exclusive per-subscriber streams (`hello.stream`, `hello.nested_bytes_event`) with
//!   independent `0x20 Event` binary & JSON frames and unsubscribe tracking
//! - Live settings state updates (`ready` / `invalid`)
//! - Lifecycle hooks (`agent.open.before`)

use std::collections::BTreeMap;
use std::io::Write;

use lyrel_plugin_sdk::{
    Bytes, HookDecision, PluginContext, PluginHandler, PluginHookName, PluginLogLevel,
    PluginNotificationInput, PluginRegistration, PluginSdkError, PluginServer, PluginSettingsState,
    RpcCaller,
};
use serde_json::{Value, json};

struct SubscriberState {
    label: String,
    caller_account: String,
    seq: u64,
}

struct HelloPlugin {
    last_settings: Option<PluginSettingsState>,
    subscribers: BTreeMap<String, SubscriberState>,
    total_subscribed: u64,
    unsubscribed_ids: Vec<String>,
}

impl HelloPlugin {
    fn new() -> Self {
        Self {
            last_settings: None,
            subscribers: BTreeMap::new(),
            total_subscribed: 0,
            unsubscribed_ids: Vec::new(),
        }
    }
}

impl PluginHandler for HelloPlugin {
    fn version(&self) -> &str {
        "0.1.0"
    }

    fn registration(&self) -> PluginRegistration {
        PluginRegistration {
            rpc_methods: vec![
                "hello.echo".to_owned(),
                "hello.binary_echo".to_owned(),
                "hello.settings_get".to_owned(),
                "hello.sub_stats".to_owned(),
                "hello.push_event".to_owned(),
                "hello.notify".to_owned(),
                "hello.notify_burst".to_owned(),
                "hello.nested_bytes_result".to_owned(),
            ],
            subscription_methods: vec![
                "hello.stream".to_owned(),
                "hello.nested_bytes_event".to_owned(),
            ],
            hooks: vec![PluginHookName::AgentOpenBefore],
            notifications: true,
            ..PluginRegistration::default()
        }
    }

    fn on_ready<W: Write>(
        &mut self,
        ctx: &mut PluginContext<'_, W>,
    ) -> Result<(), lyrel_plugin_sdk::IpcFrameError> {
        self.last_settings = Some(ctx.lyrel.settings().clone());
        ctx.lyrel.log(
            PluginLogLevel::Info,
            "hello plugin ready",
            Some(json!({
                "pluginId": ctx.plugin_id,
                "serviceAccount": ctx.service_account,
                "host": ctx.host.id,
            })),
        )
    }

    fn on_settings_updated<W: Write>(
        &mut self,
        ctx: &mut PluginContext<'_, W>,
        settings: &PluginSettingsState,
    ) -> Result<(), lyrel_plugin_sdk::IpcFrameError> {
        self.last_settings = Some(settings.clone());
        let status = match settings {
            PluginSettingsState::Ready { revision, .. } => format!("ready:{revision}"),
            PluginSettingsState::Invalid { revision, .. } => format!("invalid:{revision}"),
        };
        ctx.lyrel
            .log(PluginLogLevel::Info, format!("settings {status}"), None)
    }

    fn invoke<W: Write>(
        &mut self,
        ctx: &mut PluginContext<'_, W>,
        method: &str,
        input: Option<Value>,
        caller: &RpcCaller,
    ) -> Result<Value, PluginSdkError> {
        match method {
            "hello.echo" => Ok(json!({
                "pluginId": ctx.plugin_id,
                "hostId": ctx.host.id,
                "caller": caller.account_id,
                "callerClientId": caller.client_id,
                "callerIsLocal": caller.is_local,
                "input": input,
            })),
            "hello.settings_get" => {
                let state = self
                    .last_settings
                    .as_ref()
                    .unwrap_or_else(|| ctx.lyrel.settings());
                serde_json::to_value(state)
                    .map_err(|err| PluginSdkError::new("encode_error", err.to_string()))
            }
            "hello.sub_stats" => {
                let active: Vec<Value> = self
                    .subscribers
                    .iter()
                    .map(|(id, st)| {
                        json!({
                            "subscriptionId": id,
                            "label": st.label,
                            "caller": st.caller_account,
                            "seq": st.seq,
                        })
                    })
                    .collect();
                Ok(json!({
                    "activeCount": active.len(),
                    "active": active,
                    "totalSubscribed": self.total_subscribed,
                    "unsubscribed": self.unsubscribed_ids,
                }))
            }
            "hello.push_event" => {
                let sub_id = input
                    .as_ref()
                    .and_then(|v| v.get("subscriptionId"))
                    .and_then(Value::as_str)
                    .ok_or_else(|| {
                        PluginSdkError::new("invalid_input", "missing subscriptionId")
                    })?;
                let st = self.subscribers.get_mut(sub_id).ok_or_else(|| {
                    PluginSdkError::new(
                        "subscription_not_found",
                        format!("subscription '{sub_id}' is not active"),
                    )
                })?;
                let seq = st.seq;
                st.seq += 1;
                let text = input
                    .as_ref()
                    .and_then(|v| v.get("text"))
                    .and_then(Value::as_str)
                    .unwrap_or("ping");
                let binary_tag = input
                    .as_ref()
                    .and_then(|v| v.get("binaryTag"))
                    .and_then(Value::as_str);
                let label = st.label.clone();
                ctx.lyrel
                    .emit_event(
                        sub_id,
                        json!({
                            "subscriptionId": sub_id,
                            "label": label,
                            "text": text,
                            "seq": seq,
                        }),
                        Some(seq),
                    )
                    .map_err(|err| PluginSdkError::new("emit_failed", err.to_string()))?;
                if let Some(tag) = binary_tag {
                    ctx.lyrel
                        .emit_binary_event(sub_id, Bytes::copy_from_slice(tag.as_bytes()))
                        .map_err(|err| PluginSdkError::new("emit_failed", err.to_string()))?;
                }
                Ok(json!({ "pushed": true, "seq": seq }))
            }
            "hello.notify" => {
                let title = input
                    .as_ref()
                    .and_then(|v| v.get("title"))
                    .and_then(Value::as_str)
                    .unwrap_or("Hello from plugin")
                    .to_owned();
                let key = input
                    .as_ref()
                    .and_then(|v| v.get("key"))
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned);
                let body = input
                    .as_ref()
                    .and_then(|v| v.get("body"))
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned)
                    .or_else(|| Some("Notification sent over IPC".to_owned()));
                let open = input.as_ref().and_then(|v| v.get("open")).cloned();
                let data = input.as_ref().and_then(|v| v.get("data")).cloned();
                ctx.lyrel
                    .notify(PluginNotificationInput {
                        title,
                        body,
                        key,
                        level: None,
                        open,
                        data,
                    })
                    .map_err(|err| PluginSdkError::new("notify_failed", err.to_string()))?;
                Ok(json!({ "sent": true }))
            }
            "hello.notify_burst" => {
                let count = input
                    .as_ref()
                    .and_then(|v| v.get("count"))
                    .and_then(Value::as_u64)
                    .unwrap_or(1);
                let prefix = input
                    .as_ref()
                    .and_then(|v| v.get("prefix"))
                    .and_then(Value::as_str)
                    .unwrap_or("burst");
                let same_key = input
                    .as_ref()
                    .and_then(|v| v.get("key"))
                    .and_then(Value::as_str);
                let open = input.as_ref().and_then(|v| v.get("open")).cloned();
                for i in 0..count {
                    ctx.lyrel
                        .notify(PluginNotificationInput {
                            title: format!("{prefix}-{i}"),
                            body: None,
                            key: same_key.map(ToOwned::to_owned),
                            level: None,
                            open: open.clone(),
                            data: None,
                        })
                        .map_err(|err| PluginSdkError::new("notify_failed", err.to_string()))?;
                }
                Ok(json!({ "sent": count }))
            }
            "hello.nested_bytes_result" => Ok(json!({
                "ok": false,
                "nested": { "$bytes": "deadbeef" }
            })),
            other => Err(PluginSdkError::new(
                "method_not_found",
                format!("unknown method '{other}'"),
            )),
        }
    }

    fn invoke_binary<W: Write>(
        &mut self,
        _ctx: &mut PluginContext<'_, W>,
        method: &str,
        payload: Bytes,
    ) -> Result<Bytes, PluginSdkError> {
        match method {
            "hello.binary_echo" => Ok(payload),
            other => Err(PluginSdkError::new(
                "method_not_found",
                format!("unknown binary method '{other}'"),
            )),
        }
    }

    fn subscribe<W: Write>(
        &mut self,
        ctx: &mut PluginContext<'_, W>,
        subscription_id: &str,
        method: &str,
        input: Option<Value>,
        caller: &RpcCaller,
    ) -> Result<(), PluginSdkError> {
        match method {
            "hello.stream" => {
                let label = input
                    .as_ref()
                    .and_then(|v| v.get("label"))
                    .and_then(Value::as_str)
                    .unwrap_or("default")
                    .to_owned();
                self.total_subscribed += 1;
                self.subscribers.insert(
                    subscription_id.to_owned(),
                    SubscriberState {
                        label: label.clone(),
                        caller_account: caller.account_id.clone(),
                        seq: 1,
                    },
                );
                ctx.lyrel
                    .emit_event(
                        subscription_id,
                        json!({
                            "greeting": "hello",
                            "label": label,
                            "caller": caller.account_id,
                            "subscriptionId": subscription_id,
                        }),
                        Some(0),
                    )
                    .map_err(|err| PluginSdkError::new("emit_failed", err.to_string()))?;
                ctx.lyrel
                    .emit_binary_event(subscription_id, Bytes::from_static(b"\xde\xad\xbe\xef"))
                    .map_err(|err| PluginSdkError::new("emit_failed", err.to_string()))?;
                Ok(())
            }
            "hello.nested_bytes_event" => {
                ctx.lyrel
                    .emit_event(
                        subscription_id,
                        json!({ "bad": { "type": "Buffer", "data": [1, 2, 3] } }),
                        Some(0),
                    )
                    .map_err(|err| PluginSdkError::new("emit_failed", err.to_string()))?;
                Ok(())
            }
            other => Err(PluginSdkError::new(
                "subscription_not_found",
                format!("unknown subscription '{other}'"),
            )),
        }
    }

    fn unsubscribe<W: Write>(
        &mut self,
        _ctx: &mut PluginContext<'_, W>,
        subscription_id: &str,
    ) -> Result<(), lyrel_plugin_sdk::IpcFrameError> {
        self.subscribers.remove(subscription_id);
        self.unsubscribed_ids.push(subscription_id.to_owned());
        Ok(())
    }

    fn on_hook<W: Write>(
        &mut self,
        _ctx: &mut PluginContext<'_, W>,
        _hook: PluginHookName,
        _payload: Value,
    ) -> Result<HookDecision, PluginSdkError> {
        Ok(HookDecision::Continue)
    }
}

pub fn run() {
    let mut server = PluginServer::new(HelloPlugin::new());
    if let Err(err) = server.run_stdio() {
        eprintln!("hello_plugin exited with error: {err}");
        std::process::exit(1);
    }
}
