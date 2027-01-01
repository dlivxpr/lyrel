use std::collections::{BTreeMap, BTreeSet};
use std::io::Cursor;

use bytes::Bytes;
use lyrel_plugin_sdk::{
    AGENT_TOOL_RPC_PREFIX, AgentProviderCapability, AgentProviderDescriptor, AgentTool,
    AgentToolDescriptor, AgentToolResult, DEFAULT_WORKTREE_MANAGER_TIMEOUT_SECS, HookDecision,
    HostInfo, IpcControlMessage, IpcFrame, IpcFrameError, PLUGIN_IPC_PROTOCOL_VERSION,
    PLUGIN_PROVIDER_PROTOCOL_VERSION, PluginContext, PluginFrame, PluginFrameError, PluginHandler,
    PluginHookName, PluginHookTiming, PluginLogLevel, PluginNotificationInput, PluginRegistration,
    PluginSdkError, PluginServer, PluginSettingError, PluginSettingsState, PluginValue,
    ProviderCatalogRefreshPolicy, RpcCaller, TunnelProviderDescriptor, UsageSourceDescriptor,
    WorktreeManagerDescriptor, is_valid_agent_tool_name, read_ipc_frame, validate_plugin_value,
    write_ipc_frame,
};
use lyrel_protocol::session::tunnels::TunnelStability;
use serde_json::{Value, json};

struct EchoAgentTool;

impl AgentTool for EchoAgentTool {
    fn descriptor(&self) -> AgentToolDescriptor {
        AgentToolDescriptor {
            name: "echo_summary".to_owned(),
            title: Some("Echo Summary".to_owned()),
            description: "Echoes a summary message from plugin AgentTool".to_owned(),
            input_schema: json!({
                "type": "object",
                "properties": { "text": { "type": "string" } },
                "required": ["text"]
            }),
        }
    }
}

struct LoopbackHelloPlugin {
    seen_settings_revisions: Vec<(u64, bool)>,
    seen_data_dir: Option<String>,
    seen_service_account: Option<String>,
}

impl LoopbackHelloPlugin {
    fn new() -> Self {
        Self {
            seen_settings_revisions: Vec::new(),
            seen_data_dir: None,
            seen_service_account: None,
        }
    }
}

impl PluginHandler for LoopbackHelloPlugin {
    fn version(&self) -> &str {
        "0.1.0"
    }

    fn registration(&self) -> PluginRegistration {
        PluginRegistration {
            rpc_methods: vec!["hello.echo".to_owned(), "hello.binary_echo".to_owned()],
            subscription_methods: vec!["hello.stream".to_owned()],
            hooks: vec![PluginHookName::AgentOpenBefore],
            agent_providers: vec![AgentProviderDescriptor {
                protocol_version: PLUGIN_PROVIDER_PROTOCOL_VERSION,
                id: "acme-agent".to_owned(),
                label: "Acme Agent".to_owned(),
                capabilities: AgentProviderCapability::ALL.to_vec(),
                catalog_refresh: ProviderCatalogRefreshPolicy::OnDemand,
                requires_configuration: false,
                multi_instance: false,
                cache_key: Some("v1".to_owned()),
            }],
            worktree_managers: vec![WorktreeManagerDescriptor {
                id: "acme-wt".to_owned(),
                label: "Acme Worktree".to_owned(),
                supports_remove: true,
                supports_restore: false,
                timeout_secs: DEFAULT_WORKTREE_MANAGER_TIMEOUT_SECS,
            }],
            tunnel_providers: vec![TunnelProviderDescriptor {
                id: "acme-tunnel".to_owned(),
                label: "Acme Tunnel".to_owned(),
                description: None,
                docs_url: None,
                stability: TunnelStability::Ephemeral,
            }],
            usage_sources: vec![UsageSourceDescriptor {
                id: "acme-usage".to_owned(),
                label: "Acme Usage".to_owned(),
                icon: None,
                default_enabled: false,
            }],
            agent_tools: vec![EchoAgentTool.descriptor()],
            notifications: true,
            ..PluginRegistration::default()
        }
    }

    fn on_ready<W: std::io::Write>(
        &mut self,
        ctx: &mut PluginContext<'_, W>,
    ) -> Result<(), IpcFrameError> {
        self.seen_data_dir = Some(ctx.data_dir.to_string_lossy().into_owned());
        self.seen_service_account = Some(ctx.service_account.to_owned());
        ctx.lyrel
            .log(PluginLogLevel::Info, "loopback plugin ready", None)?;
        ctx.lyrel.notify(PluginNotificationInput {
            title: "Hello".to_owned(),
            body: Some("Ready".to_owned()),
            key: Some("ready".to_owned()),
            level: None,
            open: None,
            data: None,
        })
    }

    fn on_settings_updated<W: std::io::Write>(
        &mut self,
        _ctx: &mut PluginContext<'_, W>,
        settings: &PluginSettingsState,
    ) -> Result<(), IpcFrameError> {
        match settings {
            PluginSettingsState::Ready { revision, .. } => {
                self.seen_settings_revisions.push((*revision, true));
            }
            PluginSettingsState::Invalid { revision, .. } => {
                self.seen_settings_revisions.push((*revision, false));
            }
        }
        Ok(())
    }

    fn invoke<W: std::io::Write>(
        &mut self,
        ctx: &mut PluginContext<'_, W>,
        method: &str,
        input: Option<Value>,
        caller: &RpcCaller,
    ) -> Result<Value, PluginSdkError> {
        match method {
            "hello.echo" => Ok(json!({
                "host": ctx.host.id,
                "caller": caller.account_id,
                "input": input,
            })),
            other => Err(PluginSdkError::new(
                "method_not_found",
                format!("unknown method '{other}'"),
            )),
        }
    }

    fn invoke_binary<W: std::io::Write>(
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

    fn subscribe<W: std::io::Write>(
        &mut self,
        ctx: &mut PluginContext<'_, W>,
        subscription_id: &str,
        method: &str,
        _input: Option<Value>,
        _caller: &RpcCaller,
    ) -> Result<(), PluginSdkError> {
        if method == "hello.stream" {
            ctx.lyrel
                .emit_event(subscription_id, json!({ "seq": 0 }), Some(0))
                .map_err(|e| PluginSdkError::new("emit_failed", e.to_string()))?;
            ctx.lyrel
                .emit_binary_event(subscription_id, Bytes::from_static(b"bin-evt"))
                .map_err(|e| PluginSdkError::new("emit_failed", e.to_string()))?;
            return Ok(());
        }
        Err(PluginSdkError::new("subscription_not_found", method))
    }

    fn on_hook<W: std::io::Write>(
        &mut self,
        _ctx: &mut PluginContext<'_, W>,
        hook: PluginHookName,
        _payload: Value,
    ) -> Result<HookDecision, PluginSdkError> {
        assert_eq!(hook, PluginHookName::AgentOpenBefore);
        Ok(HookDecision::Continue)
    }

    fn invoke_agent_tool<W: std::io::Write>(
        &mut self,
        ctx: &mut PluginContext<'_, W>,
        tool_name: &str,
        input: Value,
        caller: &RpcCaller,
    ) -> Result<AgentToolResult, PluginSdkError> {
        if tool_name == "echo_summary" {
            let text = input
                .get("text")
                .and_then(Value::as_str)
                .unwrap_or_default();
            return Ok(AgentToolResult {
                text: Some(format!("{}:{}:{}", ctx.plugin_id, caller.account_id, text)),
                structured_content: Some(json!({ "echo": text, "host": ctx.host.id })),
                is_error: false,
            });
        }
        Err(PluginSdkError::new(
            "tool_not_found",
            format!("unknown agent tool '{tool_name}'"),
        ))
    }
}

#[test]
fn loopback_handshake_rpc_binary_frame_settings_hooks_and_shutdown() {
    let mut host_to_plugin = Vec::new();
    let host_frames = vec![
        IpcFrame::Control(IpcControlMessage::HostHello {
            protocol_version: PLUGIN_IPC_PROTOCOL_VERSION,
            lyrel_version: "0.1.0".to_owned(),
            host: HostInfo {
                id: "host-local".to_owned(),
                name: "Local Host".to_owned(),
                lyrel_version: "0.1.0".to_owned(),
                platform: "windows".to_owned(),
                arch: "x86_64".to_owned(),
            },
            data_dir: "C:/tmp/lyrel/plugin-data/hello-plugin".to_owned(),
            plugin_id: "hello-plugin".to_owned(),
            service_account: "plugin:hello-plugin".to_owned(),
            settings: PluginSettingsState::Ready {
                revision: 1,
                values: json!({ "greeting": "hi" }),
            },
        }),
        IpcFrame::Control(IpcControlMessage::HostReady {
            accepted: true,
            reason: None,
        }),
        IpcFrame::Control(IpcControlMessage::SettingsUpdated {
            state: PluginSettingsState::Invalid {
                revision: 2,
                errors: vec![PluginSettingError {
                    path: "greeting".to_owned(),
                    message: "must be non-empty".to_owned(),
                }],
            },
        }),
        IpcFrame::Control(IpcControlMessage::RpcInvokeRequest {
            request_id: "req-1".to_owned(),
            method: "hello.echo".to_owned(),
            input: Some(json!({ "msg": "world" })),
            caller: RpcCaller {
                account_id: "acct-1".to_owned(),
                client_id: Some("client-1".to_owned()),
                is_local: true,
            },
        }),
        IpcFrame::Binary(PluginFrame::Input {
            request_id: "req-bin-1".to_owned(),
            plugin_id: "hello-plugin".to_owned(),
            method: "hello.binary_echo".to_owned(),
            payload: Bytes::from_static(&[0xde, 0xad, 0xbe, 0xef]),
        }),
        IpcFrame::Control(IpcControlMessage::RpcSubscribeRequest {
            request_id: "req-sub-1".to_owned(),
            subscription_id: "sub-1".to_owned(),
            method: "hello.stream".to_owned(),
            input: None,
            caller: RpcCaller {
                account_id: "acct-1".to_owned(),
                client_id: None,
                is_local: true,
            },
        }),
        IpcFrame::Control(IpcControlMessage::HookInvokeRequest {
            request_id: "req-hook-1".to_owned(),
            hook: PluginHookName::AgentOpenBefore,
            payload: json!({ "agentId": "agt-1" }),
        }),
        IpcFrame::Control(IpcControlMessage::Shutdown {
            reason: Some("test_done".to_owned()),
        }),
    ];
    for frame in &host_frames {
        write_ipc_frame(&mut host_to_plugin, frame).unwrap();
    }

    let mut reader = Cursor::new(host_to_plugin);
    let mut plugin_to_host = Vec::new();
    let plugin = LoopbackHelloPlugin::new();
    let mut server = PluginServer::new(plugin);
    server.serve(&mut reader, &mut plugin_to_host).unwrap();

    // Decode all emitted frames from plugin -> host.
    let mut out_reader = Cursor::new(plugin_to_host);
    let mut emitted = Vec::new();
    while let Some(frame) = read_ipc_frame(&mut out_reader).unwrap() {
        emitted.push(frame);
    }

    // 1. PluginHello
    match &emitted[0] {
        IpcFrame::Control(IpcControlMessage::PluginHello {
            protocol_version,
            plugin_id,
            version,
            registration,
        }) => {
            assert_eq!(*protocol_version, 1);
            assert_eq!(plugin_id, "hello-plugin");
            assert_eq!(version, "0.1.0");
            assert_eq!(registration.agent_providers[0].capabilities.len(), 21);
            assert_eq!(registration.worktree_managers[0].timeout_secs, 120);
        }
        other => panic!("expected PluginHello, got {other:?}"),
    }
    // 2. Log from on_ready
    assert!(matches!(
        emitted[1],
        IpcFrame::Control(IpcControlMessage::Log { .. })
    ));
    // 3. Notify from on_ready
    assert!(matches!(
        emitted[2],
        IpcFrame::Control(IpcControlMessage::Notify { .. })
    ));
    // 4. JSON RPC echo response
    match &emitted[3] {
        IpcFrame::Control(IpcControlMessage::RpcInvokeResponse {
            request_id,
            result,
            binary,
            error,
        }) => {
            assert_eq!(request_id, "req-1");
            assert!(!binary);
            assert!(error.is_none());
            assert_eq!(result.as_ref().unwrap()["input"]["msg"], "world");
            assert_eq!(result.as_ref().unwrap()["caller"], "acct-1");
        }
        other => panic!("expected RpcInvokeResponse, got {other:?}"),
    }
    // 5. Binary RPC 0x22 Input -> 0x21 Output round-trip
    match &emitted[4] {
        IpcFrame::Binary(PluginFrame::Output {
            request_id,
            payload,
        }) => {
            assert_eq!(request_id, "req-bin-1");
            assert_eq!(payload.as_ref(), &[0xde, 0xad, 0xbe, 0xef]);
        }
        other => panic!("expected binary Output frame, got {other:?}"),
    }
    // 6-8. Subscription events (JSON + binary 0x20 Event) + subscribe ack
    assert!(matches!(
        emitted[5],
        IpcFrame::Control(IpcControlMessage::RpcEvent { .. })
    ));
    match &emitted[6] {
        IpcFrame::Binary(PluginFrame::Event {
            subscription_id,
            payload,
        }) => {
            assert_eq!(subscription_id, "sub-1");
            assert_eq!(payload.as_ref(), b"bin-evt");
        }
        other => panic!("expected binary Event frame, got {other:?}"),
    }
    assert!(matches!(
        emitted[7],
        IpcFrame::Control(IpcControlMessage::RpcSubscribeResponse { ok: true, .. })
    ));
    // 9. Hook response
    assert!(matches!(
        emitted[8],
        IpcFrame::Control(IpcControlMessage::HookInvokeResponse {
            decision: HookDecision::Continue,
            error: None,
            ..
        })
    ));
    // 10. ShutdownAck
    assert!(matches!(
        emitted[9],
        IpcFrame::Control(IpcControlMessage::ShutdownAck)
    ));
    assert_eq!(emitted.len(), 10);
}

#[test]
fn top_level_only_bytes_rule_rejects_nested_bytes_and_allows_top_level() {
    assert!(validate_plugin_value(&PluginValue::Bytes(Bytes::from_static(b"ok")), "input").is_ok());

    let mut obj = BTreeMap::new();
    obj.insert(
        "nested".to_owned(),
        PluginValue::Bytes(Bytes::from_static(b"nope")),
    );
    let err = validate_plugin_value(&PluginValue::Object(obj), "input").unwrap_err();
    assert!(matches!(
        err,
        IpcFrameError::Binary(PluginFrameError::NestedBytes { ref path }) if path == "input.nested"
    ));

    let arr = PluginValue::Array(vec![PluginValue::Bytes(Bytes::from_static(b"nope"))]);
    let err = validate_plugin_value(&arr, "input").unwrap_err();
    assert!(matches!(
        err,
        IpcFrameError::Binary(PluginFrameError::NestedBytes { ref path }) if path == "input[0]"
    ));
}

#[test]
fn all_27_hooks_and_21_provider_capabilities_match_exact_contract() {
    assert_eq!(PluginHookName::ALL.len(), 27);
    let unique_hooks: BTreeSet<&str> = PluginHookName::ALL.iter().map(|h| h.wire_name()).collect();
    assert_eq!(unique_hooks.len(), 27);

    let blocking_before = PluginHookName::ALL
        .iter()
        .filter(|h| h.timing() == PluginHookTiming::BlockingBefore)
        .count();
    let blocking_after = PluginHookName::ALL
        .iter()
        .filter(|h| h.timing() == PluginHookTiming::BlockingAfter)
        .count();
    let fire_and_forget = PluginHookName::ALL
        .iter()
        .filter(|h| h.timing() == PluginHookTiming::FireAndForget)
        .count();
    assert_eq!(blocking_before, 12);
    assert_eq!(blocking_after, 1);
    assert_eq!(fire_and_forget, 14);

    let wrap_hooks: BTreeSet<&str> = PluginHookName::ALL
        .iter()
        .filter(|h| h.supports_launch_wrap())
        .map(|h| h.wire_name())
        .collect();
    let expected_wrap: BTreeSet<&str> = [
        "agent.open.before",
        "terminal.create.before",
        "command.run.before",
    ]
    .into_iter()
    .collect();
    assert_eq!(wrap_hooks, expected_wrap);

    assert_eq!(AgentProviderCapability::ALL.len(), 21);
    let unique_caps: BTreeSet<&str> = AgentProviderCapability::ALL
        .iter()
        .map(|c| c.wire_name())
        .collect();
    assert_eq!(unique_caps.len(), 21);
    assert!(unique_caps.contains("session.launch_wrap"));
    assert!(unique_caps.contains("timeline.plugin"));
}

#[test]
fn agent_tool_registration_and_invocation_loopback() {
    assert!(is_valid_agent_tool_name("echo_summary"));
    assert!(!is_valid_agent_tool_name(""));
    assert!(!is_valid_agent_tool_name("InvalidCaps"));
    assert!(!is_valid_agent_tool_name("123_start"));
    assert!(!is_valid_agent_tool_name(&"a".repeat(65)));

    let mut host_to_plugin = Vec::new();
    let host_frames = vec![
        IpcFrame::Control(IpcControlMessage::HostHello {
            protocol_version: PLUGIN_IPC_PROTOCOL_VERSION,
            lyrel_version: "0.1.0".to_owned(),
            host: HostInfo {
                id: "host-local".to_owned(),
                name: "Local Host".to_owned(),
                lyrel_version: "0.1.0".to_owned(),
                platform: "windows".to_owned(),
                arch: "x86_64".to_owned(),
            },
            data_dir: "C:/tmp/lyrel/plugin-data/tool-plugin".to_owned(),
            plugin_id: "tool-plugin".to_owned(),
            service_account: "plugin:tool-plugin".to_owned(),
            settings: PluginSettingsState::Ready {
                revision: 1,
                values: json!({}),
            },
        }),
        IpcFrame::Control(IpcControlMessage::HostReady {
            accepted: true,
            reason: None,
        }),
        IpcFrame::Control(IpcControlMessage::RpcInvokeRequest {
            request_id: "tool-ok".to_owned(),
            method: format!("{AGENT_TOOL_RPC_PREFIX}echo_summary"),
            input: Some(json!({ "text": "hello-tool" })),
            caller: RpcCaller {
                account_id: "acct-tool".to_owned(),
                client_id: Some("cli-1".to_owned()),
                is_local: true,
            },
        }),
        IpcFrame::Control(IpcControlMessage::RpcInvokeRequest {
            request_id: "tool-missing".to_owned(),
            method: format!("{AGENT_TOOL_RPC_PREFIX}missing_tool"),
            input: Some(json!({})),
            caller: RpcCaller {
                account_id: "acct-tool".to_owned(),
                client_id: None,
                is_local: true,
            },
        }),
        IpcFrame::Control(IpcControlMessage::Shutdown {
            reason: Some("test_done".to_owned()),
        }),
    ];
    for frame in &host_frames {
        write_ipc_frame(&mut host_to_plugin, frame).unwrap();
    }

    let mut reader = Cursor::new(host_to_plugin);
    let mut plugin_to_host = Vec::new();
    let mut server = PluginServer::new(LoopbackHelloPlugin::new());
    server.serve(&mut reader, &mut plugin_to_host).unwrap();

    let mut out_reader = Cursor::new(plugin_to_host);
    let mut emitted = Vec::new();
    while let Some(frame) = read_ipc_frame(&mut out_reader).unwrap() {
        emitted.push(frame);
    }

    match &emitted[0] {
        IpcFrame::Control(IpcControlMessage::PluginHello { registration, .. }) => {
            assert_eq!(registration.agent_tools.len(), 1);
            assert_eq!(registration.agent_tools[0].name, "echo_summary");
        }
        other => panic!("expected PluginHello, got {other:?}"),
    }

    let ok_resp = emitted
        .iter()
        .find_map(|f| match f {
            IpcFrame::Control(IpcControlMessage::RpcInvokeResponse {
                request_id,
                result,
                error,
                ..
            }) if request_id == "tool-ok" => Some((result.clone(), error.clone())),
            _ => None,
        })
        .expect("tool-ok response");
    assert!(ok_resp.1.is_none());
    let val = ok_resp.0.expect("tool result");
    assert_eq!(val["text"], "tool-plugin:acct-tool:hello-tool");
    assert_eq!(val["structuredContent"]["echo"], "hello-tool");
    assert_eq!(val["isError"], false);

    let err_resp = emitted
        .iter()
        .find_map(|f| match f {
            IpcFrame::Control(IpcControlMessage::RpcInvokeResponse {
                request_id,
                result,
                error,
                ..
            }) if request_id == "tool-missing" => Some((result.clone(), error.clone())),
            _ => None,
        })
        .expect("tool-missing response");
    assert!(err_resp.0.is_none());
    assert_eq!(err_resp.1.expect("tool error").code, "tool_not_found");
}
