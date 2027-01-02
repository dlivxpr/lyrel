//! Non-destructive SQLite persistence for durable workflows stored in `agent_storage_meta`.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};

use lyrel_protocol::session::workflows::WorkflowDefinitionSource;
use lyrel_workflows::conflict::SubjectConflictPolicy;
use lyrel_workflows::ir::WorkflowIR;
use lyrel_workflows::machine::{
    AcceptRunDecision, AcceptRunRequest, GateRecord, GateStatus, MachineError,
    PublishedOutputRecord, RunStatus, WaitKind, WorkflowRunSnapshot, WorkflowStore,
};
use rusqlite::params;
use serde::{Deserialize, Serialize};

use crate::database::{DaemonDatabase, DatabaseError};

pub(super) const KEY_DEF_PREFIX: &str = "workflow:def:";
pub(super) const KEY_RUN_PREFIX: &str = "workflow:run:";
pub(super) const KEY_GATE_PREFIX: &str = "workflow:gate:";
const KEY_OUTPUT_PREFIX: &str = "workflow:output:";
const KEY_SEQ: &str = "workflow:seq";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct StoredWorkflowDefinition {
    pub(super) ir: WorkflowIR,
    pub(super) source: WorkflowDefinitionSource,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) source_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) raw_yaml: Option<String>,
    pub(super) registered_at_ms: u64,
}

fn output_meta_key(workflow_id: &str, output_key: &str) -> String {
    format!(
        "{KEY_OUTPUT_PREFIX}{}:{workflow_id}:{output_key}",
        workflow_id.len()
    )
}

pub(super) fn meta_put(
    db: &DaemonDatabase,
    key: String,
    value: String,
) -> Result<(), MachineError> {
    db.write(move |tx| {
        tx.execute(
            "INSERT INTO agent_storage_meta (key, value) VALUES (?1, ?2)
             ON CONFLICT (key) DO UPDATE SET value = excluded.value",
            params![key, value],
        )?;
        Ok(())
    })
    .map_err(|e| MachineError::Store(e.to_string()))
}

fn meta_put_batch(db: &DaemonDatabase, pairs: Vec<(String, String)>) -> Result<(), MachineError> {
    db.write(move |tx| {
        for (key, value) in pairs {
            tx.execute(
                "INSERT INTO agent_storage_meta (key, value) VALUES (?1, ?2)
                 ON CONFLICT (key) DO UPDATE SET value = excluded.value",
                params![key, value],
            )?;
        }
        Ok(())
    })
    .map_err(|e| MachineError::Store(e.to_string()))
}

pub(super) fn meta_delete(db: &DaemonDatabase, key: String) -> Result<bool, MachineError> {
    db.write(move |tx| {
        let count = tx.execute(
            "DELETE FROM agent_storage_meta WHERE key = ?1",
            params![key],
        )?;
        Ok(count > 0)
    })
    .map_err(|e| MachineError::Store(e.to_string()))
}

pub(super) struct StoreShared {
    pub(super) db: Arc<DaemonDatabase>,
    pub(super) runs: BTreeMap<String, WorkflowRunSnapshot>,
    pub(super) dirty_run_ids: Vec<String>,
    pub(super) last_accept_decision: Option<&'static str>,
}

pub(super) struct SqliteWorkflowStore {
    shared: Arc<Mutex<StoreShared>>,
    seq: u64,
    pub(super) definitions: BTreeMap<String, StoredWorkflowDefinition>,
    gates: BTreeMap<String, GateRecord>,
    outputs: HashMap<(String, String), PublishedOutputRecord>,
}

impl SqliteWorkflowStore {
    pub(super) fn open(
        db: Arc<DaemonDatabase>,
    ) -> Result<(Self, Arc<Mutex<StoreShared>>), DatabaseError> {
        let rows: Vec<(String, String)> = db.read(|conn| {
            let mut stmt = conn.prepare(
                "SELECT key, value FROM agent_storage_meta WHERE key LIKE 'workflow:%' ORDER BY key ASC",
            )?;
            let mapped = stmt
                .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?
                .filter_map(|r| r.ok())
                .collect();
            Ok(mapped)
        })?;

        let mut seq = 0u64;
        let mut definitions = BTreeMap::new();
        let mut runs = BTreeMap::new();
        let mut gates = BTreeMap::new();
        let mut outputs = HashMap::new();

        for (key, val) in rows {
            if key == KEY_SEQ {
                seq = val.trim().parse::<u64>().unwrap_or(0);
            } else if key.starts_with(KEY_DEF_PREFIX) {
                if let Ok(def) = serde_json::from_str::<StoredWorkflowDefinition>(&val) {
                    definitions.insert(def.ir.id.clone(), def);
                }
            } else if key.starts_with(KEY_RUN_PREFIX) {
                if let Ok(run) = serde_json::from_str::<WorkflowRunSnapshot>(&val) {
                    runs.insert(run.id.clone(), run);
                }
            } else if key.starts_with(KEY_GATE_PREFIX) {
                if let Ok(gate) = serde_json::from_str::<GateRecord>(&val) {
                    gates.insert(gate.id.clone(), gate);
                }
            } else if key.starts_with(KEY_OUTPUT_PREFIX)
                && let Ok(out) = serde_json::from_str::<PublishedOutputRecord>(&val)
            {
                outputs.insert((out.workflow_id.clone(), out.output_key.clone()), out);
            }
        }

        let shared = Arc::new(Mutex::new(StoreShared {
            db,
            runs,
            dirty_run_ids: Vec::new(),
            last_accept_decision: None,
        }));
        Ok((
            Self {
                shared: Arc::clone(&shared),
                seq,
                definitions,
                gates,
                outputs,
            },
            shared,
        ))
    }

    fn mark_dirty(&self, run_id: &str) {
        let mut s = self.shared.lock().unwrap_or_else(|e| e.into_inner());
        if !s.dirty_run_ids.iter().any(|id| id == run_id) {
            s.dirty_run_ids.push(run_id.to_owned());
        }
    }

    pub(super) fn db(&self) -> Arc<DaemonDatabase> {
        Arc::clone(&self.shared.lock().unwrap_or_else(|e| e.into_inner()).db)
    }

    pub(super) fn open_gates_for_run(&self, run_id: &str) -> Vec<GateRecord> {
        self.gates
            .values()
            .filter(|g| g.run_id == run_id && g.status == GateStatus::Open)
            .cloned()
            .collect()
    }

    fn build_run_snapshot_from_request(
        &mut self,
        request: AcceptRunRequest,
        status: RunStatus,
    ) -> WorkflowRunSnapshot {
        let id = self.next_id("run");
        WorkflowRunSnapshot {
            id,
            workflow_id: request.workflow_id,
            status,
            paused_from_status: None,
            current_state: request.initial_state,
            subject_key: request.subject_key,
            subject_data: request.subject_data,
            inputs: request.inputs,
            event_payload: request.event_payload,
            event_prompt: request.event_prompt,
            attempts: Vec::new(),
            last_gate: None,
            terminal_reason: None,
            terminal_outputs: None,
            created_at_ms: request.now_ms,
            updated_at_ms: request.now_ms,
        }
    }
}

impl WorkflowStore for SqliteWorkflowStore {
    fn next_id(&mut self, prefix: &str) -> String {
        self.seq = self.seq.saturating_add(1);
        let db = self.db();
        let _ = meta_put(&db, KEY_SEQ.to_owned(), self.seq.to_string());
        format!("{prefix}_{:08}", self.seq)
    }

    fn accept_run(&mut self, request: AcceptRunRequest) -> Result<AcceptRunDecision, MachineError> {
        let active_existing = request.subject_key.as_deref().and_then(|sk| {
            let s = self.shared.lock().unwrap_or_else(|e| e.into_inner());
            s.runs
                .values()
                .filter(|r| {
                    r.workflow_id == request.workflow_id
                        && r.subject_key.as_deref() == Some(sk)
                        && !r.status.is_terminal()
                })
                .min_by_key(|r| (r.status == RunStatus::Queued, r.created_at_ms))
                .cloned()
        });

        let Some(existing) = active_existing else {
            let run = self.build_run_snapshot_from_request(request, RunStatus::Running);
            self.save_run(run.clone())?;
            self.shared
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .last_accept_decision = Some("started");
            return Ok(AcceptRunDecision::Started { run });
        };

        let policy = request.on_conflict.unwrap_or(SubjectConflictPolicy::Ignore);
        match policy {
            SubjectConflictPolicy::Ignore => {
                self.shared
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .last_accept_decision = Some("ignored");
                Ok(AcceptRunDecision::Ignored { existing })
            }
            SubjectConflictPolicy::Signal => {
                self.shared
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .last_accept_decision = Some("signal");
                Ok(AcceptRunDecision::Signal { existing })
            }
            SubjectConflictPolicy::Queue => {
                let run = self.build_run_snapshot_from_request(request, RunStatus::Queued);
                self.save_run(run.clone())?;
                self.shared
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .last_accept_decision = Some("queued");
                Ok(AcceptRunDecision::Queued { run })
            }
            SubjectConflictPolicy::CancelPrevious => {
                let now_ms = request.now_ms;
                let mut cancelled = existing;
                cancelled.status = RunStatus::Cancelled;
                cancelled.terminal_reason = Some("superseded_by_new_run".to_owned());
                cancelled.updated_at_ms = now_ms;
                self.cancel_run_gates(&cancelled.id);
                let run = self.build_run_snapshot_from_request(request, RunStatus::Running);

                let batch = vec![
                    (
                        format!("{KEY_RUN_PREFIX}{}", cancelled.id),
                        serde_json::to_string(&cancelled)
                            .map_err(|e| MachineError::Store(e.to_string()))?,
                    ),
                    (
                        format!("{KEY_RUN_PREFIX}{}", run.id),
                        serde_json::to_string(&run)
                            .map_err(|e| MachineError::Store(e.to_string()))?,
                    ),
                ];
                let db = self.db();
                meta_put_batch(&db, batch)?;
                {
                    let mut s = self.shared.lock().unwrap_or_else(|e| e.into_inner());
                    if !s.dirty_run_ids.iter().any(|id| id == &cancelled.id) {
                        s.dirty_run_ids.push(cancelled.id.clone());
                    }
                    if !s.dirty_run_ids.iter().any(|id| id == &run.id) {
                        s.dirty_run_ids.push(run.id.clone());
                    }
                    s.runs.insert(cancelled.id.clone(), cancelled.clone());
                    s.runs.insert(run.id.clone(), run.clone());
                    s.last_accept_decision = Some("replaced");
                }
                Ok(AcceptRunDecision::Replaced {
                    run,
                    cancelled: Box::new(cancelled),
                })
            }
        }
    }

    fn load_run(&self, run_id: &str) -> Option<WorkflowRunSnapshot> {
        self.shared
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .runs
            .get(run_id)
            .cloned()
    }

    fn save_run(&mut self, run: WorkflowRunSnapshot) -> Result<(), MachineError> {
        let key = format!("{KEY_RUN_PREFIX}{}", run.id);
        let json = serde_json::to_string(&run).map_err(|e| MachineError::Store(e.to_string()))?;
        let db = self.db();
        meta_put(&db, key, json)?;
        let mut s = self.shared.lock().unwrap_or_else(|e| e.into_inner());
        if !s.dirty_run_ids.iter().any(|id| id == &run.id) {
            s.dirty_run_ids.push(run.id.clone());
        }
        s.runs.insert(run.id.clone(), run);
        Ok(())
    }

    fn list_runs(&self, workflow_id: Option<&str>) -> Vec<WorkflowRunSnapshot> {
        let s = self.shared.lock().unwrap_or_else(|e| e.into_inner());
        let mut items: Vec<WorkflowRunSnapshot> = s
            .runs
            .values()
            .filter(|r| workflow_id.is_none_or(|id| r.workflow_id == id))
            .cloned()
            .collect();
        items.sort_by(|a, b| {
            b.updated_at_ms
                .cmp(&a.updated_at_ms)
                .then_with(|| b.id.cmp(&a.id))
        });
        items
    }

    fn dequeue_next_run(
        &mut self,
        workflow_id: &str,
        subject_key: &str,
    ) -> Option<WorkflowRunSnapshot> {
        let mut next = {
            let s = self.shared.lock().unwrap_or_else(|e| e.into_inner());
            s.runs
                .values()
                .filter(|r| {
                    r.workflow_id == workflow_id
                        && r.subject_key.as_deref() == Some(subject_key)
                        && r.status == RunStatus::Queued
                })
                .min_by_key(|r| (r.created_at_ms, r.id.clone()))
                .cloned()?
        };
        next.status = RunStatus::Running;
        if self.save_run(next.clone()).is_ok() {
            Some(next)
        } else {
            None
        }
    }

    fn open_gate(&mut self, gate: GateRecord) -> Result<(), MachineError> {
        let key = format!("{KEY_GATE_PREFIX}{}", gate.id);
        let json = serde_json::to_string(&gate).map_err(|e| MachineError::Store(e.to_string()))?;
        let db = self.db();
        meta_put(&db, key, json)?;
        self.mark_dirty(&gate.run_id);
        self.gates.insert(gate.id.clone(), gate);
        Ok(())
    }

    fn get_gate(&self, gate_id: &str) -> Option<GateRecord> {
        self.gates.get(gate_id).cloned()
    }

    fn update_gate(&mut self, gate: GateRecord) -> Result<(), MachineError> {
        let key = format!("{KEY_GATE_PREFIX}{}", gate.id);
        let json = serde_json::to_string(&gate).map_err(|e| MachineError::Store(e.to_string()))?;
        let db = self.db();
        meta_put(&db, key, json)?;
        self.mark_dirty(&gate.run_id);
        self.gates.insert(gate.id.clone(), gate);
        Ok(())
    }

    fn list_open_gates(&self, workflow_id: Option<&str>) -> Vec<GateRecord> {
        self.gates
            .values()
            .filter(|g| {
                g.status == GateStatus::Open && workflow_id.is_none_or(|id| g.workflow_id == id)
            })
            .cloned()
            .collect()
    }

    fn cancel_run_gates(&mut self, run_id: &str) {
        let mut updates = Vec::new();
        let mut changed_ids = Vec::new();
        for gate in self.gates.values() {
            if gate.run_id == run_id && gate.status == GateStatus::Open {
                let mut cancelled = gate.clone();
                cancelled.status = GateStatus::Cancelled;
                if let Ok(json) = serde_json::to_string(&cancelled) {
                    updates.push((format!("{KEY_GATE_PREFIX}{}", cancelled.id), json));
                    changed_ids.push(cancelled);
                }
            }
        }
        let db = self.db();
        if !updates.is_empty() && meta_put_batch(&db, updates).is_ok() {
            for gate in changed_ids {
                self.mark_dirty(&gate.run_id);
                self.gates.insert(gate.id.clone(), gate);
            }
        }
    }

    fn publish_output(&mut self, record: PublishedOutputRecord) {
        let key = output_meta_key(&record.workflow_id, &record.output_key);
        let db = self.db();
        if let Ok(json) = serde_json::to_string(&record)
            && meta_put(&db, key, json).is_ok()
        {
            self.outputs.insert(
                (record.workflow_id.clone(), record.output_key.clone()),
                record,
            );
        }
    }

    fn find_output(&self, workflow_id: &str, output_key: &str) -> Option<PublishedOutputRecord> {
        self.outputs
            .get(&(workflow_id.to_owned(), output_key.to_owned()))
            .cloned()
    }

    fn find_waiting_runs_for_output(&self, workflow_id: &str, output_key: &str) -> Vec<String> {
        let s = self.shared.lock().unwrap_or_else(|e| e.into_inner());
        s.runs
            .values()
            .filter(|r| {
                r.status == RunStatus::Waiting
                    && matches!(
                        r.attempts.last().and_then(|a| a.wait.as_ref()),
                        Some(WaitKind::WaitWorkflow {
                            workflow_id: wf,
                            output_key: ok,
                            ..
                        }) if wf == workflow_id && ok == output_key
                    )
            })
            .map(|r| r.id.clone())
            .collect()
    }

    fn find_expired_waits(&self, now_ms: u64) -> Vec<String> {
        let s = self.shared.lock().unwrap_or_else(|e| e.into_inner());
        s.runs
            .values()
            .filter(|r| {
                r.status == RunStatus::Waiting
                    && r.attempts
                        .last()
                        .and_then(|a| a.wait.as_ref())
                        .and_then(WaitKind::wake_at_ms)
                        .is_some_and(|wake| wake <= now_ms)
            })
            .map(|r| r.id.clone())
            .collect()
    }
}
