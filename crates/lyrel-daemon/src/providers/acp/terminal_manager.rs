//! ACP-managed terminal subprocess lifecycle manager.

use std::collections::HashMap;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::AsyncReadExt;
use tokio::process::{Child, Command};
use tokio::sync::Notify;
use uuid::Uuid;

use super::ndjson_transport::*;
use super::vendor_specs::TerminalExitStatus;

pub(super) struct ManagedTerminal {
    pub(super) output: Arc<Mutex<(Vec<u8>, bool)>>,
    pub(super) exit_status: Arc<Mutex<TerminalExitStatus>>,
    pub(super) exit_notify: Arc<Notify>,
    pub(super) child: Arc<tokio::sync::Mutex<Option<Child>>>,
    pub(super) output_limit: usize,
}

#[derive(Default)]
pub(super) struct AcpTerminalManager {
    pub(super) terminals: tokio::sync::Mutex<HashMap<String, Arc<ManagedTerminal>>>,
}

impl AcpTerminalManager {
    pub(super) async fn create(&self, params: &Value, default_cwd: &str) -> Result<Value, String> {
        let command = params
            .get("command")
            .and_then(Value::as_str)
            .ok_or_else(|| "terminal/create missing 'command'".to_owned())?;
        let args: Vec<String> = params
            .get("args")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(ToOwned::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        let cwd = params
            .get("cwd")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(default_cwd);
        let output_limit = params
            .get("outputByteLimit")
            .and_then(Value::as_u64)
            .map(|v| (v as usize).min(DEFAULT_ACP_TERMINAL_OUTPUT_LIMIT))
            .unwrap_or(DEFAULT_ACP_TERMINAL_OUTPUT_LIMIT);

        let mut cmd = Command::new(command);
        cmd.args(&args)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        if !cwd.trim().is_empty() {
            cmd.current_dir(cwd);
        }
        if let Some(env_arr) = params.get("env").and_then(Value::as_array) {
            for entry in env_arr {
                if let (Some(name), Some(value)) = (
                    entry.get("name").and_then(Value::as_str),
                    entry.get("value").and_then(Value::as_str),
                ) {
                    cmd.env(name, value);
                }
            }
        } else if let Some(env_obj) = params.get("env").and_then(Value::as_object) {
            for (k, v) in env_obj {
                if let Some(s) = v.as_str() {
                    cmd.env(k, s);
                }
            }
        }

        let mut child = cmd
            .spawn()
            .map_err(|err| format!("failed to spawn terminal command '{command}': {err}"))?;
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        let output = Arc::new(Mutex::new((Vec::<u8>::new(), false)));
        let exit_status = Arc::new(Mutex::new(None));
        let exit_notify = Arc::new(Notify::new());
        let child_arc = Arc::new(tokio::sync::Mutex::new(Some(child)));

        for stream in [
            stdout.map(|s| Box::new(s) as Box<dyn tokio::io::AsyncRead + Unpin + Send>),
            stderr.map(|s| Box::new(s) as Box<dyn tokio::io::AsyncRead + Unpin + Send>),
        ]
        .into_iter()
        .flatten()
        {
            let out = Arc::clone(&output);
            tokio::spawn(async move {
                let mut reader = stream;
                let mut buf = [0u8; 4096];
                loop {
                    match reader.read(&mut buf).await {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            let mut guard = out.lock().unwrap_or_else(|e| e.into_inner());
                            guard.0.extend_from_slice(&buf[..n]);
                            if guard.0.len() > output_limit {
                                let excess = guard.0.len() - output_limit;
                                guard.0.drain(..excess);
                                guard.1 = true;
                            }
                        }
                    }
                }
            });
        }

        let child_wait = Arc::clone(&child_arc);
        let status_wait = Arc::clone(&exit_status);
        let notify_wait = Arc::clone(&exit_notify);
        tokio::spawn(async move {
            loop {
                let status_opt = {
                    let mut guard = child_wait.lock().await;
                    match guard.as_mut() {
                        Some(c) => match c.try_wait() {
                            Ok(Some(st)) => {
                                guard.take();
                                Some(st)
                            }
                            Ok(None) => None,
                            Err(_) => {
                                guard.take();
                                None
                            }
                        },
                        None => break,
                    }
                };
                if let Some(st) = status_opt {
                    #[cfg(unix)]
                    let signal = {
                        use std::os::unix::process::ExitStatusExt;
                        st.signal().map(|s| s.to_string())
                    };
                    #[cfg(not(unix))]
                    let signal: Option<String> = None;
                    *status_wait.lock().unwrap_or_else(|e| e.into_inner()) =
                        Some((st.code(), signal));
                    notify_wait.notify_waiters();
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            notify_wait.notify_waiters();
        });

        let terminal_id = format!("term_{}", Uuid::new_v4().simple());
        self.terminals.lock().await.insert(
            terminal_id.clone(),
            Arc::new(ManagedTerminal {
                output,
                exit_status,
                exit_notify,
                child: child_arc,
                output_limit,
            }),
        );
        Ok(json!({ "terminalId": terminal_id }))
    }

    pub(super) async fn output(&self, params: &Value) -> Result<Value, String> {
        let tid = params
            .get("terminalId")
            .and_then(Value::as_str)
            .ok_or_else(|| "terminal/output missing 'terminalId'".to_owned())?;
        let term = self
            .terminals
            .lock()
            .await
            .get(tid)
            .cloned()
            .ok_or_else(|| format!("unknown terminalId '{tid}'"))?;
        let (raw, truncated) = {
            let guard = term.output.lock().unwrap_or_else(|e| e.into_inner());
            let slice = if guard.0.len() > term.output_limit {
                &guard.0[guard.0.len() - term.output_limit..]
            } else {
                &guard.0[..]
            };
            (String::from_utf8_lossy(slice).into_owned(), guard.1)
        };
        let exit_status = term
            .exit_status
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
            .map(|(code, signal)| json!({ "exitCode": code, "signal": signal }));
        let mut resp = json!({
            "output": raw,
            "truncated": truncated,
        });
        if let Some(st) = exit_status {
            resp["exitStatus"] = st;
        }
        Ok(resp)
    }

    pub(super) async fn wait_for_exit(&self, params: &Value) -> Result<Value, String> {
        let tid = params
            .get("terminalId")
            .and_then(Value::as_str)
            .ok_or_else(|| "terminal/wait_for_exit missing 'terminalId'".to_owned())?;
        let term = self
            .terminals
            .lock()
            .await
            .get(tid)
            .cloned()
            .ok_or_else(|| format!("unknown terminalId '{tid}'"))?;
        loop {
            let notified = term.exit_notify.notified();
            if let Some((code, signal)) = term
                .exit_status
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone()
            {
                return Ok(json!({ "exitCode": code, "signal": signal }));
            }
            notified.await;
        }
    }

    pub(super) async fn kill(&self, params: &Value) -> Result<Value, String> {
        let tid = params
            .get("terminalId")
            .and_then(Value::as_str)
            .ok_or_else(|| "terminal/kill missing 'terminalId'".to_owned())?;
        let term = self
            .terminals
            .lock()
            .await
            .get(tid)
            .cloned()
            .ok_or_else(|| format!("unknown terminalId '{tid}'"))?;
        if let Some(mut child) = term.child.lock().await.take() {
            let _ = child.kill().await;
            let status = child.wait().await.ok();
            #[cfg(unix)]
            let signal = status.as_ref().and_then(|st| {
                use std::os::unix::process::ExitStatusExt;
                st.signal().map(|s| s.to_string())
            });
            #[cfg(not(unix))]
            let signal: Option<String> = None;
            let code = status.and_then(|st| st.code());
            *term.exit_status.lock().unwrap_or_else(|e| e.into_inner()) = Some((code, signal));
            term.exit_notify.notify_waiters();
        }
        Ok(json!({}))
    }

    pub(super) async fn release(&self, params: &Value) -> Result<Value, String> {
        let tid = params
            .get("terminalId")
            .and_then(Value::as_str)
            .ok_or_else(|| "terminal/release missing 'terminalId'".to_owned())?;
        if let Some(term) = self.terminals.lock().await.remove(tid)
            && let Some(mut child) = term.child.lock().await.take()
        {
            let _ = child.kill().await;
            let _ = child.wait().await;
        }
        Ok(json!({}))
    }

    pub(super) async fn close_all(&self) {
        let drained: Vec<_> = self
            .terminals
            .lock()
            .await
            .drain()
            .map(|(_, t)| t)
            .collect();
        for term in drained {
            if let Some(mut child) = term.child.lock().await.take() {
                let _ = child.kill().await;
                let _ = child.wait().await;
            }
        }
    }
}

// ── Provider Spec & Vendor Specialization Hooks ──────────────────────────────
