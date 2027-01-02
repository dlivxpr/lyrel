//! WebSocket RPC handlers and live event forwarder for `lyrel.workflow.*` extensions.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use lyrel_protocol::envelope::DaemonPermission;
use lyrel_protocol::extension_tags::validate_lyrel_extension_tag;
use lyrel_protocol::session::workflows::{
    WorkflowDefinitionSaveResponsePayload, WorkflowDefinitionSource, WorkflowDefinitionSummary,
    WorkflowDefinitionsListResponsePayload, WorkflowDiagnostic, WorkflowDiagnosticSeverity,
    WorkflowGateResolveResponsePayload, WorkflowRunCancelResponsePayload,
    WorkflowRunInspectResponsePayload, WorkflowRunTriggerResponsePayload, WorkflowRunUpdatePayload,
    WorkflowRunsListResponsePayload, WorkflowYamlValidateResponsePayload, WorkflowsInbound,
    WorkflowsOutbound, decode_inbound,
};
use lyrel_workflows::machine::MachineError;
use lyrel_workflows::yaml::compile_workflow_yaml;
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use tokio::sync::broadcast;
use tokio_util::sync::CancellationToken;

use super::outbound_sender::{OutboundSender, send_rpc_error_pub, send_session_json_pub};
use crate::authorization::{ResourceTarget, SessionAuthorization};
use crate::context::SharedDaemonState;
use crate::file_guard::CODE_PATH_FORBIDDEN;
use crate::triggers::{
    MAX_TRIGGER_YAML_BYTES, deploy_trigger, is_forbidden_trigger_project_root,
    validate_trigger_file_name,
};
use crate::workflows_runtime::{
    WorkflowRuntimeError, map_conflict_policy, project_diagnostic, user_paseo_home,
};

fn allows_workflow_read(authz: &SessionAuthorization) -> bool {
    authz.allows_permission_for(DaemonPermission::WorkspaceRead, &ResourceTarget::Global)
        || authz.allows_permission_for(DaemonPermission::DaemonRead, &ResourceTarget::Global)
        || authz.allows_permission_for(DaemonPermission::AutomationManage, &ResourceTarget::Global)
}

fn allows_workflow_manage(authz: &SessionAuthorization) -> bool {
    authz.allows_permission_for(DaemonPermission::AutomationManage, &ResourceTarget::Global)
}

/// Spawns a live forwarder broadcasting `lyrel.workflow.run.update` events to a connected session.
pub fn spawn_workflow_event_forwarder(
    state: Arc<SharedDaemonState>,
    sender: OutboundSender,
    stop: CancellationToken,
) -> tokio::task::JoinHandle<()> {
    let mut rx = state.workflows.subscribe();
    let close = sender.hard_close_token();
    tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = stop.cancelled() => break,
                _ = close.cancelled() => break,
                res = rx.recv() => {
                    match res {
                        Ok(run) => {
                            send_session_json_pub(
                                &sender,
                                &WorkflowsOutbound::RunUpdate {
                                    payload: WorkflowRunUpdatePayload { run },
                                },
                            );
                        }
                        Err(broadcast::error::RecvError::Lagged(_)) => continue,
                        Err(broadcast::error::RecvError::Closed) => break,
                    }
                }
            }
        }
    })
}

/// Checks and dispatches all 7 inbound `lyrel.workflow.*` extension Session RPC tags before
/// standard protocol decoding. Returns `true` when the message belonged to `lyrel.workflow.*`.
pub fn try_handle_lyrel_workflow_extension(
    raw_json: &Value,
    authz: &SessionAuthorization,
    state: &Arc<SharedDaemonState>,
    sender: &OutboundSender,
) -> bool {
    let Some(tag) = raw_json.get("type").and_then(Value::as_str) else {
        return false;
    };
    if !tag.starts_with("lyrel.workflow.") {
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

    match tag {
        "lyrel.workflow.definition.get.request" => {
            if !allows_workflow_read(authz) {
                send_rpc_error_pub(
                    sender,
                    &request_id,
                    Some(tag),
                    "permission_denied",
                    "workspace.read, daemon.read, or automation.manage permission is required",
                );
                return true;
            }
            let Some(workflow_id) = raw_json
                .get("workflowId")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                send_rpc_error_pub(
                    sender,
                    &request_id,
                    Some(tag),
                    "invalid_message",
                    "workflowId is required",
                );
                return true;
            };
            let project_root = match validate_optional_project_root(
                raw_json.get("projectRoot").and_then(Value::as_str),
                &request_id,
                tag,
                state,
                sender,
            ) {
                Ok(root) => root,
                Err(()) => return true,
            };
            match state
                .workflows
                .get_definition_yaml(workflow_id, project_root.as_deref())
            {
                Ok(Some((definition, yaml))) => send_session_json_pub(
                    sender,
                    &serde_json::json!({
                        "type": "lyrel.workflow.definition.get.response",
                        "payload": {
                            "requestId": request_id,
                            "definition": definition,
                            "yaml": yaml,
                        }
                    }),
                ),
                Ok(None) => send_rpc_error_pub(
                    sender,
                    &request_id,
                    Some(tag),
                    "workflow_not_found",
                    &format!(
                        "Workflow definition '{workflow_id}' not found or has no editable YAML"
                    ),
                ),
                Err(err) => {
                    send_rpc_error_pub(sender, &request_id, Some(tag), err.code(), &err.to_string())
                }
            }
            return true;
        }
        "lyrel.workflow.definition.delete.request" => {
            if !allows_workflow_manage(authz) {
                send_rpc_error_pub(
                    sender,
                    &request_id,
                    Some(tag),
                    "permission_denied",
                    "automation.manage permission is required to delete workflow definitions",
                );
                return true;
            }
            let Some(workflow_id) = raw_json
                .get("workflowId")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                send_rpc_error_pub(
                    sender,
                    &request_id,
                    Some(tag),
                    "invalid_message",
                    "workflowId is required",
                );
                return true;
            };
            let project_root = match validate_optional_project_root(
                raw_json.get("projectRoot").and_then(Value::as_str),
                &request_id,
                tag,
                state,
                sender,
            ) {
                Ok(root) => root,
                Err(()) => return true,
            };
            match state
                .workflows
                .delete_definition(workflow_id, project_root.as_deref())
            {
                Ok(deleted) => send_session_json_pub(
                    sender,
                    &serde_json::json!({
                        "type": "lyrel.workflow.definition.delete.response",
                        "payload": {
                            "requestId": request_id,
                            "workflowId": workflow_id,
                            "deleted": deleted,
                        }
                    }),
                ),
                Err(err) => {
                    send_rpc_error_pub(sender, &request_id, Some(tag), err.code(), &err.to_string())
                }
            }
            return true;
        }
        _ => {}
    }

    let raw_str = raw_json.to_string();
    let msg = match decode_inbound(tag, &raw_str) {
        Ok(Some(msg)) => msg,
        Ok(None) => {
            send_rpc_error_pub(
                sender,
                &request_id,
                Some(tag),
                "unknown_message",
                "Unknown lyrel.workflow operation",
            );
            return true;
        }
        Err(err) => {
            send_rpc_error_pub(
                sender,
                &request_id,
                Some(tag),
                "invalid_message",
                &err.to_string(),
            );
            return true;
        }
    };

    match msg {
        WorkflowsInbound::DefinitionsListRequest(req) => {
            if !allows_workflow_read(authz) {
                send_rpc_error_pub(
                    sender,
                    &req.request_id,
                    Some(tag),
                    "permission_denied",
                    "workspace.read, daemon.read, or automation.manage permission is required",
                );
                return true;
            }
            let project_root = match req
                .project_root
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                Some(raw) => {
                    if raw.bytes().any(|b| b < 0x20 || b == 0x7f) {
                        send_rpc_error_pub(
                            sender,
                            &req.request_id,
                            Some(tag),
                            "invalid_trigger_path",
                            "projectRoot must not contain control characters",
                        );
                        return true;
                    }
                    let path = Path::new(raw);
                    let paseo_home = user_paseo_home();
                    if is_forbidden_trigger_project_root(
                        path,
                        &state.file_guard,
                        &state.lyrel_home,
                        paseo_home.as_deref(),
                    ) {
                        send_rpc_error_pub(
                            sender,
                            &req.request_id,
                            Some(tag),
                            CODE_PATH_FORBIDDEN,
                            "projectRoot path is forbidden",
                        );
                        return true;
                    }
                    if !path.is_dir() {
                        send_rpc_error_pub(
                            sender,
                            &req.request_id,
                            Some(tag),
                            "invalid_trigger_path",
                            "projectRoot must refer to an existing directory",
                        );
                        return true;
                    }
                    Some(path)
                }
                None => None,
            };
            match state.workflows.list_definitions(project_root) {
                Ok(definitions) => send_session_json_pub(
                    sender,
                    &WorkflowsOutbound::DefinitionsListResponse {
                        payload: WorkflowDefinitionsListResponsePayload {
                            request_id: req.request_id,
                            definitions,
                        },
                    },
                ),
                Err(err) => send_rpc_error_pub(
                    sender,
                    &req.request_id,
                    Some(tag),
                    err.code(),
                    &err.to_string(),
                ),
            }
        }
        WorkflowsInbound::DefinitionSaveRequest(req) => {
            if !allows_workflow_manage(authz) {
                send_rpc_error_pub(
                    sender,
                    &req.request_id,
                    Some(tag),
                    "permission_denied",
                    "automation.manage permission is required to save workflow definitions",
                );
                return true;
            }
            let raw_root = req.project_root.trim();
            if raw_root.bytes().any(|b| b < 0x20 || b == 0x7f) {
                send_rpc_error_pub(
                    sender,
                    &req.request_id,
                    Some(tag),
                    "invalid_trigger_path",
                    "projectRoot must not contain control characters",
                );
                return true;
            }
            if req.yaml.len() > MAX_TRIGGER_YAML_BYTES {
                send_rpc_error_pub(
                    sender,
                    &req.request_id,
                    Some(tag),
                    "trigger_too_large",
                    &format!("workflow YAML exceeds {MAX_TRIGGER_YAML_BYTES} bytes"),
                );
                return true;
            }
            if raw_root.is_empty() {
                if let Err(diags) = compile_workflow_yaml(&req.yaml) {
                    let msg = diags
                        .first()
                        .map(|d| d.message.clone())
                        .unwrap_or_else(|| "invalid workflow YAML".to_owned());
                    send_rpc_error_pub(
                        sender,
                        &req.request_id,
                        Some(tag),
                        "invalid_workflow_yaml",
                        &msg,
                    );
                    return true;
                }
                match state
                    .workflows
                    .register_daemon_workflow_yaml(&req.yaml, req.overwrite)
                {
                    Ok(summary) => send_session_json_pub(
                        sender,
                        &WorkflowsOutbound::DefinitionSaveResponse {
                            payload: WorkflowDefinitionSaveResponsePayload {
                                request_id: req.request_id,
                                definition: summary,
                            },
                        },
                    ),
                    Err(WorkflowRuntimeError::Machine(MachineError::InvalidState(msg))) => {
                        send_rpc_error_pub(
                            sender,
                            &req.request_id,
                            Some(tag),
                            "already_exists",
                            &msg,
                        );
                    }
                    Err(err) => send_rpc_error_pub(
                        sender,
                        &req.request_id,
                        Some(tag),
                        err.code(),
                        &err.to_string(),
                    ),
                }
                return true;
            }

            let filename = req.filename.trim();
            if validate_trigger_file_name(filename).is_err() {
                send_rpc_error_pub(
                    sender,
                    &req.request_id,
                    Some(tag),
                    "invalid_trigger_path",
                    "filename must be a safe single segment ending in .yml or .yaml",
                );
                return true;
            }
            let compiled = match compile_workflow_yaml(&req.yaml) {
                Ok(c) => c,
                Err(diags) => {
                    let msg = diags
                        .first()
                        .map(|d| d.message.clone())
                        .unwrap_or_else(|| "invalid workflow YAML".to_owned());
                    send_rpc_error_pub(
                        sender,
                        &req.request_id,
                        Some(tag),
                        "invalid_workflow_yaml",
                        &msg,
                    );
                    return true;
                }
            };
            let root_path = Path::new(raw_root);
            let paseo_home = user_paseo_home();
            if is_forbidden_trigger_project_root(
                root_path,
                &state.file_guard,
                &state.lyrel_home,
                paseo_home.as_deref(),
            ) || !root_path.is_dir()
            {
                send_rpc_error_pub(
                    sender,
                    &req.request_id,
                    Some(tag),
                    CODE_PATH_FORBIDDEN,
                    "projectRoot must be an existing allowed project directory",
                );
                return true;
            }
            let target_path = root_path.join(".lyrel").join("triggers").join(filename);
            if target_path.exists() && !req.overwrite {
                send_rpc_error_pub(
                    sender,
                    &req.request_id,
                    Some(tag),
                    "already_exists",
                    &format!("Workflow file '{filename}' already exists"),
                );
                return true;
            }
            if let Err(err) = deploy_trigger(root_path, filename, &req.yaml) {
                let code = match err {
                    crate::triggers::TriggerError::InvalidPath(_) => CODE_PATH_FORBIDDEN,
                    crate::triggers::TriggerError::TooLarge => "trigger_too_large",
                    crate::triggers::TriggerError::ValidationFailed { .. } => {
                        "invalid_workflow_yaml"
                    }
                    _ => "io_error",
                };
                send_rpc_error_pub(sender, &req.request_id, Some(tag), code, &err.to_string());
                return true;
            }
            let rel_path = format!(".lyrel/triggers/{filename}");
            let summary = WorkflowDefinitionSummary {
                id: compiled.ir.id.clone(),
                name: Some(compiled.ir.id.clone()),
                source: WorkflowDefinitionSource::LyrelTriggers,
                source_path: Some(rel_path.clone()),
                on_conflict: compiled
                    .ir
                    .subject
                    .as_ref()
                    .map(|s| map_conflict_policy(s.on_conflict)),
                valid: true,
                diagnostics: compiled
                    .warnings
                    .into_iter()
                    .map(project_diagnostic)
                    .collect(),
            };
            let _ = state.workflows.register_workflow_with_source_yaml(
                compiled.ir,
                WorkflowDefinitionSource::LyrelTriggers,
                Some(rel_path),
                Some(req.yaml),
            );
            send_session_json_pub(
                sender,
                &WorkflowsOutbound::DefinitionSaveResponse {
                    payload: WorkflowDefinitionSaveResponsePayload {
                        request_id: req.request_id,
                        definition: summary,
                    },
                },
            );
        }
        WorkflowsInbound::YamlValidateRequest(req) => {
            if !allows_workflow_read(authz) {
                send_rpc_error_pub(
                    sender,
                    &req.request_id,
                    Some(tag),
                    "permission_denied",
                    "workspace.read, daemon.read, or automation.manage permission is required",
                );
                return true;
            }
            let payload = if req.yaml.len() > MAX_TRIGGER_YAML_BYTES {
                WorkflowYamlValidateResponsePayload {
                    request_id: req.request_id,
                    valid: false,
                    workflow_id: None,
                    diagnostics: vec![WorkflowDiagnostic {
                        severity: WorkflowDiagnosticSeverity::Error,
                        code: "TRIGGER_TOO_LARGE".to_owned(),
                        path: "$".to_owned(),
                        line: None,
                        column: None,
                        message: format!("workflow YAML exceeds {MAX_TRIGGER_YAML_BYTES} bytes"),
                    }],
                }
            } else {
                match compile_workflow_yaml(&req.yaml) {
                    Ok(compiled) => WorkflowYamlValidateResponsePayload {
                        request_id: req.request_id,
                        valid: true,
                        workflow_id: Some(compiled.ir.id),
                        diagnostics: compiled
                            .warnings
                            .into_iter()
                            .map(project_diagnostic)
                            .collect(),
                    },
                    Err(diags) => WorkflowYamlValidateResponsePayload {
                        request_id: req.request_id,
                        valid: false,
                        workflow_id: None,
                        diagnostics: diags.into_iter().map(project_diagnostic).collect(),
                    },
                }
            };
            send_session_json_pub(sender, &WorkflowsOutbound::YamlValidateResponse { payload });
        }
        WorkflowsInbound::RunsListRequest(req) => {
            if !allows_workflow_read(authz) {
                send_rpc_error_pub(
                    sender,
                    &req.request_id,
                    Some(tag),
                    "permission_denied",
                    "workspace.read, daemon.read, or automation.manage permission is required",
                );
                return true;
            }
            let runs = state
                .workflows
                .list_runs(req.workflow_id.as_deref(), req.status, req.limit);
            send_session_json_pub(
                sender,
                &WorkflowsOutbound::RunsListResponse {
                    payload: WorkflowRunsListResponsePayload {
                        request_id: req.request_id,
                        runs,
                    },
                },
            );
        }
        WorkflowsInbound::RunsInspectRequest(req) => {
            if !allows_workflow_read(authz) {
                send_rpc_error_pub(
                    sender,
                    &req.request_id,
                    Some(tag),
                    "permission_denied",
                    "workspace.read, daemon.read, or automation.manage permission is required",
                );
                return true;
            }
            match state.workflows.inspect_run(&req.run_id) {
                Some(run) => send_session_json_pub(
                    sender,
                    &WorkflowsOutbound::RunsInspectResponse {
                        payload: WorkflowRunInspectResponsePayload {
                            request_id: req.request_id,
                            run,
                        },
                    },
                ),
                None => send_rpc_error_pub(
                    sender,
                    &req.request_id,
                    Some(tag),
                    "workflow_run_not_found",
                    &format!("Workflow run '{}' not found", req.run_id),
                ),
            }
        }
        WorkflowsInbound::RunsTriggerRequest(req) => {
            if !allows_workflow_manage(authz) {
                send_rpc_error_pub(
                    sender,
                    &req.request_id,
                    Some(tag),
                    "permission_denied",
                    "automation.manage permission is required to trigger workflows",
                );
                return true;
            }
            let subject_data = match req.subject_data {
                Some(Value::Object(map)) => map,
                Some(Value::Null) | None => Map::new(),
                Some(_) => {
                    send_rpc_error_pub(
                        sender,
                        &req.request_id,
                        Some(tag),
                        "invalid_message",
                        "subjectData must be a JSON object",
                    );
                    return true;
                }
            };
            let inputs = match req.inputs {
                Some(Value::Object(map)) => map.into_iter().collect(),
                Some(Value::Null) | None => BTreeMap::new(),
                Some(_) => {
                    send_rpc_error_pub(
                        sender,
                        &req.request_id,
                        Some(tag),
                        "invalid_message",
                        "inputs must be a JSON object",
                    );
                    return true;
                }
            };
            match state.workflows.trigger(
                &req.workflow_id,
                req.subject_key,
                subject_data,
                inputs,
                req.event_payload.unwrap_or(Value::Null),
                req.event_prompt.unwrap_or_default(),
            ) {
                Ok((run, decision)) => {
                    let accepted = decision != "ignored";
                    send_session_json_pub(
                        sender,
                        &WorkflowsOutbound::RunsTriggerResponse {
                            payload: WorkflowRunTriggerResponsePayload {
                                request_id: req.request_id,
                                accepted,
                                decision: decision.to_owned(),
                                run: Some(run),
                            },
                        },
                    );
                }
                Err(err) => send_rpc_error_pub(
                    sender,
                    &req.request_id,
                    Some(tag),
                    err.code(),
                    &err.to_string(),
                ),
            }
        }
        WorkflowsInbound::RunsCancelRequest(req) => {
            if !allows_workflow_manage(authz) {
                send_rpc_error_pub(
                    sender,
                    &req.request_id,
                    Some(tag),
                    "permission_denied",
                    "automation.manage permission is required to cancel workflows",
                );
                return true;
            }
            match state.workflows.cancel_run(&req.run_id, None) {
                Ok(run) => send_session_json_pub(
                    sender,
                    &WorkflowsOutbound::RunsCancelResponse {
                        payload: WorkflowRunCancelResponsePayload {
                            request_id: req.request_id,
                            run,
                        },
                    },
                ),
                Err(err) => send_rpc_error_pub(
                    sender,
                    &req.request_id,
                    Some(tag),
                    err.code(),
                    &err.to_string(),
                ),
            }
        }
        WorkflowsInbound::GateResolveRequest(req) => {
            if !allows_workflow_manage(authz) {
                send_rpc_error_pub(
                    sender,
                    &req.request_id,
                    Some(tag),
                    "permission_denied",
                    "automation.manage permission is required to resolve workflow gates",
                );
                return true;
            }
            match state.workflows.resolve_gate(
                &req.gate_id,
                &req.choice,
                req.note.as_deref(),
                req.actor.as_deref(),
            ) {
                Ok((gate, run)) => send_session_json_pub(
                    sender,
                    &WorkflowsOutbound::GateResolveResponse {
                        payload: Box::new(WorkflowGateResolveResponsePayload {
                            request_id: req.request_id,
                            gate,
                            run,
                        }),
                    },
                ),
                Err(err) => send_rpc_error_pub(
                    sender,
                    &req.request_id,
                    Some(tag),
                    err.code(),
                    &err.to_string(),
                ),
            }
        }
    }
    true
}

fn validate_optional_project_root(
    raw_opt: Option<&str>,
    request_id: &str,
    tag: &str,
    state: &Arc<SharedDaemonState>,
    sender: &OutboundSender,
) -> Result<Option<PathBuf>, ()> {
    let Some(raw) = raw_opt.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    if raw.bytes().any(|b| b < 0x20 || b == 0x7f) {
        send_rpc_error_pub(
            sender,
            request_id,
            Some(tag),
            "invalid_trigger_path",
            "projectRoot must not contain control characters",
        );
        return Err(());
    }
    let path = PathBuf::from(raw);
    let paseo_home = user_paseo_home();
    if is_forbidden_trigger_project_root(
        &path,
        &state.file_guard,
        &state.lyrel_home,
        paseo_home.as_deref(),
    ) {
        send_rpc_error_pub(
            sender,
            request_id,
            Some(tag),
            CODE_PATH_FORBIDDEN,
            "projectRoot path is forbidden",
        );
        return Err(());
    }
    if !path.is_dir() {
        send_rpc_error_pub(
            sender,
            request_id,
            Some(tag),
            "invalid_trigger_path",
            "projectRoot must refer to an existing directory",
        );
        return Err(());
    }
    Ok(Some(path))
}
