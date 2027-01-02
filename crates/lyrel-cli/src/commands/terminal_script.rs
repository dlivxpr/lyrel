//! `lyrel terminal` and `lyrel script` CLI subcommand handlers.

use std::path::Path;

use serde_json::json;

use crate::cli::{ScriptCommand, TerminalCommand};
use crate::commands::resolve_cwd_string;
use crate::daemon_rpc_client::{rpc_call, with_daemon_rpc};
use crate::exit_code::CliError;
use crate::output::OutputContext;

/// Dispatches `lyrel terminal` subcommands.
pub fn cmd_terminal(
    home: &Path,
    host: Option<&str>,
    command: &TerminalCommand,
    out: &OutputContext,
) -> Result<(), CliError> {
    match command {
        TerminalCommand::Ls(args) => {
            let mut msg = json!({ "type": "list_terminals_request" });
            if let Some(obj) = msg.as_object_mut() {
                if let Some(cwd) = &args.cwd {
                    obj.insert("cwd".to_owned(), json!(cwd));
                }
                if let Some(ws) = &args.workspace {
                    obj.insert("workspaceId".to_owned(), json!(ws));
                }
            }
            let resp = rpc_call(home, host, msg)?;
            let terminals = resp["terminals"].as_array().cloned().unwrap_or_default();
            let payload = json!({ "ok": true, "terminals": terminals });
            let quiet_ids: Vec<String> = terminals
                .iter()
                .filter_map(|t| {
                    t["id"]
                        .as_str()
                        .or_else(|| t["terminalId"].as_str())
                        .map(ToOwned::to_owned)
                })
                .collect();
            let rows: Vec<Vec<String>> = terminals
                .iter()
                .map(|t| {
                    let id = t["id"]
                        .as_str()
                        .or_else(|| t["terminalId"].as_str())
                        .unwrap_or("?")
                        .to_owned();
                    let name = t["name"].as_str().unwrap_or("").to_owned();
                    let cwd = t["cwd"].as_str().unwrap_or("").to_owned();
                    vec![id, name, cwd]
                })
                .collect();
            out.emit_list(
                &payload,
                &quiet_ids,
                &["TERMINAL ID", "NAME", "CWD"],
                &rows,
                "No terminals found.",
            );
            Ok(())
        }
        TerminalCommand::Create(args) => {
            let cwd = resolve_cwd_string(args.cwd.as_deref())?;
            let mut msg = json!({
                "type": "create_terminal_request",
                "cwd": cwd,
            });
            if let Some(obj) = msg.as_object_mut() {
                if let Some(ws) = &args.workspace {
                    obj.insert("workspaceId".to_owned(), json!(ws));
                }
                if let Some(n) = &args.name {
                    obj.insert("name".to_owned(), json!(n));
                }
                if let Some(a) = &args.agent {
                    obj.insert("agentId".to_owned(), json!(a));
                }
                if let Some(c) = &args.command {
                    obj.insert("command".to_owned(), json!(c));
                }
                if !args.arg.is_empty() {
                    obj.insert("args".to_owned(), json!(args.arg));
                }
            }
            let resp = rpc_call(home, host, msg)?;
            let payload = json!({ "ok": true, "terminal": resp["terminal"] });
            let id = resp["terminal"]["id"]
                .as_str()
                .or_else(|| resp["terminal"]["terminalId"].as_str())
                .unwrap_or("?");
            out.emit_single(&payload, Some(id), &format!("Created terminal {id}"));
            Ok(())
        }
        TerminalCommand::Kill(args) => {
            let resp = rpc_call(
                home,
                host,
                json!({
                    "type": "kill_terminal_request",
                    "terminalId": args.id,
                }),
            )?;
            let payload = json!({
                "ok": true,
                "terminalId": resp["terminalId"],
                "terminal": resp["terminal"],
            });
            out.emit_single(
                &payload,
                Some(&args.id),
                &format!("Killed terminal {}", args.id),
            );
            Ok(())
        }
        TerminalCommand::Capture(args) => {
            let mut msg = json!({
                "type": "capture_terminal_request",
                "terminalId": args.id,
                "stripAnsi": !args.raw,
            });
            if let Some(obj) = msg.as_object_mut() {
                if let Some(s) = args.start {
                    obj.insert("start".to_owned(), json!(s));
                }
                if let Some(e) = args.end {
                    obj.insert("end".to_owned(), json!(e));
                }
            }
            let resp = rpc_call(home, host, msg)?;
            let output = resp["output"].as_str().unwrap_or("");
            let payload = json!({
                "ok": true,
                "terminalId": args.id,
                "output": output,
            });
            out.emit_single(&payload, Some(&args.id), output);
            Ok(())
        }
        TerminalCommand::SendKeys(args) => {
            let mut data = args.keys.join(" ");
            if args.enter {
                data.push('\r');
            }
            if data.is_empty() {
                return Err(CliError::usage(
                    "INVALID_ARGS",
                    "keys input must not be empty",
                ));
            }
            with_daemon_rpc(home, host, move |mut client| async move {
                let res = client
                    .send_fire_and_forget(json!({
                        "type": "terminal_input",
                        "terminalId": args.id,
                        "message": {
                            "type": "input",
                            "data": data,
                        },
                    }))
                    .await;
                client.close().await;
                res
            })?;
            let payload = json!({ "ok": true, "terminalId": args.id, "sent": true });
            out.emit_single(
                &payload,
                Some(&args.id),
                &format!("Sent keys to terminal {}", args.id),
            );
            Ok(())
        }
    }
}

/// Dispatches `lyrel script` subcommands.
pub fn cmd_script(
    home: &Path,
    host: Option<&str>,
    command: &ScriptCommand,
    out: &OutputContext,
) -> Result<(), CliError> {
    match command {
        ScriptCommand::Ls(args) => {
            let resp = rpc_call(
                home,
                host,
                json!({
                    "type": "workspace.script.list.request",
                    "workspaceId": args.workspace,
                }),
            )?;
            let scripts = resp["scripts"].as_array().cloned().unwrap_or_default();
            let payload = json!({
                "ok": true,
                "workspaceId": args.workspace,
                "scripts": scripts,
            });
            let quiet_ids: Vec<String> = scripts
                .iter()
                .filter_map(|s| s["name"].as_str().map(ToOwned::to_owned))
                .collect();
            let rows: Vec<Vec<String>> = scripts
                .iter()
                .map(|s| {
                    vec![
                        s["name"].as_str().unwrap_or("?").to_owned(),
                        s["status"].as_str().unwrap_or("?").to_owned(),
                    ]
                })
                .collect();
            out.emit_list(
                &payload,
                &quiet_ids,
                &["NAME", "STATUS"],
                &rows,
                "No scripts found.",
            );
            Ok(())
        }
        ScriptCommand::Start(args) => {
            let resp = rpc_call(
                home,
                host,
                json!({
                    "type": "workspace.script.start.request",
                    "workspaceId": args.workspace,
                    "scriptName": args.name,
                }),
            )?;
            if resp["ok"].as_bool() == Some(false) {
                let err_msg = resp["error"].as_str().unwrap_or("failed to start script");
                return Err(CliError::from_daemon_code(
                    classify_script_error(err_msg),
                    err_msg,
                ));
            }
            let payload = json!({
                "ok": true,
                "workspaceId": args.workspace,
                "scriptName": args.name,
                "script": resp["script"],
            });
            out.emit_single(
                &payload,
                Some(&args.name),
                &format!("Started script '{}'", args.name),
            );
            Ok(())
        }
        ScriptCommand::Stop(args) => {
            let resp = rpc_call(
                home,
                host,
                json!({
                    "type": "workspace.script.stop.request",
                    "workspaceId": args.workspace,
                    "scriptName": args.name,
                }),
            )?;
            if resp["ok"].as_bool() == Some(false) {
                let err_msg = resp["error"].as_str().unwrap_or("failed to stop script");
                return Err(CliError::from_daemon_code(
                    classify_script_error(err_msg),
                    err_msg,
                ));
            }
            let payload = json!({
                "ok": true,
                "workspaceId": args.workspace,
                "scriptName": args.name,
                "script": resp["script"],
            });
            out.emit_single(
                &payload,
                Some(&args.name),
                &format!("Stopped script '{}'", args.name),
            );
            Ok(())
        }
    }
}

fn classify_script_error(msg: &str) -> &'static str {
    let lower = msg.to_ascii_lowercase();
    if lower.contains("workspace") && lower.contains("not found") {
        "workspace_not_found"
    } else if lower.contains("not found") {
        "script_not_found"
    } else {
        "script_error"
    }
}
