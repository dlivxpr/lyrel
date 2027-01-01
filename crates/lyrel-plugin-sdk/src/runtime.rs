//! Plugin server trait and synchronous stdio/IPC event loop.

use std::fmt;
use std::io::{self, Read, Write};
use std::path::PathBuf;

use bytes::Bytes;
use lyrel_protocol::binary::plugin::PluginFrame;
use serde_json::Value;

use crate::context::{HandshakeState, LyrelHandle, PluginContext};
use crate::extensions::{
    AGENT_TOOL_RPC_PREFIX, AgentToolResult, PluginRegistration,
};
use crate::frame::{IpcFrame, IpcFrameError, read_ipc_frame, write_ipc_frame};
use crate::hooks::{HookDecision, PluginHookName};
use crate::protocol::{
    IpcControlMessage, PLUGIN_IPC_PROTOCOL_VERSION, PluginSdkError, PluginSettingsState, RpcCaller,
};

/// Errors returned by [`PluginServer::serve`] and [`PluginServer::run_stdio`].
#[derive(Debug)]
pub enum SdkError {
    /// Framing, JSON, or binary protocol error.
    Frame(IpcFrameError),
    /// Handshake failed or host sent an unexpected message before handshake completed.
    Handshake(String),
}

impl fmt::Display for SdkError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Frame(err) => write!(f, "{err}"),
            Self::Handshake(msg) => write!(f, "plugin handshake error: {msg}"),
        }
    }
}

impl std::error::Error for SdkError {}

impl From<IpcFrameError> for SdkError {
    fn from(err: IpcFrameError) -> Self {
        Self::Frame(err)
    }
}

/// Core trait implemented by a Lyrel server-side plugin.
pub trait PluginHandler {
    /// Returns the plugin's semantic version string.
    fn version(&self) -> &str;

    /// Returns the plugin's declared RPC methods, subscriptions, hooks, and extension points.
    fn registration(&self) -> PluginRegistration;

    /// Called once after `HostReady { accepted: true }` completes handshake.
    fn on_ready<W: Write>(&mut self, _ctx: &mut PluginContext<'_, W>) -> Result<(), IpcFrameError> {
        Ok(())
    }

    /// Called when the host pushes updated settings (`ready` or `invalid`).
    fn on_settings_updated<W: Write>(
        &mut self,
        _ctx: &mut PluginContext<'_, W>,
        _settings: &PluginSettingsState,
    ) -> Result<(), IpcFrameError> {
        Ok(())
    }

    /// Handles a JSON RPC invocation.
    fn invoke<W: Write>(
        &mut self,
        _ctx: &mut PluginContext<'_, W>,
        method: &str,
        _input: Option<Value>,
        _caller: &RpcCaller,
    ) -> Result<Value, PluginSdkError> {
        Err(PluginSdkError::new(
            "method_not_found",
            format!("unknown RPC method '{method}'"),
        ))
    }

    /// Handles a top-level raw binary RPC invocation (`0x22 Input` → `0x21 Output`).
    fn invoke_binary<W: Write>(
        &mut self,
        _ctx: &mut PluginContext<'_, W>,
        method: &str,
        _payload: Bytes,
    ) -> Result<Bytes, PluginSdkError> {
        Err(PluginSdkError::new(
            "method_not_found",
            format!("unknown binary RPC method '{method}'"),
        ))
    }

    /// Handles a new exclusive RPC subscription request.
    fn subscribe<W: Write>(
        &mut self,
        _ctx: &mut PluginContext<'_, W>,
        _subscription_id: &str,
        method: &str,
        _input: Option<Value>,
        _caller: &RpcCaller,
    ) -> Result<(), PluginSdkError> {
        Err(PluginSdkError::new(
            "subscription_not_found",
            format!("unknown subscription method '{method}'"),
        ))
    }

    /// Handles host cancellation of an active subscription.
    fn unsubscribe<W: Write>(
        &mut self,
        _ctx: &mut PluginContext<'_, W>,
        _subscription_id: &str,
    ) -> Result<(), IpcFrameError> {
        Ok(())
    }

    /// Handles a registered lifecycle hook invocation.
    fn on_hook<W: Write>(
        &mut self,
        _ctx: &mut PluginContext<'_, W>,
        _hook: PluginHookName,
        _payload: Value,
    ) -> Result<HookDecision, PluginSdkError> {
        Ok(HookDecision::Continue)
    }

    /// Handles an agent tool invocation (`__lyrel.agent_tool.<name>`).
    fn invoke_agent_tool<W: Write>(
        &mut self,
        _ctx: &mut PluginContext<'_, W>,
        tool_name: &str,
        _input: Value,
        _caller: &RpcCaller,
    ) -> Result<AgentToolResult, PluginSdkError> {
        Err(PluginSdkError::new(
            "tool_not_found",
            format!("unknown agent tool '{tool_name}'"),
        ))
    }
}

/// Synchronous plugin subprocess runner bound to a [`PluginHandler`].
pub struct PluginServer<H: PluginHandler> {
    handler: H,
}

impl<H: PluginHandler> PluginServer<H> {
    /// Creates a new server wrapping `handler`.
    pub fn new(handler: H) -> Self {
        Self { handler }
    }

    /// Runs the plugin loop over process stdin/stdout until EOF or graceful `Shutdown`.
    pub fn run_stdio(&mut self) -> Result<(), SdkError> {
        let stdin = io::stdin();
        let stdout = io::stdout();
        let mut reader = stdin.lock();
        let mut writer = stdout.lock();
        self.serve(&mut reader, &mut writer)
    }

    /// Runs the plugin loop over any `Read`/`Write` pair (including in-process loopback tests).
    pub fn serve<R: Read, W: Write>(
        &mut self,
        reader: &mut R,
        writer: &mut W,
    ) -> Result<(), SdkError> {
        let mut state = self.perform_handshake(reader, writer)?;
        {
            let mut ctx = make_ctx(writer, &state);
            self.handler.on_ready(&mut ctx)?;
        }

        while let Some(frame) = read_ipc_frame(reader)? {
            match frame {
                IpcFrame::Control(msg) => {
                    let keep_running = self.handle_control(msg, &mut state, writer)?;
                    if !keep_running {
                        break;
                    }
                }
                IpcFrame::Binary(PluginFrame::Input {
                    request_id,
                    method,
                    payload,
                    ..
                }) => {
                    let result = {
                        let mut ctx = make_ctx(writer, &state);
                        self.handler.invoke_binary(&mut ctx, &method, payload)
                    };
                    match result {
                        Ok(out_bytes) => {
                            write_ipc_frame(
                                writer,
                                &IpcFrame::Binary(PluginFrame::Output {
                                    request_id,
                                    payload: out_bytes,
                                }),
                            )?;
                        }
                        Err(err) => {
                            write_ipc_frame(
                                writer,
                                &IpcFrame::Control(IpcControlMessage::RpcInvokeResponse {
                                    request_id,
                                    result: None,
                                    binary: false,
                                    error: Some(err),
                                }),
                            )?;
                        }
                    }
                }
                IpcFrame::Binary(other) => {
                    return Err(SdkError::Handshake(format!(
                        "unexpected binary frame sent to plugin: {other:?}"
                    )));
                }
            }
        }
        Ok(())
    }

    fn perform_handshake<R: Read, W: Write>(
        &mut self,
        reader: &mut R,
        writer: &mut W,
    ) -> Result<HandshakeState, SdkError> {
        let first = read_ipc_frame(reader)?
            .ok_or_else(|| SdkError::Handshake("EOF before HostHello".to_owned()))?;
        let IpcFrame::Control(IpcControlMessage::HostHello {
            protocol_version,
            host,
            data_dir,
            plugin_id,
            service_account,
            settings,
            ..
        }) = first
        else {
            return Err(SdkError::Handshake("expected HostHello frame".to_owned()));
        };
        if protocol_version != PLUGIN_IPC_PROTOCOL_VERSION {
            return Err(SdkError::Handshake(format!(
                "unsupported IPC protocol version {protocol_version} (expected {PLUGIN_IPC_PROTOCOL_VERSION})"
            )));
        }

        let plugin_hello = IpcControlMessage::PluginHello {
            protocol_version: PLUGIN_IPC_PROTOCOL_VERSION,
            plugin_id: plugin_id.clone(),
            version: self.handler.version().to_owned(),
            registration: self.handler.registration(),
        };
        write_ipc_frame(writer, &IpcFrame::Control(plugin_hello))?;

        let ready = read_ipc_frame(reader)?
            .ok_or_else(|| SdkError::Handshake("EOF before HostReady".to_owned()))?;
        let IpcFrame::Control(IpcControlMessage::HostReady { accepted, reason }) = ready else {
            return Err(SdkError::Handshake("expected HostReady frame".to_owned()));
        };
        if !accepted {
            return Err(SdkError::Handshake(
                reason.unwrap_or_else(|| "host rejected handshake".to_owned()),
            ));
        }

        Ok(HandshakeState {
            host,
            data_dir: PathBuf::from(data_dir),
            plugin_id,
            service_account,
            settings,
        })
    }

    fn handle_control<W: Write>(
        &mut self,
        msg: IpcControlMessage,
        state: &mut HandshakeState,
        writer: &mut W,
    ) -> Result<bool, SdkError> {
        match msg {
            IpcControlMessage::SettingsUpdated { state: new_state } => {
                state.settings = new_state.clone();
                let mut ctx = make_ctx(writer, state);
                self.handler.on_settings_updated(&mut ctx, &new_state)?;
            }
            IpcControlMessage::RpcInvokeRequest {
                request_id,
                method,
                input,
                caller,
            } => {
                let res = {
                    let mut ctx = make_ctx(writer, state);
                    if let Some(tool_name) = method.strip_prefix(AGENT_TOOL_RPC_PREFIX) {
                        self.handler
                            .invoke_agent_tool(
                                &mut ctx,
                                tool_name,
                                input.unwrap_or(Value::Null),
                                &caller,
                            )
                            .and_then(|tool_res| {
                                serde_json::to_value(tool_res).map_err(|err| {
                                    PluginSdkError::new("encode_error", err.to_string())
                                })
                            })
                    } else {
                        self.handler.invoke(&mut ctx, &method, input, &caller)
                    }
                };
                let resp = match res {
                    Ok(value) => IpcControlMessage::RpcInvokeResponse {
                        request_id,
                        result: Some(value),
                        binary: false,
                        error: None,
                    },
                    Err(err) => IpcControlMessage::RpcInvokeResponse {
                        request_id,
                        result: None,
                        binary: false,
                        error: Some(err),
                    },
                };
                write_ipc_frame(writer, &IpcFrame::Control(resp))?;
            }
            IpcControlMessage::RpcSubscribeRequest {
                request_id,
                subscription_id,
                method,
                input,
                caller,
            } => {
                let res = {
                    let mut ctx = make_ctx(writer, state);
                    self.handler
                        .subscribe(&mut ctx, &subscription_id, &method, input, &caller)
                };
                let resp = match res {
                    Ok(()) => IpcControlMessage::RpcSubscribeResponse {
                        request_id,
                        subscription_id,
                        ok: true,
                        error: None,
                    },
                    Err(err) => IpcControlMessage::RpcSubscribeResponse {
                        request_id,
                        subscription_id,
                        ok: false,
                        error: Some(err),
                    },
                };
                write_ipc_frame(writer, &IpcFrame::Control(resp))?;
            }
            IpcControlMessage::RpcUnsubscribe { subscription_id } => {
                let mut ctx = make_ctx(writer, state);
                self.handler.unsubscribe(&mut ctx, &subscription_id)?;
            }
            IpcControlMessage::HookInvokeRequest {
                request_id,
                hook,
                payload,
            } => {
                let res = {
                    let mut ctx = make_ctx(writer, state);
                    self.handler.on_hook(&mut ctx, hook, payload)
                };
                let resp = match res {
                    Ok(decision) => IpcControlMessage::HookInvokeResponse {
                        request_id,
                        decision,
                        error: None,
                    },
                    Err(err) => IpcControlMessage::HookInvokeResponse {
                        request_id,
                        decision: HookDecision::Continue,
                        error: Some(err),
                    },
                };
                write_ipc_frame(writer, &IpcFrame::Control(resp))?;
            }
            IpcControlMessage::Shutdown { .. } => {
                write_ipc_frame(writer, &IpcFrame::Control(IpcControlMessage::ShutdownAck))?;
                return Ok(false);
            }
            other => {
                return Err(SdkError::Handshake(format!(
                    "unexpected host control message: {other:?}"
                )));
            }
        }
        Ok(true)
    }
}

fn make_ctx<'w, W: Write>(writer: &'w mut W, state: &'w HandshakeState) -> PluginContext<'w, W> {
    PluginContext {
        host: &state.host,
        data_dir: &state.data_dir,
        plugin_id: &state.plugin_id,
        service_account: &state.service_account,
        lyrel: LyrelHandle::new(writer, &state.plugin_id, &state.settings),
    }
}
