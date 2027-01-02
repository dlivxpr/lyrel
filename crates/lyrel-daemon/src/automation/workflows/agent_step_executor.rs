//! Workflow step executor bridging `agent` steps to `AgentManager` and external handlers.

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use lyrel_workflows::ir::WorkflowIR;
use lyrel_workflows::machine::{
    AgentExecutionRequest, AgentExecutionResult, IntegrationExecutionRequest,
    IntegrationExecutionResult, WorkflowClock, WorkflowExecutor,
};
use tokio::sync::broadcast;

use crate::agents::{
    AgentManager, AgentManagerEvent, AgentPromptInput, AgentStatus, CreateAgentInput, ToolPolicy,
};

use super::runtime::{
    AgentStepHandler, CancelExecutionHandler, IntegrationStepHandler, WorkflowClockSource,
    WorkflowRuntime,
};

pub(super) struct ClockAdapter {
    pub(super) source: Arc<dyn WorkflowClockSource>,
}

impl WorkflowClock for ClockAdapter {
    fn now_ms(&self) -> u64 {
        self.source.now_ms()
    }
}

pub(super) struct AgentBridgeConfig {
    pub(super) agents: Arc<AgentManager>,
    pub(super) default_cwd: PathBuf,
    pub(super) runtime_ref: std::sync::Weak<WorkflowRuntime>,
    pub(super) exec_to_agent: Arc<Mutex<HashMap<String, String>>>,
    pub(super) step_specs: StepSpecsMap,
}

pub(super) type StepSpec = (
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
);
pub(super) type StepSpecsMap = Arc<Mutex<HashMap<(String, String), StepSpec>>>;

pub(super) struct DaemonWorkflowExecutor {
    pub(super) parked_retry_ms: u64,
    pub(super) agent_handler: Option<AgentStepHandler>,
    pub(super) cancel_handler: Option<CancelExecutionHandler>,
    pub(super) integration_handler: Option<IntegrationStepHandler>,
    pub(super) agent_bridge: Option<AgentBridgeConfig>,
}

impl WorkflowExecutor for DaemonWorkflowExecutor {
    fn start_agent(&mut self, request: AgentExecutionRequest) -> AgentExecutionResult {
        if let Some(handler) = &self.agent_handler {
            let result = handler(request);
            return match result {
                AgentExecutionResult::Pending {
                    reason,
                    retry_after_ms,
                } => AgentExecutionResult::Pending {
                    reason,
                    retry_after_ms: if retry_after_ms == 0 {
                        self.parked_retry_ms
                    } else {
                        retry_after_ms
                    },
                },
                other => other,
            };
        }

        let Some(bridge) = &self.agent_bridge else {
            return AgentExecutionResult::Pending {
                reason: "agent_manager_unavailable".to_owned(),
                retry_after_ms: self.parked_retry_ms,
            };
        };

        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            return AgentExecutionResult::Pending {
                reason: "tokio_runtime_unavailable".to_owned(),
                retry_after_ms: self.parked_retry_ms,
            };
        };

        let Some(runtime_arc) = bridge.runtime_ref.upgrade() else {
            return AgentExecutionResult::Pending {
                reason: "workflow_runtime_dropped".to_owned(),
                retry_after_ms: self.parked_retry_ms,
            };
        };

        let (provider_opt, model_opt, mode_opt, cwd_opt) = bridge
            .step_specs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&(request.workflow_id.clone(), request.step_id.clone()))
            .cloned()
            .unwrap_or((None, None, None, None));

        let provider = provider_opt.unwrap_or_else(|| "mock".to_owned());
        let cwd = cwd_opt.unwrap_or_else(|| bridge.default_cwd.to_string_lossy().into_owned());
        let execution_id = request.execution_id.clone();
        let exec_id_for_task = execution_id.clone();
        let exec_map = Arc::clone(&bridge.exec_to_agent);
        let agents = Arc::clone(&bridge.agents);
        let parked_retry_ms = self.parked_retry_ms;

        handle.spawn(async move {
            let create = CreateAgentInput {
                id: None,
                provider,
                cwd,
                workspace_id: None,
                title: request.title.clone(),
                model: model_opt,
                mode: mode_opt,
                thinking: None,
                provider_options: BTreeMap::new(),
                tool_policy: ToolPolicy::default(),
                background: true,
                internal: true,
                parent_agent_id: None,
            };
            let agent = match agents.create_agent(create).await {
                Ok(rec) => rec,
                Err(err) => {
                    let _ = runtime_arc.fail_or_park_agent(
                        &request.run_id,
                        &format!("agent_create_failed: {err}"),
                        parked_retry_ms,
                    );
                    return;
                }
            };
            exec_map
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(exec_id_for_task.clone(), agent.id.clone());

            let mut rx = agents.subscribe();
            let prompt = AgentPromptInput {
                text: request.prompt.clone(),
                client_message_id: Some(format!("wf:{}:{}", request.run_id, exec_id_for_task)),
                attachments: Vec::new(),
                source_agent_id: None,
                author: None,
            };
            if let Err(err) = agents.send_message(&agent.id, prompt, None).await {
                exec_map
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&exec_id_for_task);
                let _ = runtime_arc.fail_or_park_agent(
                    &request.run_id,
                    &format!("agent_send_failed: {err}"),
                    parked_retry_ms,
                );
                return;
            }

            loop {
                match rx.recv().await {
                    Ok(AgentManagerEvent::AgentStatus { agent_id, status })
                        if agent_id == agent.id =>
                    {
                        match status {
                            AgentStatus::Idle => {
                                let _ = runtime_arc.complete_agent(&request.run_id, "ok", None);
                                break;
                            }
                            AgentStatus::Closed | AgentStatus::Error => {
                                let _ = runtime_arc.fail_or_park_agent(
                                    &request.run_id,
                                    "agent_terminated_before_completion",
                                    parked_retry_ms,
                                );
                                break;
                            }
                            _ => {}
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(broadcast::error::RecvError::Closed) | Ok(_) => {
                        if matches!(
                            agents.get_agent(&agent.id),
                            Ok(Some(rec)) if rec.status == AgentStatus::Idle
                        ) {
                            let _ = runtime_arc.complete_agent(&request.run_id, "ok", None);
                            break;
                        }
                    }
                }
            }
            exec_map
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&exec_id_for_task);
        });

        AgentExecutionResult::Running { execution_id }
    }

    fn cancel_execution(&mut self, execution_id: &str, reason: &str) {
        if let Some(handler) = &self.cancel_handler {
            handler(execution_id, reason);
        }
        if let Some(bridge) = &self.agent_bridge
            && let Some(agent_id) = bridge
                .exec_to_agent
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(execution_id)
            && let Ok(handle) = tokio::runtime::Handle::try_current()
        {
            let agents = Arc::clone(&bridge.agents);
            handle.spawn(async move {
                let _ = agents.interrupt_agent(&agent_id).await;
            });
        }
    }

    fn execute_integration(
        &mut self,
        request: IntegrationExecutionRequest,
    ) -> IntegrationExecutionResult {
        if let Some(handler) = &self.integration_handler {
            return handler(request);
        }
        IntegrationExecutionResult::Failed {
            error: format!(
                "integration_not_available: unknown external integration step '{}.{}' (no plugin integration handler registered)",
                request.integration, request.step
            ),
        }
    }
}

pub(super) fn record_step_specs(step_specs: &StepSpecsMap, ir: &WorkflowIR) {
    let mut guard = step_specs.lock().unwrap_or_else(|e| e.into_inner());
    for (step_id, step) in &ir.states {
        if let lyrel_workflows::ir::StepIR::Agent(agent) = step {
            let provider = agent.agent.as_ref().map(|a| a.provider.clone());
            let model = agent.agent.as_ref().and_then(|a| a.model.clone());
            let mode = agent.agent.as_ref().and_then(|a| a.mode.clone());
            let cwd = agent.target.as_ref().and_then(|t| t.cwd.clone());
            guard.insert(
                (ir.id.clone(), step_id.clone()),
                (provider, model, mode, cwd),
            );
        }
    }
}
