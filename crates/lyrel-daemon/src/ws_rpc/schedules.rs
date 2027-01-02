//! WebSocket RPC handlers for `schedule/*` messages.

use std::sync::Arc;

use lyrel_protocol::session::schedules::{ScheduleTarget, SchedulesInbound, SchedulesOutbound};
use serde_json::json;

use super::outbound_sender::{OutboundSender, send_rpc_error_pub, send_session_json_pub};
use crate::context::SharedDaemonState;
use crate::schedules::{CreateScheduleInput, ScheduleError, UpdateScheduleInput};

/// Handles all 9 `schedule/*` inbound variants from [`SchedulesInbound`].
pub(crate) fn handle_schedule_session_message(
    msg: SchedulesInbound,
    state: Arc<SharedDaemonState>,
    sender: OutboundSender,
) {
    match msg {
        SchedulesInbound::ScheduleCreate(req) => {
            let wire_tag = "schedule/create";
            let cadence = match req.parse_cadence() {
                Ok(c) => c,
                Err(err) => {
                    send_rpc_error_pub(
                        &sender,
                        &req.request_id,
                        Some(wire_tag),
                        "invalid_schedule",
                        &err.to_string(),
                    );
                    return;
                }
            };
            let target: ScheduleTarget = match serde_json::from_value(req.target.clone()) {
                Ok(t) => t,
                Err(err) => {
                    send_rpc_error_pub(
                        &sender,
                        &req.request_id,
                        Some(wire_tag),
                        "invalid_schedule",
                        &format!("invalid schedule target: {err}"),
                    );
                    return;
                }
            };
            let run_on_create = req.run_on_create == Some(true);
            let res = state.schedules.create(CreateScheduleInput {
                name: req.name,
                prompt: req.prompt,
                cadence,
                target,
                max_runs: req.max_runs,
                expires_at: req.expires_at,
                archive_on_finish: req.archive_on_finish,
            });
            match res {
                Ok(created) if run_on_create => {
                    let req_id = req.request_id;
                    let deduplicated = created.deduplicated;
                    let id = created.record.id.clone();
                    let fallback = created.record;
                    tokio::spawn(async move {
                        let (schedule, run) = match state.schedules.run_once(&id).await {
                            Ok(r) => (r.record, Some(r.run)),
                            Err(_) => (fallback, None),
                        };
                        send_session_json_pub(
                            &sender,
                            &SchedulesOutbound::ScheduleCreateResponse {
                                payload: json!({
                                    "requestId": req_id,
                                    "schedule": schedule,
                                    "deduplicated": deduplicated,
                                    "run": run,
                                }),
                            },
                        );
                    });
                }
                Ok(created) => {
                    send_session_json_pub(
                        &sender,
                        &SchedulesOutbound::ScheduleCreateResponse {
                            payload: json!({
                                "requestId": req.request_id,
                                "schedule": created.record,
                                "deduplicated": created.deduplicated,
                            }),
                        },
                    );
                }
                Err(err) => send_schedule_error(&sender, &req.request_id, wire_tag, err),
            }
        }
        SchedulesInbound::ScheduleList(req) => match state.schedules.list() {
            Ok(schedules) => {
                send_session_json_pub(
                    &sender,
                    &SchedulesOutbound::ScheduleListResponse {
                        payload: json!({
                            "requestId": req.request_id,
                            "schedules": schedules,
                        }),
                    },
                );
            }
            Err(err) => send_schedule_error(&sender, &req.request_id, "schedule/list", err),
        },
        SchedulesInbound::ScheduleInspect(req) => match state.schedules.inspect(&req.schedule_id) {
            Ok(schedule) => {
                send_session_json_pub(
                    &sender,
                    &SchedulesOutbound::ScheduleInspectResponse {
                        payload: json!({
                            "requestId": req.request_id,
                            "schedule": schedule,
                        }),
                    },
                );
            }
            Err(err) => send_schedule_error(&sender, &req.request_id, "schedule/inspect", err),
        },
        SchedulesInbound::ScheduleLogs(req) => match state.schedules.logs(&req.schedule_id) {
            Ok(logs) => {
                send_session_json_pub(
                    &sender,
                    &SchedulesOutbound::ScheduleLogsResponse {
                        payload: json!({
                            "requestId": req.request_id,
                            "scheduleId": req.schedule_id,
                            "logs": logs,
                        }),
                    },
                );
            }
            Err(err) => send_schedule_error(&sender, &req.request_id, "schedule/logs", err),
        },
        SchedulesInbound::SchedulePause(req) => match state.schedules.pause(&req.schedule_id) {
            Ok(schedule) => {
                send_session_json_pub(
                    &sender,
                    &SchedulesOutbound::SchedulePauseResponse {
                        payload: json!({
                            "requestId": req.request_id,
                            "schedule": schedule,
                        }),
                    },
                );
            }
            Err(err) => send_schedule_error(&sender, &req.request_id, "schedule/pause", err),
        },
        SchedulesInbound::ScheduleResume(req) => match state.schedules.resume(&req.schedule_id) {
            Ok(schedule) => {
                send_session_json_pub(
                    &sender,
                    &SchedulesOutbound::ScheduleResumeResponse {
                        payload: json!({
                            "requestId": req.request_id,
                            "schedule": schedule,
                        }),
                    },
                );
            }
            Err(err) => send_schedule_error(&sender, &req.request_id, "schedule/resume", err),
        },
        SchedulesInbound::ScheduleDelete(req) => match state.schedules.delete(&req.schedule_id) {
            Ok(deleted) => {
                send_session_json_pub(
                    &sender,
                    &SchedulesOutbound::ScheduleDeleteResponse {
                        payload: json!({
                            "requestId": req.request_id,
                            "scheduleId": req.schedule_id,
                            "deleted": deleted,
                        }),
                    },
                );
            }
            Err(err) => send_schedule_error(&sender, &req.request_id, "schedule/delete", err),
        },
        SchedulesInbound::ScheduleRunOnce(req) => {
            tokio::spawn(async move {
                match state.schedules.run_once(&req.schedule_id).await {
                    Ok(res) => {
                        send_session_json_pub(
                            &sender,
                            &SchedulesOutbound::ScheduleRunOnceResponse {
                                payload: json!({
                                    "requestId": req.request_id,
                                    "schedule": res.record,
                                    "run": res.run,
                                }),
                            },
                        );
                    }
                    Err(err) => {
                        send_schedule_error(&sender, &req.request_id, "schedule/run-once", err);
                    }
                }
            });
        }
        SchedulesInbound::ScheduleUpdate(req) => {
            let cadence = match req.parse_cadence() {
                Ok(c) => c,
                Err(err) => {
                    send_rpc_error_pub(
                        &sender,
                        &req.request_id,
                        Some("schedule/update"),
                        "invalid_schedule",
                        &err.to_string(),
                    );
                    return;
                }
            };
            let res = state.schedules.update(
                &req.schedule_id,
                UpdateScheduleInput {
                    name: req.name,
                    prompt: req.prompt,
                    cadence,
                    new_agent_config: req.new_agent_config,
                    max_runs: req.max_runs,
                    expires_at: req.expires_at,
                    archive_on_finish: req.archive_on_finish,
                    clear_max_runs: false,
                    clear_expires_at: false,
                },
            );
            match res {
                Ok(schedule) => {
                    send_session_json_pub(
                        &sender,
                        &SchedulesOutbound::ScheduleUpdateResponse {
                            payload: json!({
                                "requestId": req.request_id,
                                "schedule": schedule,
                            }),
                        },
                    );
                }
                Err(err) => send_schedule_error(&sender, &req.request_id, "schedule/update", err),
            }
        }
    }
}

fn send_schedule_error(
    sender: &OutboundSender,
    request_id: &str,
    wire_tag: &str,
    err: ScheduleError,
) {
    send_rpc_error_pub(
        sender,
        request_id,
        Some(wire_tag),
        err.code(),
        &err.to_string(),
    );
}
