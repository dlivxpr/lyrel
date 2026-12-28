//! Single-threaded browser WebSocket transport for `wasm32-unknown-unknown` builds (ADR-0002 / STD-03).
//!
//! Provides `connect`, `send_rpc`, `send_notification`, and `disconnect` over `web_sys::WebSocket`
//! so the self-hosted NSH Web bundle connects directly to `/ws` without returning
//! `ERR_FEATURE_UNAVAILABLE_ON_PLATFORM`. Pure URL and envelope helpers are compiled on all targets
//! so native `cargo test` can lock down their contract.

use serde_json::{Value, json};

use crate::error::{CODE_INVALID_ARGUMENT, coded_error};

/// Normalizes a daemon endpoint URL to a WebSocket `/ws` URL.
pub fn normalize_ws_url(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(coded_error(
            CODE_INVALID_ARGUMENT,
            "host URL cannot be empty",
            false,
        ));
    }
    let converted = if let Some(rest) = trimmed.strip_prefix("http://") {
        format!("ws://{rest}")
    } else if let Some(rest) = trimmed.strip_prefix("https://") {
        format!("wss://{rest}")
    } else if trimmed.starts_with("ws://") || trimmed.starts_with("wss://") {
        trimmed.to_owned()
    } else {
        format!("ws://{trimmed}")
    };

    let (scheme_sep, after_scheme) = converted
        .find("://")
        .map(|i| (&converted[..i + 3], &converted[i + 3..]))
        .ok_or_else(|| coded_error(CODE_INVALID_ARGUMENT, "invalid WebSocket URL", false))?;

    let (base, query_and_frag) = match after_scheme.find(['?', '#']) {
        Some(idx) => (&after_scheme[..idx], &after_scheme[idx..]),
        None => (after_scheme, ""),
    };
    let trimmed_base = base.trim_end_matches('/');
    let with_path = if trimmed_base.contains('/') {
        trimmed_base.to_owned()
    } else {
        format!("{trimmed_base}/ws")
    };
    Ok(format!("{scheme_sep}{with_path}{query_and_frag}"))
}

/// Builds the initial Lyrel `/ws` `hello` handshake JSON payload.
pub fn build_hello_envelope(
    client_id: &str,
    protocol_version: u32,
    password: Option<&str>,
    invite: Option<&str>,
    device_public_key_b64: Option<&str>,
) -> Value {
    let mut hello = json!({
        "type": "hello",
        "protocolVersion": protocol_version,
        "clientId": client_id,
        "clientType": "browser",
        "capabilities": {
            "owned_subscriptions": true,
            "evolvable_hello_rejection": true,
        },
    });
    if let Some(pk) = device_public_key_b64.filter(|s| !s.is_empty()) {
        hello["device"] = json!({
            "alg": "ed25519",
            "publicKeyB64": pk,
            "label": "Lyrel NSH Client",
        });
    }
    if let Some(pw) = password.filter(|s| !s.is_empty()) {
        hello["auth"] = json!({
            "kind": "password",
            "password": pw,
        });
    }
    if let Some(inv) = invite.filter(|s| !s.is_empty()) {
        hello["invite"] = Value::String(inv.to_owned());
    }
    hello
}

/// Extracts `(server_id, subscription_ownership, server_info)` from a `server_info` envelope.
pub fn parse_server_info_summary(msg: &Value) -> Option<(String, String, Value)> {
    let msg_type = msg.get("type").and_then(Value::as_str)?;
    let candidate = if msg_type == "session" {
        msg.get("message")?
    } else {
        msg
    };
    let candidate_type = candidate.get("type").and_then(Value::as_str)?;
    let info = if candidate_type == "status"
        && candidate
            .get("payload")
            .and_then(|p| p.get("status"))
            .and_then(Value::as_str)
            == Some("server_info")
    {
        candidate.get("payload")?
    } else if candidate_type == "server_info" {
        candidate
    } else {
        return None;
    };
    let server_id = info
        .get("serverId")
        .or_else(|| info.get("payload").and_then(|p| p.get("serverId")))
        .and_then(Value::as_str)
        .unwrap_or("unknown")
        .to_owned();
    let ownership = info
        .get("subscriptionOwnership")
        .or_else(|| {
            info.get("payload")
                .and_then(|p| p.get("subscriptionOwnership"))
        })
        .and_then(Value::as_str)
        .unwrap_or("modern")
        .to_owned();
    Some((server_id, ownership, info.clone()))
}

/// Extracts the correlation `requestId` from an inbound session response or error envelope.
pub fn extract_session_request_id(inner: &Value) -> Option<String> {
    inner
        .get("requestId")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            inner
                .get("payload")
                .and_then(|p| p.get("requestId"))
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
        })
        .map(ToOwned::to_owned)
}

#[cfg(target_arch = "wasm32")]
pub mod client {
    use std::cell::{Cell, RefCell};
    use std::collections::HashMap;
    use std::future::Future;
    use std::pin::Pin;
    use std::rc::Rc;
    use std::task::{Context, Poll, Waker};

    use js_sys::ArrayBuffer;
    use lyrel_crypto::device_auth::{ed25519_public_key_b64, sign_device_auth};
    use lyrel_protocol::limits::WS_PROTOCOL_VERSION;
    use serde_json::{Value, json};
    use wasm_bindgen::JsCast;
    use wasm_bindgen::closure::Closure;
    use web_sys::{BinaryType, CloseEvent, ErrorEvent, MessageEvent, WebSocket};

    use super::{
        build_hello_envelope, extract_session_request_id, normalize_ws_url,
        parse_server_info_summary,
    };
    use crate::error::{CODE_INVALID_ARGUMENT, coded_error, connection_lost_error};

    /// Minimal single-threaded oneshot channel for `wasm32`.
    struct OneshotState<T> {
        value: Option<T>,
        waker: Option<Waker>,
        closed: bool,
    }

    struct LocalOneshotTx<T>(Rc<RefCell<OneshotState<T>>>);
    struct LocalOneshotRx<T>(Rc<RefCell<OneshotState<T>>>);

    fn local_oneshot<T>() -> (LocalOneshotTx<T>, LocalOneshotRx<T>) {
        let state = Rc::new(RefCell::new(OneshotState {
            value: None,
            waker: None,
            closed: false,
        }));
        (LocalOneshotTx(Rc::clone(&state)), LocalOneshotRx(state))
    }

    impl<T> LocalOneshotTx<T> {
        fn send(self, val: T) {
            let mut st = self.0.borrow_mut();
            if st.value.is_none() && !st.closed {
                st.value = Some(val);
                if let Some(w) = st.waker.take() {
                    w.wake();
                }
            }
        }
    }

    impl<T> Drop for LocalOneshotTx<T> {
        fn drop(&mut self) {
            let mut st = self.0.borrow_mut();
            st.closed = true;
            if let Some(w) = st.waker.take() {
                w.wake();
            }
        }
    }

    impl<T> Future for LocalOneshotRx<T> {
        type Output = Option<T>;
        fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
            let mut st = self.0.borrow_mut();
            if let Some(v) = st.value.take() {
                return Poll::Ready(Some(v));
            }
            if st.closed {
                return Poll::Ready(None);
            }
            st.waker = Some(cx.waker().clone());
            Poll::Pending
        }
    }

    /// Information learned once `/ws` completes `hello` -> `server_info`.
    #[derive(Clone)]
    pub struct WasmAdmittedSession {
        pub server_id: String,
        pub subscription_ownership: String,
        pub server_info: Value,
    }

    type PendingRpcMap = Rc<RefCell<HashMap<String, LocalOneshotTx<Result<Value, String>>>>>;

    /// Live browser WebSocket connection owned on the single Wasm thread.
    pub struct WasmHostConnection {
        host_id: String,
        ws: WebSocket,
        alive: Rc<Cell<bool>>,
        server_id: Rc<RefCell<String>>,
        next_req: Cell<u64>,
        pending: PendingRpcMap,
        _on_open: Closure<dyn FnMut()>,
        _on_message: Closure<dyn FnMut(MessageEvent)>,
        _on_error: Closure<dyn FnMut(ErrorEvent)>,
        _on_close: Closure<dyn FnMut(CloseEvent)>,
    }

    thread_local! {
        static WASM_CONNS: RefCell<HashMap<String, Rc<WasmHostConnection>>> =
            RefCell::new(HashMap::new());
    }

    fn set_timeout(ms: i32, f: impl FnOnce() + 'static) -> Option<i32> {
        let win = web_sys::window()?;
        let cb = Closure::once_into_js(f);
        win.set_timeout_with_callback_and_timeout_and_arguments_0(cb.as_ref().unchecked_ref(), ms)
            .ok()
    }

    fn clear_timeout(id: i32) {
        if let Some(win) = web_sys::window() {
            win.clear_timeout_with_handle(id);
        }
    }

    fn generate_seed_32() -> [u8; 32] {
        let mut seed = [0u8; 32];
        if let Some(crypto) = js_sys::global()
            .dyn_into::<js_sys::Object>()
            .ok()
            .and_then(|g| js_sys::Reflect::get(&g, &"crypto".into()).ok())
            .filter(|v| !v.is_undefined() && !v.is_null())
        {
            let arr = js_sys::Uint8Array::new_with_length(32);
            if let Ok(func) = js_sys::Reflect::get(&crypto, &"getRandomValues".into())
                && let Ok(f) = func.dyn_into::<js_sys::Function>()
                && f.call1(&crypto, &arr).is_ok()
            {
                arr.copy_to(&mut seed);
                return seed;
            }
        }
        for (i, b) in seed.iter_mut().enumerate() {
            *b = ((js_sys::Math::random() * 256.0) as u8).wrapping_add(i as u8);
        }
        seed
    }

    /// Opens a browser WebSocket connection, completes the Lyrel `/ws` handshake, and stores it
    /// under `host_id`.
    pub async fn connect_host<F>(
        host_id: &str,
        url: &str,
        password: Option<String>,
        invite: Option<String>,
        on_notification: F,
    ) -> Result<WasmAdmittedSession, String>
    where
        F: Fn(String, Value) + 'static,
    {
        let ws_url = normalize_ws_url(url)?;
        let ws = WebSocket::new(&ws_url).map_err(|err| {
            coded_error(
                CODE_INVALID_ARGUMENT,
                format!("failed to open WebSocket '{ws_url}': {err:?}"),
                true,
            )
        })?;
        ws.set_binary_type(BinaryType::Arraybuffer);

        let alive = Rc::new(Cell::new(false));
        let server_id = Rc::new(RefCell::new(host_id.to_owned()));
        let pending: PendingRpcMap = Rc::new(RefCell::new(HashMap::new()));
        let (open_tx, open_rx) = local_oneshot::<Result<(), String>>();
        let (admit_tx, admit_rx) = local_oneshot::<Result<WasmAdmittedSession, String>>();
        let open_tx = Rc::new(RefCell::new(Some(open_tx)));
        let admit_tx = Rc::new(RefCell::new(Some(admit_tx)));
        let key_seed = Rc::new(generate_seed_32());
        let daemon_pub_b64 = Rc::new(RefCell::new(String::new()));
        let client_id = format!("web_{}", host_id);

        let on_open_tx = Rc::clone(&open_tx);
        let on_open_alive = Rc::clone(&alive);
        let on_open = Closure::<dyn FnMut()>::new(move || {
            on_open_alive.set(true);
            if let Some(tx) = on_open_tx.borrow_mut().take() {
                tx.send(Ok(()));
            }
        });
        ws.set_onopen(Some(on_open.as_ref().unchecked_ref()));

        let on_err_open_tx = Rc::clone(&open_tx);
        let on_err_admit_tx = Rc::clone(&admit_tx);
        let on_err_sid = Rc::clone(&server_id);
        let on_error = Closure::<dyn FnMut(ErrorEvent)>::new(move |ev: ErrorEvent| {
            let msg = format!("WebSocket error: {}", ev.message());
            let err = connection_lost_error(&on_err_sid.borrow(), None, &msg);
            if let Some(tx) = on_err_open_tx.borrow_mut().take() {
                tx.send(Err(err.clone()));
            }
            if let Some(tx) = on_err_admit_tx.borrow_mut().take() {
                tx.send(Err(err));
            }
        });
        ws.set_onerror(Some(on_error.as_ref().unchecked_ref()));

        let on_close_alive = Rc::clone(&alive);
        let on_close_pending = Rc::clone(&pending);
        let on_close_open_tx = Rc::clone(&open_tx);
        let on_close_admit_tx = Rc::clone(&admit_tx);
        let on_close_sid = Rc::clone(&server_id);
        let on_close_host = host_id.to_owned();
        let on_close = Closure::<dyn FnMut(CloseEvent)>::new(move |ev: CloseEvent| {
            on_close_alive.set(false);
            let reason = if ev.reason().is_empty() {
                format!("WebSocket closed (code {})", ev.code())
            } else {
                format!("WebSocket closed ({}): {}", ev.code(), ev.reason())
            };
            let err = connection_lost_error(&on_close_sid.borrow(), None, &reason);
            if let Some(tx) = on_close_open_tx.borrow_mut().take() {
                tx.send(Err(err.clone()));
            }
            if let Some(tx) = on_close_admit_tx.borrow_mut().take() {
                tx.send(Err(err.clone()));
            }
            let drained: Vec<_> = on_close_pending.borrow_mut().drain().collect();
            for (_, tx) in drained {
                tx.send(Err(err.clone()));
            }
            WASM_CONNS.with(|m| {
                m.borrow_mut().remove(&on_close_host);
            });
        });
        ws.set_onclose(Some(on_close.as_ref().unchecked_ref()));

        let msg_ws = ws.clone();
        let msg_admit_tx = Rc::clone(&admit_tx);
        let msg_pending = Rc::clone(&pending);
        let msg_sid = Rc::clone(&server_id);
        let msg_seed = Rc::clone(&key_seed);
        let msg_daemon_pub = Rc::clone(&daemon_pub_b64);
        let msg_host = host_id.to_owned();
        let on_notification = Rc::new(on_notification);
        let on_message = Closure::<dyn FnMut(MessageEvent)>::new(move |ev: MessageEvent| {
            let text = if let Some(s) = ev.data().as_string() {
                s
            } else if ev.data().is_instance_of::<ArrayBuffer>() {
                // Binary frames are currently ignored on minimal wasm32 RPC path; keep connection alive.
                return;
            } else {
                return;
            };
            let Ok(val) = serde_json::from_str::<Value>(&text) else {
                return;
            };
            let top_type = val.get("type").and_then(Value::as_str).unwrap_or("");
            if top_type == "pong" {
                return;
            }
            if top_type == "hello.challenge" {
                let server_id_str = val
                    .get("serverId")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                let daemon_pk = val
                    .get("daemonPublicKeyB64")
                    .or_else(|| val.get("daemonPublicKey"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                let nonce = val
                    .get("nonce")
                    .or_else(|| val.get("challenge"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if !daemon_pk.is_empty() {
                    *msg_daemon_pub.borrow_mut() = daemon_pk.clone();
                }
                if !server_id_str.is_empty() {
                    *msg_sid.borrow_mut() = server_id_str.clone();
                }
                let sig = sign_device_auth(&msg_seed, &server_id_str, &daemon_pk, nonce);
                let proof = json!({
                    "type": "hello.proof",
                    "alg": "ed25519",
                    "signatureB64": sig,
                });
                let _ = msg_ws.send_with_str(&proof.to_string());
                return;
            }
            if top_type == "hello.rejected" {
                let code = val
                    .get("reason")
                    .or_else(|| val.get("code"))
                    .and_then(Value::as_str)
                    .unwrap_or("hello_rejected");
                let msg = val
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("Connection rejected");
                if let Some(tx) = msg_admit_tx.borrow_mut().take() {
                    tx.send(Err(coded_error(code, msg, false)));
                }
                return;
            }
            if let Some((sid, ownership, info)) = parse_server_info_summary(&val) {
                *msg_sid.borrow_mut() = sid.clone();
                if let Some(tx) = msg_admit_tx.borrow_mut().take() {
                    tx.send(Ok(WasmAdmittedSession {
                        server_id: sid,
                        subscription_ownership: ownership,
                        server_info: info,
                    }));
                }
                return;
            }
            let inner = if top_type == "session" {
                val.get("message").cloned().unwrap_or(val)
            } else {
                val
            };
            if let Some(req_id) = extract_session_request_id(&inner)
                && let Some(tx) = msg_pending.borrow_mut().remove(&req_id)
            {
                let inner_type = inner.get("type").and_then(Value::as_str).unwrap_or("");
                if inner_type == "error" || inner_type == "rpc.error" {
                    let payload = inner.get("payload").unwrap_or(&inner);
                    let code = payload
                        .get("code")
                        .and_then(Value::as_str)
                        .unwrap_or("rpc_error");
                    let message = payload
                        .get("message")
                        .and_then(Value::as_str)
                        .unwrap_or("RPC failed");
                    tx.send(Err(coded_error(code, message, false)));
                } else {
                    tx.send(Ok(inner));
                }
                return;
            }
            on_notification(msg_host.clone(), inner);
        });
        ws.set_onmessage(Some(on_message.as_ref().unchecked_ref()));

        // Wait for socket open with bounded timeout.
        let open_timer_tx = Rc::clone(&open_tx);
        let open_tid = set_timeout(10_000, move || {
            if let Some(tx) = open_timer_tx.borrow_mut().take() {
                tx.send(Err(coded_error(
                    "ETIMEDOUT",
                    "WebSocket open timed out",
                    true,
                )));
            }
        });
        let open_res = open_rx.await.unwrap_or_else(|| {
            Err(connection_lost_error(
                host_id,
                None,
                "WebSocket open aborted",
            ))
        });
        if let Some(tid) = open_tid {
            clear_timeout(tid);
        }
        if let Err(err) = open_res {
            let _ = ws.close();
            return Err(err);
        }

        // Send initial `hello`.
        let hello = build_hello_envelope(
            &client_id,
            WS_PROTOCOL_VERSION,
            password.as_deref(),
            invite.as_deref(),
            Some(&ed25519_public_key_b64(&key_seed)),
        );
        ws.send_with_str(&hello.to_string()).map_err(|err| {
            let _ = ws.close();
            connection_lost_error(host_id, None, format!("failed to send hello: {err:?}"))
        })?;

        // Wait for `server_info`.
        let admit_timer_tx = Rc::clone(&admit_tx);
        let admit_tid = set_timeout(12_000, move || {
            if let Some(tx) = admit_timer_tx.borrow_mut().take() {
                tx.send(Err(coded_error(
                    "ETIMEDOUT",
                    "WebSocket handshake timed out waiting for server_info",
                    true,
                )));
            }
        });
        let admitted = admit_rx.await.unwrap_or_else(|| {
            Err(connection_lost_error(
                host_id,
                None,
                "WebSocket handshake closed",
            ))
        })?;
        if let Some(tid) = admit_tid {
            clear_timeout(tid);
        }

        let conn = Rc::new(WasmHostConnection {
            host_id: host_id.to_owned(),
            ws,
            alive,
            server_id,
            next_req: Cell::new(1),
            pending,
            _on_open: on_open,
            _on_message: on_message,
            _on_error: on_error,
            _on_close: on_close,
        });
        WASM_CONNS.with(|m| {
            if let Some(old) = m.borrow_mut().insert(host_id.to_owned(), Rc::clone(&conn)) {
                let _ = old.ws.close();
            }
        });
        Ok(admitted)
    }

    /// Sends one correlated session RPC on the active `wasm32` connection.
    pub async fn send_rpc(
        host_id: &str,
        mut message: Value,
        _idempotent: bool,
        timeout_ms: u64,
    ) -> Result<Value, String> {
        let conn = WASM_CONNS
            .with(|m| m.borrow().get(host_id).cloned())
            .ok_or_else(|| connection_lost_error(host_id, None, "host is not connected"))?;
        if !conn.alive.get() {
            return Err(connection_lost_error(
                &conn.server_id.borrow(),
                None,
                "WebSocket connection is closed",
            ));
        }
        let req_id = match message.get("requestId").and_then(Value::as_str) {
            Some(existing) if !existing.is_empty() => existing.to_owned(),
            _ => {
                let n = conn.next_req.get();
                conn.next_req.set(n.wrapping_add(1));
                let generated = format!("wreq_{n}");
                if let Some(obj) = message.as_object_mut() {
                    obj.insert("requestId".to_owned(), Value::String(generated.clone()));
                }
                generated
            }
        };
        let (tx, rx) = local_oneshot::<Result<Value, String>>();
        conn.pending.borrow_mut().insert(req_id.clone(), tx);

        let envelope = json!({
            "type": "session",
            "message": message,
        });
        if let Err(err) = conn.ws.send_with_str(&envelope.to_string()) {
            conn.pending.borrow_mut().remove(&req_id);
            return Err(connection_lost_error(
                &conn.server_id.borrow(),
                Some(&req_id),
                format!("failed to send RPC: {err:?}"),
            ));
        }

        let pending_timeout = Rc::clone(&conn.pending);
        let req_id_timeout = req_id.clone();
        let tid = set_timeout(timeout_ms.min(i32::MAX as u64) as i32, move || {
            if let Some(tx) = pending_timeout.borrow_mut().remove(&req_id_timeout) {
                tx.send(Err(coded_error(
                    "RPC_TIMEOUT",
                    format!("RPC '{req_id_timeout}' timed out"),
                    true,
                )));
            }
        });
        let result = rx.await.unwrap_or_else(|| {
            Err(connection_lost_error(
                &conn.server_id.borrow(),
                Some(&req_id),
                "RPC channel closed",
            ))
        });
        if let Some(id) = tid {
            clear_timeout(id);
        }
        result
    }

    /// Sends a fire-and-forget session notification frame on the active `wasm32` connection.
    pub fn send_notification(host_id: &str, message: Value) -> Result<(), String> {
        let conn = WASM_CONNS
            .with(|m| m.borrow().get(host_id).cloned())
            .ok_or_else(|| connection_lost_error(host_id, None, "host is not connected"))?;
        if !conn.alive.get() {
            return Err(connection_lost_error(
                &conn.server_id.borrow(),
                None,
                "WebSocket connection is closed",
            ));
        }
        let envelope = json!({
            "type": "session",
            "message": message,
        });
        conn.ws.send_with_str(&envelope.to_string()).map_err(|err| {
            connection_lost_error(
                &conn.server_id.borrow(),
                None,
                format!("failed to send notification: {err:?}"),
            )
        })
    }

    /// Closes and removes the active `wasm32` connection for `host_id`.
    pub fn disconnect(host_id: &str) {
        if let Some(conn) = WASM_CONNS.with(|m| m.borrow_mut().remove(host_id)) {
            conn.alive.set(false);
            let drained: Vec<_> = conn.pending.borrow_mut().drain().collect();
            let err =
                connection_lost_error(&conn.server_id.borrow(), None, "disconnected by client");
            for (_, tx) in drained {
                tx.send(Err(err.clone()));
            }
            let _ = conn.ws.close();
            let _ = &conn.host_id;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_ws_url_converts_http_and_adds_ws_path() {
        assert_eq!(
            normalize_ws_url("http://127.0.0.1:6789").unwrap(),
            "ws://127.0.0.1:6789/ws"
        );
        assert_eq!(
            normalize_ws_url("https://lyrel.example.com/").unwrap(),
            "wss://lyrel.example.com/ws"
        );
        assert_eq!(
            normalize_ws_url("ws://127.0.0.1:6789/ws").unwrap(),
            "ws://127.0.0.1:6789/ws"
        );
        assert_eq!(
            normalize_ws_url("127.0.0.1:6789").unwrap(),
            "ws://127.0.0.1:6789/ws"
        );
        assert!(normalize_ws_url("   ").is_err());
    }

    #[test]
    fn parse_server_info_and_request_id_extract_wire_fields() {
        let info = json!({
            "type": "server_info",
            "serverId": "srv_web_1",
            "subscriptionOwnership": "connection",
            "features": { "workflows": true }
        });
        let (sid, own, raw) = parse_server_info_summary(&info).unwrap();
        assert_eq!(sid, "srv_web_1");
        assert_eq!(own, "connection");
        assert_eq!(raw["features"]["workflows"], true);

        let daemon_status = json!({
            "type": "session",
            "message": {
                "type": "status",
                "payload": {
                    "status": "server_info",
                    "serverId": "srv_real_1",
                    "subscriptionOwnership": "modern",
                    "features": { "workflows": true }
                }
            }
        });
        let (sid2, own2, raw2) = parse_server_info_summary(&daemon_status).unwrap();
        assert_eq!(sid2, "srv_real_1");
        assert_eq!(own2, "modern");
        assert_eq!(raw2["features"]["workflows"], true);

        let wrapped = json!({
            "type": "workspace.list.response",
            "payload": { "requestId": "wreq_42", "workspaces": [] }
        });
        assert_eq!(
            extract_session_request_id(&wrapped).as_deref(),
            Some("wreq_42")
        );
    }

    #[test]
    fn hello_and_proof_envelopes_decode_via_lyrel_protocol() {
        let hello = build_hello_envelope(
            "web_test",
            lyrel_protocol::limits::WS_PROTOCOL_VERSION,
            Some("secret-pw"),
            Some("inv-123"),
            Some("AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA="),
        );
        let decoded = lyrel_protocol::envelope::decode_inbound_envelope(&hello.to_string())
            .expect("hello envelope must match lyrel-protocol wire schema");
        assert!(matches!(
            decoded,
            lyrel_protocol::envelope::WsInboundEnvelope::Hello(_)
        ));

        let proof = json!({
            "type": "hello.proof",
            "alg": "ed25519",
            "signatureB64": "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA==",
        });
        let decoded_proof = lyrel_protocol::envelope::decode_inbound_envelope(&proof.to_string())
            .expect("hello.proof envelope must match lyrel-protocol wire schema");
        assert!(matches!(
            decoded_proof,
            lyrel_protocol::envelope::WsInboundEnvelope::HelloProof(_)
        ));
    }
}
