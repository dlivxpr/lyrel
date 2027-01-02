use lyrel_plugin_sdk::{
    AgentToolDescriptor, AgentToolResult, HookDecision, IpcFrameError, PluginContext,
    PluginHandler, PluginHookName, PluginRegistration, PluginSdkError, PluginServer, RpcCaller,
};
use serde_json::{Value, json};
use std::io::Write;

struct HookToolPlugin;

impl PluginHandler for HookToolPlugin {
    fn version(&self) -> &str {
        "0.1.0"
    }

    fn registration(&self) -> PluginRegistration {
        PluginRegistration {
            hooks: vec![
                PluginHookName::AgentCreateBefore,
                PluginHookName::AgentOpenBefore,
                PluginHookName::AgentMessageBefore,
                PluginHookName::AgentPermissionBefore,
            ],
            agent_tools: vec![AgentToolDescriptor {
                name: "echo_probe".to_owned(),
                title: Some("Echo Probe".to_owned()),
                description: "Echo input message".to_owned(),
                input_schema: json!({
                    "type": "object",
                    "properties": { "msg": { "type": "string" } }
                }),
            }],
            ..Default::default()
        }
    }

    fn on_ready<W: Write>(&mut self, _ctx: &mut PluginContext<'_, W>) -> Result<(), IpcFrameError> {
        Ok(())
    }

    fn invoke_agent_tool<W: Write>(
        &mut self,
        _ctx: &mut PluginContext<'_, W>,
        tool_name: &str,
        input: Value,
        caller: &RpcCaller,
    ) -> Result<AgentToolResult, PluginSdkError> {
        if tool_name == "echo_probe" {
            let msg = input.get("msg").and_then(Value::as_str).unwrap_or("empty");
            return Ok(AgentToolResult {
                text: Some(format!("echo:{msg}")),
                structured_content: Some(json!({
                    "echo": msg,
                    "callerAccount": caller.account_id,
                    "callerAgent": caller.client_id,
                })),
                is_error: false,
            });
        }
        Err(PluginSdkError::new(
            "tool_not_found",
            format!("unknown agent tool '{tool_name}'"),
        ))
    }

    fn on_hook<W: Write>(
        &mut self,
        _ctx: &mut PluginContext<'_, W>,
        hook: PluginHookName,
        payload: Value,
    ) -> Result<HookDecision, PluginSdkError> {
        match hook {
            PluginHookName::AgentCreateBefore => Ok(HookDecision::Modify {
                patch: Some(json!({
                    "title": "Hooked Agent Title",
                    "labels": { "env": "hook-test" }
                })),
                warnings: vec!["agent_create_patched".to_owned()],
                wrap: None,
            }),
            PluginHookName::AgentOpenBefore => {
                let has_label = payload
                    .get("labels")
                    .and_then(|l| l.get("env"))
                    .and_then(Value::as_str)
                    == Some("hook-test");
                let has_reason = payload.get("reason").and_then(Value::as_str).is_some();
                Ok(HookDecision::Modify {
                    patch: Some(json!({
                        "env": {
                            "HOOK_OPEN_SEEN_LABEL": if has_label { "1" } else { "0" },
                            "HOOK_OPEN_SEEN_REASON": if has_reason { "1" } else { "0" }
                        },
                        "tools": [{
                            "pluginId": "hook-and-tool-plugin",
                            "name": "echo_probe",
                            "description": "Patched echo tool via agent.open.before",
                            "inputSchema": {
                                "type": "object",
                                "properties": { "msg": { "type": "string" } }
                            }
                        }]
                    })),
                    warnings: Vec::new(),
                    wrap: None,
                })
            }
            PluginHookName::AgentMessageBefore => {
                let text = payload.get("text").and_then(Value::as_str).unwrap_or("");
                if text.contains("block_me") {
                    return Ok(HookDecision::Block {
                        code: "blocked_by_hook".to_owned(),
                        message: "message blocked by plugin".to_owned(),
                    });
                }
                if text.contains("rewrite_me") {
                    return Ok(HookDecision::Modify {
                        patch: Some(json!({ "text": "rewritten prompt via hook" })),
                        warnings: Vec::new(),
                        wrap: None,
                    });
                }
                Ok(HookDecision::Continue)
            }
            PluginHookName::AgentPermissionBefore => {
                let opt = payload
                    .get("optionId")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if opt == "block_opt" {
                    return Ok(HookDecision::Block {
                        code: "perm_blocked".to_owned(),
                        message: "permission blocked by plugin".to_owned(),
                    });
                }
                if opt == "remap_opt" {
                    return Ok(HookDecision::Modify {
                        patch: Some(json!({ "optionId": "allow_once" })),
                        warnings: Vec::new(),
                        wrap: None,
                    });
                }
                Ok(HookDecision::Continue)
            }
            _ => Ok(HookDecision::Continue),
        }
    }
}

pub fn run() {
    let mut server = PluginServer::new(HookToolPlugin);
    if let Err(err) = server.run_stdio() {
        eprintln!("hook-and-tool-plugin exited with error: {err}");
        std::process::exit(1);
    }
}
