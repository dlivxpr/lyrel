//! Browser automation command dispatch, CDP invocations, and DOM script builders.

#![cfg(target_os = "windows")]

use nsh_platform_windows::ComponentContext;
use serde_json::{Value, json};
use webview2_com::Microsoft::Web::WebView2::Win32::{
    ICoreWebView2, ICoreWebView2_2, ICoreWebView2_13, ICoreWebView2Profile2,
};
use webview2_com::{
    CallDevToolsProtocolMethodCompletedHandler, ClearBrowsingDataCompletedHandler,
    ExecuteScriptCompletedHandler, take_pwstr,
};
use windows::core::{BOOL, HSTRING, Interface, PCWSTR, PWSTR};

use super::windows_compositor::BrowserInner;
use crate::browser_rpc::{
    KeyEventSource, decode_cdp_screenshot_result, decode_execute_script_result,
    is_allowed_navigation_scheme,
};

impl BrowserInner {
    pub(super) fn handle_command(&self, name: &str, args: &Value) {
        let request_id = args.get("requestId").and_then(Value::as_str).unwrap_or("");
        let browser_id = args
            .get("browserId")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_owned();
        match name {
            "navigate" => {
                let Some(url) = args.get("url").and_then(Value::as_str) else {
                    emit_cmd_err(
                        &self.ctx,
                        request_id,
                        "navigate",
                        "invalid_browser_url",
                        "navigate requires a string 'url'",
                    );
                    return;
                };
                if !is_allowed_navigation_scheme(url) {
                    self.ctx.emit(
                        "blockedNavigation",
                        json!({
                            "url": url,
                            "reason": "disallowed_url_scheme",
                            "profileId": self.profile_id.borrow().clone()
                        }),
                    );
                    emit_cmd_err(
                        &self.ctx,
                        request_id,
                        "navigate",
                        "invalid_browser_url",
                        "Browser navigation only supports http, https, or about:blank URLs.",
                    );
                    return;
                }
                self.navigate(url);
                emit_cmd_ok(
                    &self.ctx,
                    request_id,
                    "navigate",
                    json!({
                        "command": "navigate",
                        "browserId": browser_id,
                        "url": url,
                    }),
                );
            }
            "back" => {
                let Some(wv) = self.webview.borrow().as_ref().cloned() else {
                    emit_cmd_err(
                        &self.ctx,
                        request_id,
                        "back",
                        "browser_tab_not_ready",
                        "WebView2 instance is not ready",
                    );
                    return;
                };
                let (can_back, _) = read_history_flags(&wv);
                if !can_back && !request_id.starts_with("ui-") {
                    emit_cmd_err(
                        &self.ctx,
                        request_id,
                        "back",
                        "browser_denied",
                        "There is nothing to go back to.",
                    );
                    return;
                }
                let res = unsafe { wv.GoBack() };
                if res.is_ok() {
                    emit_cmd_ok(
                        &self.ctx,
                        request_id,
                        "back",
                        json!({ "command": "back", "browserId": browser_id }),
                    );
                } else {
                    emit_cmd_err(
                        &self.ctx,
                        request_id,
                        "back",
                        "browser_automation_failed",
                        "GoBack failed",
                    );
                }
            }
            "forward" => {
                let Some(wv) = self.webview.borrow().as_ref().cloned() else {
                    emit_cmd_err(
                        &self.ctx,
                        request_id,
                        "forward",
                        "browser_tab_not_ready",
                        "WebView2 instance is not ready",
                    );
                    return;
                };
                let (_, can_fwd) = read_history_flags(&wv);
                if !can_fwd && !request_id.starts_with("ui-") {
                    emit_cmd_err(
                        &self.ctx,
                        request_id,
                        "forward",
                        "browser_denied",
                        "There is nothing to go forward to.",
                    );
                    return;
                }
                let res = unsafe { wv.GoForward() };
                if res.is_ok() {
                    emit_cmd_ok(
                        &self.ctx,
                        request_id,
                        "forward",
                        json!({ "command": "forward", "browserId": browser_id }),
                    );
                } else {
                    emit_cmd_err(
                        &self.ctx,
                        request_id,
                        "forward",
                        "browser_automation_failed",
                        "GoForward failed",
                    );
                }
            }
            "reload" => {
                let Some(wv) = self.webview.borrow().as_ref().cloned() else {
                    emit_cmd_err(
                        &self.ctx,
                        request_id,
                        "reload",
                        "browser_tab_not_ready",
                        "WebView2 instance is not ready",
                    );
                    return;
                };
                let res = unsafe { wv.Reload() };
                if res.is_ok() {
                    emit_cmd_ok(
                        &self.ctx,
                        request_id,
                        "reload",
                        json!({ "command": "reload", "browserId": browser_id }),
                    );
                } else {
                    emit_cmd_err(
                        &self.ctx,
                        request_id,
                        "reload",
                        "browser_automation_failed",
                        "Reload failed",
                    );
                }
            }
            "stop" => {
                let Some(wv) = self.webview.borrow().as_ref().cloned() else {
                    emit_cmd_err(
                        &self.ctx,
                        request_id,
                        "stop",
                        "browser_tab_not_ready",
                        "WebView2 instance is not ready",
                    );
                    return;
                };
                let _ = unsafe { wv.Stop() };
                let (can_back, can_fwd) = read_history_flags(&wv);
                self.ctx.emit(
                    "navigationStateChange",
                    json!({
                        "url": read_source_url(&wv),
                        "loading": false,
                        "canGoBack": can_back,
                        "canGoForward": can_fwd,
                        "profileId": self.profile_id.borrow().clone()
                    }),
                );
                emit_cmd_ok(
                    &self.ctx,
                    request_id,
                    "stop",
                    json!({ "command": "stop", "browserId": browser_id }),
                );
            }
            "clearProfileData" => {
                let Some(wv) = self.webview.borrow().as_ref().cloned() else {
                    emit_cmd_err(
                        &self.ctx,
                        request_id,
                        "clearProfileData",
                        "browser_tab_not_ready",
                        "WebView2 instance is not ready",
                    );
                    return;
                };
                if let Ok(wv13) = wv.cast::<ICoreWebView2_13>()
                    && let Ok(profile) = unsafe { wv13.Profile() }
                    && let Ok(profile2) = profile.cast::<ICoreWebView2Profile2>()
                {
                    let ctx = self.ctx.clone();
                    let req = request_id.to_owned();
                    let handler = ClearBrowsingDataCompletedHandler::create(Box::new(move |res| {
                        ctx.emit(
                            "commandResult",
                            json!({
                                "requestId": req,
                                "command": "clearProfileData",
                                "ok": res.is_ok()
                            }),
                        );
                        Ok(())
                    }));
                    unsafe {
                        let _ = profile2.ClearBrowsingDataAll(&handler);
                    }
                } else {
                    emit_cmd_err(
                        &self.ctx,
                        request_id,
                        "clearProfileData",
                        "browser_unsupported",
                        "WebView2 profile clearing interface unavailable",
                    );
                }
            }
            "keypress" => {
                // Strictly scoped to this target WebView via CDP; marked source="agent".
                let Some(wv) = self.webview.borrow().as_ref().cloned() else {
                    emit_cmd_err(
                        &self.ctx,
                        request_id,
                        "keypress",
                        "browser_tab_not_ready",
                        "WebView2 instance is not ready",
                    );
                    return;
                };
                let key = args.get("key").and_then(Value::as_str).unwrap_or("");
                let ref_opt = args.get("ref").and_then(Value::as_str);
                let modifiers = parse_cdp_modifiers(args.get("modifiers"));
                let ctx = self.ctx.clone();
                let req = request_id.to_owned();
                let key_owned = key.to_owned();
                let bid = browser_id.clone();

                let dispatch_key = move |wv: ICoreWebView2| {
                    let Ok(wv2) = wv.cast::<ICoreWebView2_2>() else {
                        emit_cmd_err(
                            &ctx,
                            &req,
                            "keypress",
                            "browser_unsupported",
                            "WebView2 CDP interface unavailable",
                        );
                        return;
                    };
                    let down_params = json!({
                        "type": "keyDown",
                        "key": key_owned,
                        "modifiers": modifiers,
                    })
                    .to_string();
                    let up_params = json!({
                        "type": "keyUp",
                        "key": key_owned,
                        "modifiers": modifiers,
                    })
                    .to_string();
                    let method = HSTRING::from("Input.dispatchKeyEvent");
                    let down_w = HSTRING::from(down_params);
                    let ctx_d = ctx.clone();
                    let req_d = req.clone();
                    let key_d = key_owned.clone();
                    let bid_d = bid.clone();
                    let wv2_up = wv2.clone();
                    let handler = CallDevToolsProtocolMethodCompletedHandler::create(Box::new(
                        move |res, _| {
                            if res.is_err() {
                                ctx_d.emit(
                                    "commandResult",
                                    json!({
                                        "requestId": req_d,
                                        "command": "keypress",
                                        "source": KeyEventSource::Agent.as_str(),
                                        "ok": false,
                                        "error": { "code": "browser_automation_failed", "message": "keyDown failed" }
                                    }),
                                );
                                return Ok(());
                            }
                            let up_method = HSTRING::from("Input.dispatchKeyEvent");
                            let up_w = HSTRING::from(up_params.as_str());
                            let ctx_up = ctx_d.clone();
                            let req_up = req_d.clone();
                            let key_up = key_d.clone();
                            let bid_up = bid_d.clone();
                            let up_handler = CallDevToolsProtocolMethodCompletedHandler::create(
                                Box::new(move |up_res, _| {
                                    if up_res.is_ok() {
                                        ctx_up.emit(
                                            "commandResult",
                                            json!({
                                                "requestId": req_up,
                                                "command": "keypress",
                                                "source": KeyEventSource::Agent.as_str(),
                                                "ok": true,
                                                "result": {
                                                    "command": "keypress",
                                                    "browserId": bid_up,
                                                    "key": key_up
                                                }
                                            }),
                                        );
                                    } else {
                                        ctx_up.emit(
                                            "commandResult",
                                            json!({
                                                "requestId": req_up,
                                                "command": "keypress",
                                                "source": KeyEventSource::Agent.as_str(),
                                                "ok": false,
                                                "error": { "code": "browser_automation_failed", "message": "keyUp failed" }
                                            }),
                                        );
                                    }
                                    Ok(())
                                }),
                            );
                            unsafe {
                                let _ = wv2_up.CallDevToolsProtocolMethod(
                                    PCWSTR(up_method.as_ptr()),
                                    PCWSTR(up_w.as_ptr()),
                                    &up_handler,
                                );
                            }
                            Ok(())
                        },
                    ));
                    unsafe {
                        let _ = wv2.CallDevToolsProtocolMethod(
                            PCWSTR(method.as_ptr()),
                            PCWSTR(down_w.as_ptr()),
                            &handler,
                        );
                    }
                };

                if let Some(ref_id) = ref_opt.map(ToOwned::to_owned) {
                    let focus_script = build_focus_ref_script(&ref_id);
                    let ctx_f = self.ctx.clone();
                    let req_f = request_id.to_owned();
                    let wv_f = wv.clone();
                    exec_script_json(&wv, &focus_script, move |res| match res {
                        Ok(val) if val.get("staleRef").and_then(Value::as_bool) == Some(true) => {
                            emit_cmd_err(
                                &ctx_f,
                                &req_f,
                                "keypress",
                                "browser_stale_ref",
                                &format!(
                                    "Browser element reference {ref_id} is stale. Take a new snapshot and try again."
                                ),
                            );
                        }
                        Ok(_) => dispatch_key(wv_f),
                        Err(msg) => emit_cmd_err(
                            &ctx_f,
                            &req_f,
                            "keypress",
                            "browser_automation_failed",
                            &msg,
                        ),
                    });
                } else {
                    dispatch_key(wv);
                }
            }
            "evaluate" => {
                let Some(wv) = self.webview.borrow().as_ref().cloned() else {
                    emit_cmd_err(
                        &self.ctx,
                        request_id,
                        "evaluate",
                        "browser_tab_not_ready",
                        "WebView2 instance is not ready",
                    );
                    return;
                };
                let func_source = args.get("function").and_then(Value::as_str);
                let script_source = args.get("script").and_then(Value::as_str);
                let ref_opt = args.get("ref").and_then(Value::as_str);
                let exec_code = if let Some(func) = func_source {
                    build_evaluate_function_script(func, ref_opt)
                } else {
                    script_source.unwrap_or("null").to_owned()
                };
                let ctx = self.ctx.clone();
                let req = request_id.to_owned();
                let bid = browser_id.clone();
                let is_function_mode = func_source.is_some();
                exec_script_json(&wv, &exec_code, move |res| match res {
                    Ok(val) => {
                        if is_function_mode {
                            if val.get("staleRef").and_then(Value::as_bool) == Some(true) {
                                emit_cmd_err(
                                    &ctx,
                                    &req,
                                    "evaluate",
                                    "browser_stale_ref",
                                    "Browser element reference is stale. Take a new snapshot and try again.",
                                );
                                return;
                            }
                            if let Some(err_msg) = val.get("error").and_then(Value::as_str) {
                                emit_cmd_err(
                                    &ctx,
                                    &req,
                                    "evaluate",
                                    "browser_unknown_error",
                                    err_msg,
                                );
                                return;
                            }
                            let result_json = val
                                .get("resultJson")
                                .and_then(Value::as_str)
                                .unwrap_or("null")
                                .to_owned();
                            let truncated = val
                                .get("truncated")
                                .and_then(Value::as_bool)
                                .unwrap_or(false);
                            emit_cmd_ok(
                                &ctx,
                                &req,
                                "evaluate",
                                json!({
                                    "command": "evaluate",
                                    "browserId": bid,
                                    "resultJson": result_json,
                                    "truncated": truncated,
                                }),
                            );
                        } else {
                            let result_json =
                                serde_json::to_string(&val).unwrap_or_else(|_| "null".to_owned());
                            emit_cmd_ok(
                                &ctx,
                                &req,
                                "evaluate",
                                json!({
                                    "command": "evaluate",
                                    "browserId": bid,
                                    "result": val,
                                    "resultJson": result_json,
                                }),
                            );
                        }
                    }
                    Err(msg) => {
                        emit_cmd_err(&ctx, &req, "evaluate", "browser_unknown_error", &msg);
                    }
                });
            }
            "snapshot" => {
                let Some(wv) = self.webview.borrow().as_ref().cloned() else {
                    emit_cmd_err(
                        &self.ctx,
                        request_id,
                        "snapshot",
                        "browser_tab_not_ready",
                        "WebView2 instance is not ready",
                    );
                    return;
                };
                let ctx = self.ctx.clone();
                let req = request_id.to_owned();
                let bid = browser_id.clone();
                exec_script_json(&wv, SNAPSHOT_WITH_REFS_SCRIPT, move |res| match res {
                    Ok(mut val) => {
                        if let Some(obj) = val.as_object_mut() {
                            obj.insert("command".to_owned(), Value::String("snapshot".to_owned()));
                            if !bid.is_empty() {
                                obj.insert("browserId".to_owned(), Value::String(bid));
                            }
                        }
                        emit_cmd_ok(&ctx, &req, "snapshot", val);
                    }
                    Err(msg) => {
                        emit_cmd_err(&ctx, &req, "snapshot", "browser_automation_failed", &msg);
                    }
                });
            }
            "screenshot" => {
                let Some(wv) = self.webview.borrow().as_ref().cloned() else {
                    emit_cmd_err(
                        &self.ctx,
                        request_id,
                        "screenshot",
                        "browser_tab_not_ready",
                        "WebView2 instance is not ready",
                    );
                    return;
                };
                let Ok(wv2) = wv.cast::<ICoreWebView2_2>() else {
                    emit_cmd_err(
                        &self.ctx,
                        request_id,
                        "screenshot",
                        "browser_unsupported",
                        "WebView2 CDP interface unavailable",
                    );
                    return;
                };
                let full_page = args
                    .get("fullPage")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let method = HSTRING::from("Page.captureScreenshot");
                let params = if full_page {
                    r#"{"format":"png","captureBeyondViewport":true}"#
                } else {
                    r#"{"format":"png"}"#
                };
                let params_w = HSTRING::from(params);
                let ctx = self.ctx.clone();
                let req = request_id.to_owned();
                let bid = browser_id.clone();
                let handler = CallDevToolsProtocolMethodCompletedHandler::create(Box::new(
                    move |res, json_out| {
                        if res.is_err() {
                            emit_cmd_err(
                                &ctx,
                                &req,
                                "screenshot",
                                "screenshot_failed",
                                "Page.captureScreenshot failed",
                            );
                            return Ok(());
                        }
                        match decode_cdp_screenshot_result(&json_out, &bid) {
                            Ok(structured) => emit_cmd_ok(&ctx, &req, "screenshot", structured),
                            Err(msg) => {
                                emit_cmd_err(&ctx, &req, "screenshot", "screenshot_failed", &msg)
                            }
                        }
                        Ok(())
                    },
                ));
                unsafe {
                    let _ = wv2.CallDevToolsProtocolMethod(
                        PCWSTR(method.as_ptr()),
                        PCWSTR(params_w.as_ptr()),
                        &handler,
                    );
                }
            }
            "click" => {
                let Some(wv) = self.webview.borrow().as_ref().cloned() else {
                    emit_cmd_err(
                        &self.ctx,
                        request_id,
                        "click",
                        "browser_tab_not_ready",
                        "WebView2 instance is not ready",
                    );
                    return;
                };
                let ref_id = args
                    .get("ref")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                let button = args
                    .get("button")
                    .and_then(Value::as_str)
                    .unwrap_or("left")
                    .to_owned();
                let double_click = args
                    .get("doubleClick")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let modifiers = parse_cdp_modifiers(args.get("modifiers"));
                let ctx = self.ctx.clone();
                let req = request_id.to_owned();
                let bid = browser_id.clone();
                let locate_script = build_locate_ref_script(&ref_id);
                let wv_c = wv.clone();
                exec_script_json(&wv, &locate_script, move |res| match res {
                    Ok(val) if val.get("staleRef").and_then(Value::as_bool) == Some(true) => {
                        emit_cmd_err(
                            &ctx,
                            &req,
                            "click",
                            "browser_stale_ref",
                            &format!(
                                "Browser element reference {ref_id} is stale. Take a new snapshot and try again."
                            ),
                        );
                    }
                    Ok(val) => {
                        let x = val.get("x").and_then(Value::as_f64).unwrap_or(0.0);
                        let y = val.get("y").and_then(Value::as_f64).unwrap_or(0.0);
                        let Ok(wv2) = wv_c.cast::<ICoreWebView2_2>() else {
                            emit_cmd_err(
                                &ctx,
                                &req,
                                "click",
                                "browser_unsupported",
                                "WebView2 CDP interface unavailable",
                            );
                            return;
                        };
                        dispatch_cdp_click(
                            wv2,
                            ctx,
                            req,
                            bid,
                            ref_id,
                            x,
                            y,
                            button,
                            double_click,
                            modifiers,
                        );
                    }
                    Err(msg) => {
                        emit_cmd_err(&ctx, &req, "click", "browser_automation_failed", &msg)
                    }
                });
            }
            "hover" => {
                let Some(wv) = self.webview.borrow().as_ref().cloned() else {
                    emit_cmd_err(
                        &self.ctx,
                        request_id,
                        "hover",
                        "browser_tab_not_ready",
                        "WebView2 instance is not ready",
                    );
                    return;
                };
                let ref_id = args
                    .get("ref")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                let ctx = self.ctx.clone();
                let req = request_id.to_owned();
                let bid = browser_id.clone();
                let locate_script = build_locate_ref_script(&ref_id);
                let wv_h = wv.clone();
                exec_script_json(&wv, &locate_script, move |res| match res {
                    Ok(val) if val.get("staleRef").and_then(Value::as_bool) == Some(true) => {
                        emit_cmd_err(
                            &ctx,
                            &req,
                            "hover",
                            "browser_stale_ref",
                            &format!(
                                "Browser element reference {ref_id} is stale. Take a new snapshot and try again."
                            ),
                        );
                    }
                    Ok(val) => {
                        let x = val.get("x").and_then(Value::as_f64).unwrap_or(0.0);
                        let y = val.get("y").and_then(Value::as_f64).unwrap_or(0.0);
                        let Ok(wv2) = wv_h.cast::<ICoreWebView2_2>() else {
                            emit_cmd_err(
                                &ctx,
                                &req,
                                "hover",
                                "browser_unsupported",
                                "WebView2 CDP interface unavailable",
                            );
                            return;
                        };
                        let params = json!({ "type": "mouseMoved", "x": x, "y": y }).to_string();
                        call_cdp_method(
                            &wv2,
                            "Input.dispatchMouseEvent",
                            &params,
                            move |cdp_res| {
                                if cdp_res.is_ok() {
                                    emit_cmd_ok(
                                        &ctx,
                                        &req,
                                        "hover",
                                        json!({ "command": "hover", "browserId": bid, "ref": ref_id, "x": x, "y": y }),
                                    );
                                } else {
                                    emit_cmd_err(
                                        &ctx,
                                        &req,
                                        "hover",
                                        "browser_automation_failed",
                                        "mouseMoved failed",
                                    );
                                }
                            },
                        );
                    }
                    Err(msg) => {
                        emit_cmd_err(&ctx, &req, "hover", "browser_automation_failed", &msg)
                    }
                });
            }
            "fill" => {
                let Some(wv) = self.webview.borrow().as_ref().cloned() else {
                    emit_cmd_err(
                        &self.ctx,
                        request_id,
                        "fill",
                        "browser_tab_not_ready",
                        "WebView2 instance is not ready",
                    );
                    return;
                };
                let ref_id = args
                    .get("ref")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                let value = args.get("value").and_then(Value::as_str).unwrap_or("");
                let script = build_fill_ref_script(&ref_id, value);
                let ctx = self.ctx.clone();
                let req = request_id.to_owned();
                let bid = browser_id.clone();
                exec_script_json(&wv, &script, move |res| match res {
                    Ok(val) if val.get("staleRef").and_then(Value::as_bool) == Some(true) => {
                        emit_cmd_err(
                            &ctx,
                            &req,
                            "fill",
                            "browser_stale_ref",
                            &format!(
                                "Browser element reference {ref_id} is stale. Take a new snapshot and try again."
                            ),
                        );
                    }
                    Ok(val) if val.get("ok").and_then(Value::as_bool) == Some(true) => {
                        emit_cmd_ok(
                            &ctx,
                            &req,
                            "fill",
                            json!({ "command": "fill", "browserId": bid, "ref": ref_id }),
                        );
                    }
                    Ok(val) => {
                        let msg = val
                            .get("error")
                            .and_then(Value::as_str)
                            .unwrap_or("fill failed");
                        emit_cmd_err(&ctx, &req, "fill", "browser_automation_failed", msg);
                    }
                    Err(msg) => emit_cmd_err(&ctx, &req, "fill", "browser_automation_failed", &msg),
                });
            }
            "select" => {
                let Some(wv) = self.webview.borrow().as_ref().cloned() else {
                    emit_cmd_err(
                        &self.ctx,
                        request_id,
                        "select",
                        "browser_tab_not_ready",
                        "WebView2 instance is not ready",
                    );
                    return;
                };
                let ref_id = args
                    .get("ref")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                let value = args
                    .get("value")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                let script = build_select_ref_script(&ref_id, &value);
                let ctx = self.ctx.clone();
                let req = request_id.to_owned();
                let bid = browser_id.clone();
                exec_script_json(&wv, &script, move |res| match res {
                    Ok(val) if val.get("staleRef").and_then(Value::as_bool) == Some(true) => {
                        emit_cmd_err(
                            &ctx,
                            &req,
                            "select",
                            "browser_stale_ref",
                            &format!(
                                "Browser element reference {ref_id} is stale. Take a new snapshot and try again."
                            ),
                        );
                    }
                    Ok(val) if val.get("ok").and_then(Value::as_bool) == Some(true) => {
                        emit_cmd_ok(
                            &ctx,
                            &req,
                            "select",
                            json!({ "command": "select", "browserId": bid, "ref": ref_id, "value": value }),
                        );
                    }
                    Ok(val) => {
                        let msg = val
                            .get("error")
                            .and_then(Value::as_str)
                            .unwrap_or("select failed");
                        emit_cmd_err(&ctx, &req, "select", "browser_automation_failed", msg);
                    }
                    Err(msg) => {
                        emit_cmd_err(&ctx, &req, "select", "browser_automation_failed", &msg)
                    }
                });
            }
            "type" => {
                let Some(wv) = self.webview.borrow().as_ref().cloned() else {
                    emit_cmd_err(
                        &self.ctx,
                        request_id,
                        "type",
                        "browser_tab_not_ready",
                        "WebView2 instance is not ready",
                    );
                    return;
                };
                let text = args
                    .get("text")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                let ref_opt = args
                    .get("ref")
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned);
                let ctx = self.ctx.clone();
                let req = request_id.to_owned();
                let bid = browser_id.clone();

                let insert_fn = move |wv: ICoreWebView2, ref_for_result: Option<String>| {
                    let Ok(wv2) = wv.cast::<ICoreWebView2_2>() else {
                        emit_cmd_err(
                            &ctx,
                            &req,
                            "type",
                            "browser_unsupported",
                            "WebView2 CDP interface unavailable",
                        );
                        return;
                    };
                    let params = json!({ "text": text }).to_string();
                    call_cdp_method(&wv2, "Input.insertText", &params, move |cdp_res| {
                        if cdp_res.is_ok() {
                            let mut out = json!({ "command": "type", "browserId": bid });
                            if let Some(r) = ref_for_result
                                && let Some(obj) = out.as_object_mut()
                            {
                                obj.insert("ref".to_owned(), Value::String(r));
                            }
                            emit_cmd_ok(&ctx, &req, "type", out);
                        } else {
                            emit_cmd_err(
                                &ctx,
                                &req,
                                "type",
                                "browser_automation_failed",
                                "Input.insertText failed",
                            );
                        }
                    });
                };

                if let Some(ref_id) = ref_opt {
                    let focus_script = build_focus_ref_script(&ref_id);
                    let ctx_f = self.ctx.clone();
                    let req_f = request_id.to_owned();
                    let wv_f = wv.clone();
                    exec_script_json(&wv, &focus_script, move |res| match res {
                        Ok(val) if val.get("staleRef").and_then(Value::as_bool) == Some(true) => {
                            emit_cmd_err(
                                &ctx_f,
                                &req_f,
                                "type",
                                "browser_stale_ref",
                                &format!(
                                    "Browser element reference {ref_id} is stale. Take a new snapshot and try again."
                                ),
                            );
                        }
                        Ok(_) => insert_fn(wv_f, Some(ref_id)),
                        Err(msg) => {
                            emit_cmd_err(&ctx_f, &req_f, "type", "browser_automation_failed", &msg)
                        }
                    });
                } else {
                    insert_fn(wv, None);
                }
            }
            "scroll" => {
                let Some(wv) = self.webview.borrow().as_ref().cloned() else {
                    emit_cmd_err(
                        &self.ctx,
                        request_id,
                        "scroll",
                        "browser_tab_not_ready",
                        "WebView2 instance is not ready",
                    );
                    return;
                };
                let ref_opt = args
                    .get("ref")
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned);
                let mut delta_x = args.get("deltaX").and_then(Value::as_f64).unwrap_or(0.0);
                let mut delta_y = args.get("deltaY").and_then(Value::as_f64).unwrap_or(0.0);
                if delta_x == 0.0
                    && delta_y == 0.0
                    && let Some(dir) = args.get("direction").and_then(Value::as_str)
                {
                    match dir {
                        "up" => delta_y = -400.0,
                        "down" => delta_y = 400.0,
                        "left" => delta_x = -400.0,
                        "right" => delta_x = 400.0,
                        _ => {}
                    }
                }
                let locate_script = if let Some(ref r) = ref_opt {
                    build_locate_ref_script(r)
                } else {
                    "JSON.stringify({x:Math.max(1,(window.innerWidth||1)/2),y:Math.max(1,(window.innerHeight||1)/2)})".to_owned()
                };
                let ctx = self.ctx.clone();
                let req = request_id.to_owned();
                let bid = browser_id.clone();
                let wv_s = wv.clone();
                exec_script_json(&wv, &locate_script, move |res| match res {
                    Ok(val) if val.get("staleRef").and_then(Value::as_bool) == Some(true) => {
                        let r_label = ref_opt.as_deref().unwrap_or("");
                        emit_cmd_err(
                            &ctx,
                            &req,
                            "scroll",
                            "browser_stale_ref",
                            &format!(
                                "Browser element reference {r_label} is stale. Take a new snapshot and try again."
                            ),
                        );
                    }
                    Ok(val) => {
                        let x = val.get("x").and_then(Value::as_f64).unwrap_or(1.0);
                        let y = val.get("y").and_then(Value::as_f64).unwrap_or(1.0);
                        let Ok(wv2) = wv_s.cast::<ICoreWebView2_2>() else {
                            emit_cmd_err(
                                &ctx,
                                &req,
                                "scroll",
                                "browser_unsupported",
                                "WebView2 CDP interface unavailable",
                            );
                            return;
                        };
                        let params = json!({
                            "type": "mouseWheel",
                            "x": x,
                            "y": y,
                            "deltaX": delta_x,
                            "deltaY": delta_y
                        })
                        .to_string();
                        call_cdp_method(
                            &wv2,
                            "Input.dispatchMouseEvent",
                            &params,
                            move |cdp_res| {
                                if cdp_res.is_ok() {
                                    let mut out = json!({
                                        "command": "scroll",
                                        "browserId": bid,
                                        "deltaX": delta_x,
                                        "deltaY": delta_y,
                                        "x": x,
                                        "y": y
                                    });
                                    if let Some(r) = ref_opt
                                        && let Some(obj) = out.as_object_mut()
                                    {
                                        obj.insert("ref".to_owned(), Value::String(r));
                                    }
                                    emit_cmd_ok(&ctx, &req, "scroll", out);
                                } else {
                                    emit_cmd_err(
                                        &ctx,
                                        &req,
                                        "scroll",
                                        "browser_automation_failed",
                                        "mouseWheel failed",
                                    );
                                }
                            },
                        );
                    }
                    Err(msg) => {
                        emit_cmd_err(&ctx, &req, "scroll", "browser_automation_failed", &msg)
                    }
                });
            }
            "wait" => {
                let Some(wv) = self.webview.borrow().as_ref().cloned() else {
                    emit_cmd_err(
                        &self.ctx,
                        request_id,
                        "wait",
                        "browser_tab_not_ready",
                        "WebView2 instance is not ready",
                    );
                    return;
                };
                let text_cond = args
                    .get("text")
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned);
                let url_cond = args
                    .get("url")
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned);
                if text_cond.is_none() && url_cond.is_none() {
                    emit_cmd_err(
                        &self.ctx,
                        request_id,
                        "wait",
                        "invalid_browser_arguments",
                        "wait requires 'text' or 'url'",
                    );
                    return;
                }
                let timeout_ms = args
                    .get("timeoutMs")
                    .and_then(Value::as_u64)
                    .unwrap_or(5_000)
                    .clamp(50, 30_000);
                let Ok(wv2) = wv.cast::<ICoreWebView2_2>() else {
                    emit_cmd_err(
                        &self.ctx,
                        request_id,
                        "wait",
                        "browser_unsupported",
                        "WebView2 CDP interface unavailable",
                    );
                    return;
                };
                let expr = build_wait_promise_script(
                    text_cond.as_deref(),
                    url_cond.as_deref(),
                    timeout_ms,
                );
                let params = json!({
                    "expression": expr,
                    "awaitPromise": true,
                    "returnByValue": true
                })
                .to_string();
                let ctx = self.ctx.clone();
                let req = request_id.to_owned();
                let bid = browser_id.clone();
                call_cdp_method(
                    &wv2,
                    "Runtime.evaluate",
                    &params,
                    move |cdp_res| match cdp_res {
                        Ok(raw) => {
                            let parsed = decode_execute_script_result(&raw).unwrap_or(Value::Null);
                            let val = parsed
                                .pointer("/result/value")
                                .cloned()
                                .unwrap_or(Value::Null);
                            if val.get("ok").and_then(Value::as_bool) == Some(true) {
                                let matched =
                                    val.get("matched").and_then(Value::as_str).unwrap_or("text");
                                emit_cmd_ok(
                                    &ctx,
                                    &req,
                                    "wait",
                                    json!({ "command": "wait", "browserId": bid, "matched": matched }),
                                );
                            } else {
                                let msg = val
                                    .get("message")
                                    .and_then(Value::as_str)
                                    .unwrap_or("Timed out waiting for browser condition");
                                emit_cmd_err(&ctx, &req, "wait", "browser_timeout", msg);
                            }
                        }
                        Err(msg) => emit_cmd_err(&ctx, &req, "wait", "browser_timeout", &msg),
                    },
                );
            }
            "logs" => {
                let Some(wv) = self.webview.borrow().as_ref().cloned() else {
                    emit_cmd_err(
                        &self.ctx,
                        request_id,
                        "logs",
                        "browser_tab_not_ready",
                        "WebView2 instance is not ready",
                    );
                    return;
                };
                let max_entries = args
                    .get("maxEntries")
                    .or_else(|| args.get("limit"))
                    .and_then(Value::as_u64)
                    .unwrap_or(50)
                    .clamp(1, 200);
                let level_filter = args.get("level").and_then(Value::as_str);
                let script = build_logs_script(max_entries, level_filter);
                let ctx = self.ctx.clone();
                let req = request_id.to_owned();
                let bid = browser_id.clone();
                exec_script_json(&wv, &script, move |res| match res {
                    Ok(mut val) => {
                        if let Some(obj) = val.as_object_mut() {
                            obj.insert("command".to_owned(), Value::String("logs".to_owned()));
                            if !bid.is_empty() {
                                obj.insert("browserId".to_owned(), Value::String(bid));
                            }
                        }
                        emit_cmd_ok(&ctx, &req, "logs", val);
                    }
                    Err(msg) => emit_cmd_err(&ctx, &req, "logs", "browser_automation_failed", &msg),
                });
            }
            _ => {
                emit_cmd_err(
                    &self.ctx,
                    request_id,
                    name,
                    "unsupported_command",
                    &format!("Unsupported WebView command '{name}'"),
                );
            }
        }
    }
}

pub(super) const CONSOLE_CAPTURE_INIT_SCRIPT: &str = r#"(function(){
  if (window.__lyrelConsoleHooked) return;
  window.__lyrelConsoleHooked = true;
  window.__lyrelConsoleLogs = [];
  ['log','info','warn','error','debug'].forEach(function(level){
    var orig = console[level];
    console[level] = function(){
      try {
        var args = Array.prototype.slice.call(arguments).map(function(a){
          if (typeof a === 'string') return a;
          try { return JSON.stringify(a); } catch(_) { return String(a); }
        });
        window.__lyrelConsoleLogs.push({ level: level, text: args.join(' '), timestamp: Date.now() });
        if (window.__lyrelConsoleLogs.length > 200) window.__lyrelConsoleLogs.shift();
      } catch(_) {}
      return orig && orig.apply(console, arguments);
    };
  });
})();"#;

const SNAPSHOT_WITH_REFS_SCRIPT: &str = r#"(function(){
  var MAX_REFS = 500;
  var refs = {};
  var lines = [];
  var refIdx = 0;
  var nodeCount = 0;
  function norm(s){ return String(s||'').replace(/[\u200b\u00ad]/g,'').replace(/[\r\n\s\t]+/g,' ').trim(); }
  function roleFor(el){
    var r = (el.getAttribute && el.getAttribute('role')) || '';
    if (r && r !== 'presentation' && r !== 'none') return r.split(/\s+/)[0].toLowerCase();
    var tag = el.tagName ? el.tagName.toLowerCase() : '';
    if (/^h[1-6]$/.test(tag)) return 'heading';
    if (tag === 'a' && el.hasAttribute('href')) return 'link';
    if (tag === 'button') return 'button';
    if (tag === 'select') return 'combobox';
    if (tag === 'textarea') return 'textbox';
    if (el.isContentEditable) return 'textbox';
    if (tag === 'input') {
      var t = (el.getAttribute('type') || 'text').toLowerCase();
      if (t === 'checkbox') return 'checkbox';
      if (t === 'radio') return 'radio';
      if (t === 'button' || t === 'submit' || t === 'reset') return 'button';
      if (t === 'search') return 'searchbox';
      if (t === 'hidden') return null;
      return 'textbox';
    }
    return null;
  }
  function nameFor(el){
    var label = '';
    if (el.id) {
      try {
        var lbl = document.querySelector('label[for="' + CSS.escape(el.id) + '"]');
        if (lbl) label = norm(lbl.textContent);
      } catch(_) {}
    }
    if (!label && el.closest) {
      var cl = el.closest('label');
      if (cl) label = norm(cl.textContent);
    }
    return norm(
      (el.getAttribute && el.getAttribute('aria-label')) ||
      label ||
      (el.getAttribute && el.getAttribute('placeholder')) ||
      (el.getAttribute && el.getAttribute('title')) ||
      el.textContent ||
      el.value ||
      ''
    ).slice(0, 120);
  }
  function visible(el){
    if (!el || el.nodeType !== 1) return false;
    var cs = window.getComputedStyle(el);
    if (!cs || cs.display === 'none' || cs.visibility === 'hidden' || Number(cs.opacity) === 0) return false;
    var rect = el.getBoundingClientRect();
    return rect.width > 0 && rect.height > 0;
  }
  var all = document.querySelectorAll('a[href],button,input,select,textarea,h1,h2,h3,h4,h5,h6,[role],[contenteditable="true"]');
  for (var i = 0; i < all.length && refIdx < MAX_REFS; i++) {
    var el = all[i];
    if (!visible(el)) continue;
    var role = roleFor(el);
    if (!role) continue;
    nodeCount++;
    var name = nameFor(el);
    var ref = null;
    if (role !== 'heading') {
      refIdx++;
      ref = '@e' + refIdx;
      refs[ref] = el;
    }
    var line = '- ' + role + (name ? ' ' + JSON.stringify(name) : '') + (ref ? ' [ref=' + ref + ']' : '');
    lines.push(line);
  }
  window.__lyrelSnapshotRefs = refs;
  var snap = lines.join('\n').slice(0, 80000);
  var bodyText = (document.body && document.body.innerText || '').slice(0, 8192);
  return JSON.stringify({
    url: location.href,
    title: document.title || '',
    text: bodyText,
    format: 'aria-yaml',
    snapshot: snap,
    truncated: refIdx >= MAX_REFS,
    stats: {
      nodeCount: nodeCount,
      refCount: refIdx,
      textLength: snap.length
    }
  });
})()"#;

pub(super) fn read_history_flags(wv: &ICoreWebView2) -> (bool, bool) {
    let mut can_back = BOOL::default();
    let mut can_fwd = BOOL::default();
    unsafe {
        let _ = wv.CanGoBack(&mut can_back);
        let _ = wv.CanGoForward(&mut can_fwd);
    }
    (can_back.as_bool(), can_fwd.as_bool())
}

pub(super) fn read_source_url(wv: &ICoreWebView2) -> String {
    let mut ptr = PWSTR::null();
    unsafe { wv.Source(&mut ptr).map(|()| take_pwstr(ptr)) }.unwrap_or_default()
}

fn emit_cmd_ok(ctx: &ComponentContext, request_id: &str, command: &str, result: Value) {
    ctx.emit(
        "commandResult",
        json!({
            "requestId": request_id,
            "command": command,
            "ok": true,
            "result": result,
        }),
    );
}

fn emit_cmd_err(
    ctx: &ComponentContext,
    request_id: &str,
    command: &str,
    code: &str,
    message: &str,
) {
    ctx.emit(
        "commandResult",
        json!({
            "requestId": request_id,
            "command": command,
            "ok": false,
            "error": {
                "code": code,
                "message": message,
            }
        }),
    );
}

fn parse_cdp_modifiers(val: Option<&Value>) -> u32 {
    match val {
        Some(Value::Number(n)) => n.as_u64().and_then(|u| u32::try_from(u).ok()).unwrap_or(0),
        Some(Value::Array(arr)) => {
            let mut mask = 0u32;
            for item in arr {
                if let Some(s) = item.as_str() {
                    match s {
                        "Alt" => mask |= 1,
                        "Control" => mask |= 2,
                        "Meta" => mask |= 4,
                        "Shift" => mask |= 8,
                        _ => {}
                    }
                }
            }
            mask
        }
        _ => 0,
    }
}

fn exec_script_json(
    wv: &ICoreWebView2,
    script: &str,
    cb: impl FnOnce(Result<Value, String>) + 'static,
) {
    let script_w = HSTRING::from(script);
    let handler = ExecuteScriptCompletedHandler::create(Box::new(move |res, out| {
        if let Err(err) = res {
            cb(Err(format!("ExecuteScript failed: {err}")));
            return Ok(());
        }
        cb(decode_execute_script_result(&out));
        Ok(())
    }));
    if let Err(err) = unsafe { wv.ExecuteScript(PCWSTR(script_w.as_ptr()), &handler) } {
        let _ = err;
    }
}

fn call_cdp_method(
    wv2: &ICoreWebView2_2,
    method_name: &str,
    params_json: &str,
    cb: impl FnOnce(Result<String, String>) + 'static,
) {
    let method_w = HSTRING::from(method_name);
    let params_w = HSTRING::from(params_json);
    let handler = CallDevToolsProtocolMethodCompletedHandler::create(Box::new(move |res, out| {
        match res {
            Ok(()) => cb(Ok(out)),
            Err(err) => cb(Err(format!("CDP {err}"))),
        }
        Ok(())
    }));
    if let Err(err) = unsafe {
        wv2.CallDevToolsProtocolMethod(
            PCWSTR(method_w.as_ptr()),
            PCWSTR(params_w.as_ptr()),
            &handler,
        )
    } {
        let _ = err;
    }
}

#[allow(clippy::too_many_arguments)]
fn dispatch_cdp_click(
    wv2: ICoreWebView2_2,
    ctx: ComponentContext,
    req: String,
    bid: String,
    ref_id: String,
    x: f64,
    y: f64,
    button: String,
    double_click: bool,
    modifiers: u32,
) {
    let move_params = json!({
        "type": "mouseMoved",
        "x": x,
        "y": y,
        "modifiers": modifiers,
    })
    .to_string();
    let click_count = if double_click { 2 } else { 1 };
    let wv2_p = wv2.clone();
    call_cdp_method(&wv2, "Input.dispatchMouseEvent", &move_params, move |res| {
        if let Err(msg) = res {
            emit_cmd_err(&ctx, &req, "click", "browser_automation_failed", &msg);
            return;
        }
        let press_params = json!({
            "type": "mousePressed",
            "x": x,
            "y": y,
            "button": button,
            "clickCount": click_count,
            "modifiers": modifiers,
        })
        .to_string();
        let wv2_r = wv2_p.clone();
        let ctx_r = ctx.clone();
        let req_r = req.clone();
        let bid_r = bid.clone();
        let ref_r = ref_id.clone();
        let button_r = button.clone();
        call_cdp_method(
            &wv2_p,
            "Input.dispatchMouseEvent",
            &press_params,
            move |res2| {
                if let Err(msg) = res2 {
                    emit_cmd_err(&ctx_r, &req_r, "click", "browser_automation_failed", &msg);
                    return;
                }
                let release_params = json!({
                    "type": "mouseReleased",
                    "x": x,
                    "y": y,
                    "button": button_r,
                    "clickCount": click_count,
                    "modifiers": modifiers,
                })
                .to_string();
                call_cdp_method(
                    &wv2_r,
                    "Input.dispatchMouseEvent",
                    &release_params,
                    move |res3| {
                        if let Err(msg) = res3 {
                            emit_cmd_err(
                                &ctx_r,
                                &req_r,
                                "click",
                                "browser_automation_failed",
                                &msg,
                            );
                        } else {
                            emit_cmd_ok(
                                &ctx_r,
                                &req_r,
                                "click",
                                json!({
                                    "command": "click",
                                    "browserId": bid_r,
                                    "ref": ref_r,
                                    "x": x,
                                    "y": y,
                                }),
                            );
                        }
                    },
                );
            },
        );
    });
}

fn build_locate_ref_script(ref_id: &str) -> String {
    let ref_json = serde_json::to_string(ref_id).unwrap_or_else(|_| "\"\"".to_owned());
    format!(
        r#"(function(){{
  var el = window.__lyrelSnapshotRefs && window.__lyrelSnapshotRefs[{ref_json}];
  if (!el || !el.isConnected) return JSON.stringify({{ staleRef: true }});
  if (el.scrollIntoView) el.scrollIntoView({{ block: 'center', inline: 'center' }});
  var rect = el.getBoundingClientRect();
  return JSON.stringify({{ x: rect.left + rect.width / 2, y: rect.top + rect.height / 2 }});
}})()"#
    )
}

fn build_focus_ref_script(ref_id: &str) -> String {
    let ref_json = serde_json::to_string(ref_id).unwrap_or_else(|_| "\"\"".to_owned());
    format!(
        r#"(function(){{
  var el = window.__lyrelSnapshotRefs && window.__lyrelSnapshotRefs[{ref_json}];
  if (!el || !el.isConnected) return JSON.stringify({{ staleRef: true }});
  if (el.scrollIntoView) el.scrollIntoView({{ block: 'center', inline: 'center' }});
  if (el.focus) el.focus({{ preventScroll: true }});
  return JSON.stringify({{ focused: true }});
}})()"#
    )
}

fn build_fill_ref_script(ref_id: &str, value: &str) -> String {
    let ref_json = serde_json::to_string(ref_id).unwrap_or_else(|_| "\"\"".to_owned());
    let val_json = serde_json::to_string(value).unwrap_or_else(|_| "\"\"".to_owned());
    format!(
        r#"(function(){{
  var el = window.__lyrelSnapshotRefs && window.__lyrelSnapshotRefs[{ref_json}];
  if (!el || !el.isConnected) return JSON.stringify({{ staleRef: true }});
  var val = {val_json};
  if (el.focus) el.focus({{ preventScroll: true }});
  var tag = el.tagName ? el.tagName.toLowerCase() : '';
  if (tag === 'input' || tag === 'textarea') {{
    var proto = tag === 'textarea' ? window.HTMLTextAreaElement && window.HTMLTextAreaElement.prototype : window.HTMLInputElement && window.HTMLInputElement.prototype;
    var desc = proto && Object.getOwnPropertyDescriptor(proto, 'value');
    if (desc && desc.set) desc.set.call(el, val); else el.value = val;
  }} else if (el.isContentEditable) {{
    el.textContent = val;
  }} else {{
    return JSON.stringify({{ ok: false, error: 'Element is not editable' }});
  }}
  el.dispatchEvent(new Event('input', {{ bubbles: true }}));
  el.dispatchEvent(new Event('change', {{ bubbles: true }}));
  return JSON.stringify({{ ok: true }});
}})()"#
    )
}

fn build_select_ref_script(ref_id: &str, value: &str) -> String {
    let ref_json = serde_json::to_string(ref_id).unwrap_or_else(|_| "\"\"".to_owned());
    let val_json = serde_json::to_string(value).unwrap_or_else(|_| "\"\"".to_owned());
    format!(
        r#"(function(){{
  var el = window.__lyrelSnapshotRefs && window.__lyrelSnapshotRefs[{ref_json}];
  if (!el || !el.isConnected) return JSON.stringify({{ staleRef: true }});
  if (!el.tagName || el.tagName.toLowerCase() !== 'select') return JSON.stringify({{ ok: false, error: 'Element is not a <select>' }});
  var val = {val_json};
  var matched = false;
  for (var i = 0; i < el.options.length; i++) {{
    var opt = el.options[i];
    if (opt.value === val || opt.text === val) {{
      el.value = opt.value;
      matched = true;
      break;
    }}
  }}
  if (!matched) el.value = val;
  el.dispatchEvent(new Event('input', {{ bubbles: true }}));
  el.dispatchEvent(new Event('change', {{ bubbles: true }}));
  return JSON.stringify({{ ok: true }});
}})()"#
    )
}

fn build_evaluate_function_script(function_source: &str, ref_opt: Option<&str>) -> String {
    let ref_expr = match ref_opt {
        Some(r) => {
            let r_json = serde_json::to_string(r).unwrap_or_else(|_| "\"\"".to_owned());
            format!(
                "var el = window.__lyrelSnapshotRefs && window.__lyrelSnapshotRefs[{r_json}]; if (!el || !el.isConnected) return JSON.stringify({{ staleRef: true }}); args.push(el);"
            )
        }
        None => String::new(),
    };
    format!(
        r#"(async function(readFn){{
  try {{
    var fn = readFn();
    if (typeof fn !== 'function') return JSON.stringify({{ error: 'browser_evaluate function must evaluate to a function.' }});
    var args = [];
    {ref_expr}
    var value = await fn.apply(null, args);
    var jsonStr = JSON.stringify(value);
    if (jsonStr === undefined) jsonStr = 'null';
    if (jsonStr.length <= 80000) return JSON.stringify({{ ok: true, resultJson: jsonStr, truncated: false }});
    return JSON.stringify({{ ok: true, resultJson: JSON.stringify(jsonStr.slice(0, 79000)), truncated: true }});
  }} catch (e) {{
    return JSON.stringify({{ error: e && e.message ? e.message : String(e) }});
  }}
}})(function(){{ return ({function_source}); }})"#
    )
}

fn build_wait_promise_script(
    text_cond: Option<&str>,
    url_cond: Option<&str>,
    timeout_ms: u64,
) -> String {
    let text_json = text_cond
        .and_then(|t| serde_json::to_string(t).ok())
        .unwrap_or_else(|| "null".to_owned());
    let url_json = url_cond
        .and_then(|u| serde_json::to_string(u).ok())
        .unwrap_or_else(|| "null".to_owned());
    format!(
        r#"new Promise(function(resolve){{
  var targetText = {text_json};
  var targetUrl = {url_json};
  var deadline = Date.now() + {timeout_ms};
  function check(){{
    if (targetUrl !== null && String(location.href || '').indexOf(targetUrl) !== -1) {{
      resolve({{ ok: true, matched: 'url' }});
      return true;
    }}
    if (targetText !== null && String((document.body && document.body.innerText) || '').indexOf(targetText) !== -1) {{
      resolve({{ ok: true, matched: 'text' }});
      return true;
    }}
    return false;
  }}
  if (check()) return;
  var timer = setInterval(function(){{
    if (check()) {{ clearInterval(timer); return; }}
    if (Date.now() >= deadline) {{
      clearInterval(timer);
      resolve({{ ok: false, message: 'Timed out waiting for browser condition' }});
    }}
  }}, 50);
}})"#
    )
}

fn build_logs_script(max_entries: u64, level_filter: Option<&str>) -> String {
    let level_json = level_filter
        .and_then(|l| serde_json::to_string(l).ok())
        .unwrap_or_else(|| "null".to_owned());
    format!(
        r#"(function(){{
  var level = {level_json};
  var maxN = {max_entries};
  var rawConsole = Array.isArray(window.__lyrelConsoleLogs) ? window.__lyrelConsoleLogs : [];
  if (level) rawConsole = rawConsole.filter(function(e){{ return e && e.level === level; }});
  var net = [];
  try {{
    var entries = performance.getEntriesByType('resource').concat(performance.getEntriesByType('navigation'));
    net = entries.slice(-maxN).map(function(e){{
      return {{
        url: e.name,
        method: e.initiatorType === 'navigation' ? 'GET' : undefined,
        type: e.initiatorType,
        status: typeof e.responseStatus === 'number' && e.responseStatus > 0 ? e.responseStatus : undefined,
        startTime: e.startTime,
        duration: e.duration,
        transferSize: typeof e.transferSize === 'number' ? e.transferSize : undefined
      }};
    }});
  }} catch(_) {{}}
  return JSON.stringify({{
    console: rawConsole.slice(-maxN),
    network: net
  }});
}})()"#
    )
}
