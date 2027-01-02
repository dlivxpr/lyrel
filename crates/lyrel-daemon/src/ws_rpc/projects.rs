//! WebSocket RPC handlers for project registry management and project icons.

use std::sync::Arc;

use lyrel_protocol::session::projects::{ProjectsInbound, ProjectsOutbound};
use serde_json::{Value, json};

use super::outbound_sender::{OutboundSender, send_rpc_error, send_session_json};
use crate::context::SharedDaemonState;

pub(crate) fn handle_projects_message(
    msg: ProjectsInbound,
    state: &Arc<SharedDaemonState>,
    sender: &OutboundSender,
) {
    match msg {
        ProjectsInbound::ProjectListRequest(req) => {
            let cursor_gen = req
                .sync
                .as_ref()
                .and_then(|s| s.get("generation"))
                .and_then(Value::as_str);
            let after_seq = req
                .sync
                .as_ref()
                .and_then(|s| s.get("afterSeq"))
                .and_then(Value::as_u64);
            let snapshot: Vec<Value> = state
                .projects
                .list()
                .into_iter()
                .filter_map(|p| serde_json::to_value(p).ok())
                .collect();
            let synced = state
                .directory_sync
                .synchronize_projects(&snapshot, cursor_gen, after_seq);
            send_session_json(
                sender,
                &ProjectsOutbound::ProjectListResponse {
                    payload: json!({
                        "requestId": req.request_id,
                        "projects": synced.projects,
                        "sync": synced.sync,
                    }),
                },
            );
        }
        ProjectsInbound::ProjectAddRequest(req) => {
            let state = Arc::clone(state);
            let sender = sender.clone();
            let request_id = req.request_id;
            let cwd = req.cwd;
            tokio::spawn(async move {
                let state_blocking = Arc::clone(&state);
                let res = tokio::task::spawn_blocking(move || {
                    state_blocking
                        .projects
                        .add_or_open(std::path::Path::new(&cwd))
                })
                .await;
                match res {
                    Ok(Ok(project)) => {
                        state.git_root_watcher.watch_project_root(
                            &project.project_id,
                            std::path::Path::new(&project.root_path),
                        );
                        if let Ok(val) = serde_json::to_value(&project) {
                            state
                                .directory_sync
                                .sequence_project_change(Some(val), &project.project_id);
                        }
                        send_session_json(
                            &sender,
                            &ProjectsOutbound::ProjectAddResponse {
                                payload: json!({
                                    "requestId": request_id,
                                    "project": project,
                                }),
                            },
                        );
                    }
                    Ok(Err(err)) => send_rpc_error(
                        &sender,
                        &request_id,
                        Some("project.add.request"),
                        "invalid_directory",
                        &err.to_string(),
                    ),
                    Err(join_err) => send_rpc_error(
                        &sender,
                        &request_id,
                        Some("project.add.request"),
                        "internal_error",
                        &join_err.to_string(),
                    ),
                }
            });
        }
        ProjectsInbound::OpenProjectRequest(req) => {
            let state = Arc::clone(state);
            let sender = sender.clone();
            let request_id = req.request_id;
            let cwd = req.cwd;
            tokio::spawn(async move {
                let state_blocking = Arc::clone(&state);
                let res = tokio::task::spawn_blocking(move || {
                    state_blocking
                        .projects
                        .add_or_open(std::path::Path::new(&cwd))
                })
                .await;
                match res {
                    Ok(Ok(project)) => {
                        state.git_root_watcher.watch_project_root(
                            &project.project_id,
                            std::path::Path::new(&project.root_path),
                        );
                        if let Ok(val) = serde_json::to_value(&project) {
                            state
                                .directory_sync
                                .sequence_project_change(Some(val), &project.project_id);
                        }
                        send_session_json(
                            &sender,
                            &ProjectsOutbound::OpenProjectResponse {
                                payload: json!({
                                    "requestId": request_id,
                                    "project": project,
                                }),
                            },
                        );
                    }
                    Ok(Err(err)) => send_rpc_error(
                        &sender,
                        &request_id,
                        Some("open_project_request"),
                        "invalid_directory",
                        &err.to_string(),
                    ),
                    Err(join_err) => send_rpc_error(
                        &sender,
                        &request_id,
                        Some("open_project_request"),
                        "internal_error",
                        &join_err.to_string(),
                    ),
                }
            });
        }
        ProjectsInbound::ProjectRenameRequest(req) => {
            match state.projects.rename(&req.project_id, req.custom_name) {
                Ok(project) => {
                    if let Ok(val) = serde_json::to_value(&project) {
                        state
                            .directory_sync
                            .sequence_project_change(Some(val), &project.project_id);
                    }
                    send_session_json(
                        sender,
                        &ProjectsOutbound::ProjectRenameResponse {
                            payload: json!({
                                "requestId": req.request_id,
                                "project": project,
                            }),
                        },
                    );
                }
                Err(err) => send_rpc_error(
                    sender,
                    &req.request_id,
                    Some("project.rename.request"),
                    "project_not_found",
                    &err.to_string(),
                ),
            }
        }
        ProjectsInbound::ProjectIconSetRequest(req) => {
            let state = Arc::clone(state);
            let sender = sender.clone();
            let request_id = req.request_id;
            let project_id = req.project_id;
            let source = req.source;
            tokio::spawn(async move {
                let res = tokio::task::spawn_blocking(move || {
                    handle_project_icon_set(&state, &project_id, &source)
                })
                .await;
                match res {
                    Ok(Ok(project)) => {
                        send_session_json(
                            &sender,
                            &ProjectsOutbound::ProjectIconSetResponse {
                                payload: json!({
                                    "requestId": request_id,
                                    "project": project,
                                }),
                            },
                        );
                    }
                    Ok(Err((code, msg))) => send_rpc_error(
                        &sender,
                        &request_id,
                        Some("project.icon.set.request"),
                        code,
                        &msg,
                    ),
                    Err(join_err) => send_rpc_error(
                        &sender,
                        &request_id,
                        Some("project.icon.set.request"),
                        "internal_error",
                        &join_err.to_string(),
                    ),
                }
            });
        }
        ProjectsInbound::ProjectIconGetRequest(req) => {
            let state = Arc::clone(state);
            let sender = sender.clone();
            let request_id = req.request_id;
            let project_id = req.project_id;
            tokio::spawn(async move {
                let res = tokio::task::spawn_blocking(move || {
                    state.projects.read_custom_icon(&project_id)
                })
                .await;
                match res {
                    Ok(Ok(Some(icon))) => {
                        use base64::Engine as _;
                        let encoded = base64::engine::general_purpose::STANDARD.encode(&icon.bytes);
                        send_session_json(
                            &sender,
                            &ProjectsOutbound::ProjectIconGetResponse {
                                payload: json!({
                                    "requestId": request_id,
                                    "icon": {
                                        "fileName": icon.file_name,
                                        "extension": icon.extension,
                                        "mimeType": icon.mime_type,
                                        "dataBase64": encoded,
                                    },
                                }),
                            },
                        );
                    }
                    Ok(Ok(None)) => {
                        send_session_json(
                            &sender,
                            &ProjectsOutbound::ProjectIconGetResponse {
                                payload: json!({
                                    "requestId": request_id,
                                    "icon": Value::Null,
                                }),
                            },
                        );
                    }
                    Ok(Err(err)) => {
                        let code = match err {
                            crate::projects::ProjectError::NotFound(_) => "project_not_found",
                            crate::projects::ProjectError::InvalidIcon(_) => "invalid_project_icon",
                            _ => "project_icon_read_failed",
                        };
                        send_rpc_error(
                            &sender,
                            &request_id,
                            Some("project.icon.get.request"),
                            code,
                            &err.to_string(),
                        );
                    }
                    Err(join_err) => send_rpc_error(
                        &sender,
                        &request_id,
                        Some("project.icon.get.request"),
                        "internal_error",
                        &join_err.to_string(),
                    ),
                }
            });
        }
        ProjectsInbound::ProjectRemoveRequest(req) => {
            match state.projects.remove(&req.project_id) {
                Ok(removed) => {
                    if removed {
                        state.git_root_watcher.unwatch_project(&req.project_id);
                        state
                            .directory_sync
                            .sequence_project_change(None, &req.project_id);
                    }
                    send_session_json(
                        sender,
                        &ProjectsOutbound::ProjectRemoveResponse {
                            payload: json!({
                                "requestId": req.request_id,
                                "removed": removed,
                            }),
                        },
                    );
                }
                Err(err) => send_rpc_error(
                    sender,
                    &req.request_id,
                    Some("project.remove.request"),
                    "project_remove_failed",
                    &err.to_string(),
                ),
            }
        }
        ProjectsInbound::ReadProjectConfigRequest(req) => {
            let sender = sender.clone();
            tokio::spawn(async move {
                let req_id = req.request_id;
                let repo_root_str = req.repo_root;
                let repo_for_task = repo_root_str.clone();
                let res = tokio::task::spawn_blocking(move || {
                    crate::project_config::read_project_config(std::path::Path::new(&repo_for_task))
                })
                .await;
                match res {
                    Ok(Ok(loaded)) => {
                        let payload =
                            lyrel_protocol::session::projects::ReadProjectConfigPayload::Ok {
                                request_id: req_id,
                                repo_root: repo_root_str,
                                ok: true,
                                config: Box::new(loaded.config),
                                revision: loaded.revision,
                                has_uncommitted_worktree_setup_changes: Some(
                                    loaded.has_uncommitted_worktree_setup_changes,
                                ),
                            };
                        send_session_json(
                            &sender,
                            &ProjectsOutbound::ReadProjectConfigResponse { payload },
                        );
                    }
                    Ok(Err(error)) => {
                        let payload =
                            lyrel_protocol::session::projects::ReadProjectConfigPayload::Err {
                                request_id: req_id,
                                repo_root: repo_root_str,
                                ok: false,
                                error,
                            };
                        send_session_json(
                            &sender,
                            &ProjectsOutbound::ReadProjectConfigResponse { payload },
                        );
                    }
                    Err(join_err) => send_rpc_error(
                        &sender,
                        &req_id,
                        Some("project.config.read.request"),
                        "internal_error",
                        &join_err.to_string(),
                    ),
                }
            });
        }
        ProjectsInbound::WriteProjectConfigRequest(req) => {
            let sender = sender.clone();
            tokio::spawn(async move {
                let req_id = req.request_id;
                let repo_root_str = req.repo_root;
                let repo_for_task = repo_root_str.clone();
                let config = req.config;
                let expected_revision = req.expected_revision;
                let res = tokio::task::spawn_blocking(move || {
                    crate::project_config::write_project_config(
                        std::path::Path::new(&repo_for_task),
                        &config,
                        expected_revision.as_ref(),
                    )
                })
                .await;
                match res {
                    Ok(Ok(saved)) => {
                        let payload =
                            lyrel_protocol::session::projects::WriteProjectConfigPayload::Ok {
                                request_id: req_id,
                                repo_root: repo_root_str,
                                ok: true,
                                config: Box::new(saved.config),
                                revision: saved.revision,
                                has_uncommitted_worktree_setup_changes: Some(
                                    saved.has_uncommitted_worktree_setup_changes,
                                ),
                            };
                        send_session_json(
                            &sender,
                            &ProjectsOutbound::WriteProjectConfigResponse { payload },
                        );
                    }
                    Ok(Err(error)) => {
                        let payload =
                            lyrel_protocol::session::projects::WriteProjectConfigPayload::Err {
                                request_id: req_id,
                                repo_root: repo_root_str,
                                ok: false,
                                error,
                            };
                        send_session_json(
                            &sender,
                            &ProjectsOutbound::WriteProjectConfigResponse { payload },
                        );
                    }
                    Err(join_err) => send_rpc_error(
                        &sender,
                        &req_id,
                        Some("project.config.write.request"),
                        "internal_error",
                        &join_err.to_string(),
                    ),
                }
            });
        }
        ProjectsInbound::ProjectCreateDirectoryRequest(req) => {
            let state = Arc::clone(state);
            let sender = sender.clone();
            let request_id = req.request_id;
            let parent_path = req.parent_path;
            let name = req.name;
            let trimmed_name = name.trim();
            if trimmed_name.is_empty()
                || trimmed_name == "."
                || trimmed_name == ".."
                || trimmed_name.contains('/')
                || trimmed_name.contains('\\')
                || trimmed_name.chars().any(char::is_control)
            {
                send_rpc_error(
                    &sender,
                    &request_id,
                    Some("project.create_directory.request"),
                    "invalid_argument",
                    "Directory name must be a single path segment without slashes or traversal",
                );
                return;
            }
            let dir_name = trimmed_name.to_owned();
            tokio::spawn(async move {
                let state_blocking = Arc::clone(&state);
                let res = tokio::task::spawn_blocking(move || -> Result<_, String> {
                    let parent = std::path::PathBuf::from(parent_path.trim());
                    if !parent.is_dir() {
                        return Err(format!(
                            "Parent directory does not exist: {}",
                            parent.display()
                        ));
                    }
                    let target = parent.join(&dir_name);
                    std::fs::create_dir_all(&target).map_err(|e| e.to_string())?;
                    state_blocking
                        .projects
                        .add_or_open(&target)
                        .map_err(|e| e.to_string())
                })
                .await;
                match res {
                    Ok(Ok(project)) => {
                        state.git_root_watcher.watch_project_root(
                            &project.project_id,
                            std::path::Path::new(&project.root_path),
                        );
                        if let Ok(val) = serde_json::to_value(&project) {
                            state
                                .directory_sync
                                .sequence_project_change(Some(val), &project.project_id);
                        }
                        send_session_json(
                            &sender,
                            &ProjectsOutbound::ProjectCreateDirectoryResponse {
                                payload: json!({
                                    "requestId": request_id,
                                    "project": project,
                                }),
                            },
                        );
                    }
                    Ok(Err(err)) => send_rpc_error(
                        &sender,
                        &request_id,
                        Some("project.create_directory.request"),
                        "invalid_directory",
                        &err,
                    ),
                    Err(join_err) => send_rpc_error(
                        &sender,
                        &request_id,
                        Some("project.create_directory.request"),
                        "internal_error",
                        &join_err.to_string(),
                    ),
                }
            });
        }
        ProjectsInbound::ProjectGithubCloneRequest(req) => {
            let state = Arc::clone(state);
            let sender = sender.clone();
            let request_id = req.request_id;
            let repo = req.repo.trim().to_owned();
            let target_directory = req.target_directory.trim().to_owned();
            let clone_protocol = req.clone_protocol.unwrap_or_else(|| "https".to_owned());
            if repo.is_empty()
                || repo.starts_with('-')
                || repo.chars().any(char::is_control)
                || target_directory.is_empty()
                || target_directory.chars().any(char::is_control)
            {
                send_rpc_error(
                    &sender,
                    &request_id,
                    Some("project.github.clone.request"),
                    "invalid_argument",
                    "Repository and targetDirectory are required and must be valid",
                );
                return;
            }
            let clone_url = if repo.starts_with("https://")
                || repo.starts_with("http://")
                || repo.starts_with("git@")
                || repo.starts_with("ssh://")
            {
                repo.clone()
            } else if clone_protocol.eq_ignore_ascii_case("ssh") {
                format!("git@github.com:{repo}.git")
            } else {
                format!("https://github.com/{repo}.git")
            };
            tokio::spawn(async move {
                let target_path = std::path::PathBuf::from(&target_directory);
                if let Some(parent) = target_path.parent()
                    && !parent.as_os_str().is_empty()
                {
                    let _ = std::fs::create_dir_all(parent);
                }
                let output =
                    tokio::process::Command::new(crate::git_cli::resolved_git_executable())
                        .arg("clone")
                        .arg("--")
                        .arg(&clone_url)
                        .arg(&target_path)
                        .env("GIT_TERMINAL_PROMPT", "0")
                        .output()
                        .await;
                match output {
                    Ok(out) if out.status.success() => {
                        let state_blocking = Arc::clone(&state);
                        let target_for_add = target_path.clone();
                        let res = tokio::task::spawn_blocking(move || {
                            state_blocking.projects.add_or_open(&target_for_add)
                        })
                        .await;
                        match res {
                            Ok(Ok(project)) => {
                                state.git_root_watcher.watch_project_root(
                                    &project.project_id,
                                    std::path::Path::new(&project.root_path),
                                );
                                if let Ok(val) = serde_json::to_value(&project) {
                                    state
                                        .directory_sync
                                        .sequence_project_change(Some(val), &project.project_id);
                                }
                                send_session_json(
                                    &sender,
                                    &ProjectsOutbound::ProjectGithubCloneResponse {
                                        payload: json!({
                                            "requestId": request_id,
                                            "project": project,
                                        }),
                                    },
                                );
                            }
                            Ok(Err(err)) => send_rpc_error(
                                &sender,
                                &request_id,
                                Some("project.github.clone.request"),
                                "invalid_directory",
                                &err.to_string(),
                            ),
                            Err(join_err) => send_rpc_error(
                                &sender,
                                &request_id,
                                Some("project.github.clone.request"),
                                "internal_error",
                                &join_err.to_string(),
                            ),
                        }
                    }
                    Ok(out) => {
                        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_owned();
                        send_rpc_error(
                            &sender,
                            &request_id,
                            Some("project.github.clone.request"),
                            "clone_failed",
                            if stderr.is_empty() {
                                "git clone failed"
                            } else {
                                &stderr
                            },
                        );
                    }
                    Err(err) => send_rpc_error(
                        &sender,
                        &request_id,
                        Some("project.github.clone.request"),
                        "clone_failed",
                        &err.to_string(),
                    ),
                }
            });
        }
        other => {
            send_rpc_error(
                sender,
                "",
                Some(other.wire_type()),
                "not_implemented",
                "Operation not implemented",
            );
        }
    }
}

fn handle_project_icon_set(
    state: &SharedDaemonState,
    project_id: &str,
    source: &Value,
) -> Result<crate::projects::ProjectRecord, (&'static str, String)> {
    use base64::Engine as _;

    let map_err = |err: crate::projects::ProjectError| {
        let code = match err {
            crate::projects::ProjectError::NotFound(_) => "project_not_found",
            crate::projects::ProjectError::InvalidIcon(_) => "invalid_project_icon",
            _ => "project_icon_write_failed",
        };
        (code, err.to_string())
    };

    if source.is_null()
        || source
            .get("kind")
            .and_then(Value::as_str)
            .is_some_and(|k| k == "clear" || k == "none")
    {
        return state
            .projects
            .clear_custom_icon(project_id)
            .map_err(map_err);
    }

    let extension = source
        .get("extension")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            (
                "invalid_project_icon",
                "icon extension is required".to_owned(),
            )
        })?;
    let encoded = source
        .get("dataBase64")
        .or_else(|| source.get("base64"))
        .and_then(Value::as_str)
        .ok_or_else(|| {
            (
                "invalid_project_icon",
                "icon dataBase64 is required".to_owned(),
            )
        })?;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(encoded.trim())
        .map_err(|e| {
            (
                "invalid_project_icon",
                format!("invalid base64 icon data: {e}"),
            )
        })?;

    let updated = state
        .projects
        .set_custom_icon(project_id, extension, &bytes)
        .map_err(map_err)?;
    if let Ok(val) = serde_json::to_value(&updated) {
        state
            .directory_sync
            .sequence_project_change(Some(val), &updated.project_id);
    }
    Ok(updated)
}
