//! Pure cross-platform browser navigation/popup/scheme policies, Guest-first keyboard
//! isolation rules, and the 22-command `browser.automation.execute.request` dispatcher.

use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use lyrel_protocol::session::browser_automation::{
    BrowserAutomationCommand, BrowserAutomationExecuteRequest, validate_browser_url,
    validate_element_ref,
};
use serde_json::{Value, json};

/// Returns `true` when `url` uses an allowed navigation scheme (`http:`, `https:`, or `about:blank`).
///
/// Disallows `javascript:`, `data:`, `file:`, `vbscript:`, custom app schemes (`lyrel:`, `paseo:`),
/// and malformed `http:`/`https:` URLs without a host.
pub fn is_allowed_navigation_scheme(url: &str) -> bool {
    let trimmed = url.trim();
    if trimmed.eq_ignore_ascii_case("about:blank") {
        return true;
    }
    validate_browser_url(trimmed).is_ok()
}

/// Metadata describing a guest `window.open` / `target="_blank"` / form-POST popup request.
#[derive(Debug, Clone)]
pub struct NewWindowContext<'a> {
    /// Target URL requested by the guest page.
    pub url: &'a str,
    /// Optional target window name (e.g. `"_blank"`, `"oauth_popup"`).
    pub name: Option<&'a str>,
    /// Whether the request originated from a user gesture.
    pub has_user_gesture: bool,
    /// Whether Shift was held when initiating the navigation.
    pub shift_key: bool,
    /// Whether the navigation originates from an HTTP POST submission (e.g. OAuth/payment flow).
    pub is_post: bool,
    /// Whether the runtime reported explicit popup window features.
    pub has_popup_features: bool,
    /// Optional raw `window.open` features string (e.g. `"width=500,height=640,popup=yes"`).
    pub window_features: Option<&'a str>,
}

/// Routing decision enforced for a guest new-window request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NewWindowDecision {
    /// Reject and block the navigation because the URL scheme is disallowed or invalid.
    Block {
        /// Stable block reason string.
        reason: &'static str,
        /// Rejected URL string.
        url: String,
    },
    /// Open a normal workspace browser tab inheriting the source tab's profile.
    OpenTab {
        /// Allowed URL to load in the new tab.
        url: String,
    },
    /// Open a controlled child popup window preserving `window.opener` and `postMessage`.
    OpenPopup {
        /// Allowed URL to load in the popup.
        url: String,
        /// Requested popup width in CSS pixels, if specified.
        width: Option<u32>,
        /// Requested popup height in CSS pixels, if specified.
        height: Option<u32>,
        /// Named target window, if non-standard (`_blank`/`_self`/`_parent`/`_top` omitted).
        target_name: Option<String>,
    },
}

/// Classifies a guest new-window request into `Block`, `OpenTab`, or `OpenPopup`.
///
/// Order of precedence:
/// 1. Disallowed/invalid URL schemes are ALWAYS blocked (even for POST or popup flows).
/// 2. Explicit popup features, non-standard named windows, or POST OAuth/payment flows open a
///    controlled child popup preserving `window.opener` and `postMessage`.
/// 3. Normal clicks and Shift-clicks open a workspace tab inheriting the source profile.
pub fn classify_new_window(ctx: &NewWindowContext<'_>) -> NewWindowDecision {
    let url = ctx.url.trim();
    if !is_allowed_navigation_scheme(url) {
        return NewWindowDecision::Block {
            reason: "disallowed_url_scheme",
            url: ctx.url.to_owned(),
        };
    }

    let named_target = ctx
        .name
        .map(str::trim)
        .filter(|n| !n.is_empty())
        .filter(|n| {
            !n.eq_ignore_ascii_case("_blank")
                && !n.eq_ignore_ascii_case("_self")
                && !n.eq_ignore_ascii_case("_parent")
                && !n.eq_ignore_ascii_case("_top")
        });

    let (feat_w, feat_h, feat_implies_popup) = parse_popup_features(ctx.window_features);
    let open_popup =
        ctx.is_post || ctx.has_popup_features || feat_implies_popup || named_target.is_some();

    if open_popup {
        NewWindowDecision::OpenPopup {
            url: url.to_owned(),
            width: feat_w,
            height: feat_h,
            target_name: named_target.map(ToOwned::to_owned),
        }
    } else {
        let _ = (ctx.has_user_gesture, ctx.shift_key);
        NewWindowDecision::OpenTab {
            url: url.to_owned(),
        }
    }
}

fn parse_popup_features(raw: Option<&str>) -> (Option<u32>, Option<u32>, bool) {
    let Some(raw) = raw else {
        return (None, None, false);
    };
    let mut width = None;
    let mut height = None;
    let mut implies_popup = false;
    for part in raw.split(',').map(str::trim).filter(|p| !p.is_empty()) {
        let (k, v) = part
            .split_once('=')
            .map_or((part, ""), |(k, v)| (k.trim(), v.trim()));
        if k.eq_ignore_ascii_case("width") || k.eq_ignore_ascii_case("innerWidth") {
            if let Ok(parsed) = v.parse::<u32>()
                && parsed > 0
            {
                width = Some(parsed);
                implies_popup = true;
            }
        } else if k.eq_ignore_ascii_case("height") || k.eq_ignore_ascii_case("innerHeight") {
            if let Ok(parsed) = v.parse::<u32>()
                && parsed > 0
            {
                height = Some(parsed);
                implies_popup = true;
            }
        } else if (k.eq_ignore_ascii_case("popup")
            && (v.is_empty()
                || v == "1"
                || v.eq_ignore_ascii_case("yes")
                || v.eq_ignore_ascii_case("true")))
            || ((k.eq_ignore_ascii_case("toolbar")
                || k.eq_ignore_ascii_case("menubar")
                || k.eq_ignore_ascii_case("location")
                || k.eq_ignore_ascii_case("status"))
                && (v == "0" || v.eq_ignore_ascii_case("no") || v.eq_ignore_ascii_case("false")))
        {
            implies_popup = true;
        }
    }
    (width, height, implies_popup)
}

/// Origin of a keyboard event dispatched toward a browser WebView.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum KeyEventSource {
    /// Physical user key event originating inside the guest WebView.
    User,
    /// Synthetic key event emitted by Agent `browser_keypress` automation.
    Agent,
}

impl KeyEventSource {
    /// Returns the wire label (`"user"` or `"agent"`).
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Agent => "agent",
        }
    }
}

/// Browser shell shortcuts reserved by the host frame (never stolen by guest pages).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ShellShortcut {
    /// `Cmd/Ctrl + T`: open a new browser tab.
    NewTab,
    /// `Cmd/Ctrl + L`: focus the browser address bar.
    FocusAddressBar,
    /// `Cmd/Ctrl + R` (optionally with `Shift`): reload the active browser tab.
    Reload,
}

impl ShellShortcut {
    /// Returns the canonical camelCase shortcut identifier emitted to TSX.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NewTab => "newTab",
            Self::FocusAddressBar => "focusAddressBar",
            Self::Reload => "reload",
        }
    }
}

/// Keyboard input descriptor classified by [`classify_key_event`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GuestKeyEvent<'a> {
    /// Key name (case-insensitive for ASCII letters, e.g. `"t"`, `"L"`, `"Enter"`).
    pub key: &'a str,
    /// Ctrl modifier pressed.
    pub ctrl: bool,
    /// Command/Meta/Super modifier pressed.
    pub meta: bool,
    /// Alt/Option modifier pressed.
    pub alt: bool,
    /// Shift modifier pressed.
    pub shift: bool,
    /// Source of the key event (`User` vs `Agent`).
    pub source: KeyEventSource,
}

/// Routing policy returned by [`classify_key_event`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GuestKeyAction {
    /// Consume at the browser shell level and emit the shortcut event to TSX.
    ShellShortcut(ShellShortcut),
    /// Deliver to the guest page first; only fall back to host if the guest ignores it.
    GuestFirst,
    /// Strictly scope inside the target guest WebView (never trigger shell shortcuts or host Composer).
    GuestOnlyAgent,
}

/// Enforces Guest-first keyboard isolation and strict `Agent` keypress scoping.
pub fn classify_key_event(event: &GuestKeyEvent<'_>) -> GuestKeyAction {
    if event.source == KeyEventSource::Agent {
        return GuestKeyAction::GuestOnlyAgent;
    }
    let primary_mod = event.ctrl || event.meta;
    if !primary_mod || event.alt {
        return GuestKeyAction::GuestFirst;
    }
    if event.key.eq_ignore_ascii_case("t") && !event.shift {
        return GuestKeyAction::ShellShortcut(ShellShortcut::NewTab);
    }
    if event.key.eq_ignore_ascii_case("l") && !event.shift {
        return GuestKeyAction::ShellShortcut(ShellShortcut::FocusAddressBar);
    }
    if event.key.eq_ignore_ascii_case("r") {
        return GuestKeyAction::ShellShortcut(ShellShortcut::Reload);
    }
    GuestKeyAction::GuestFirst
}

/// Dispatch metadata extracted from `browser.automation.execute.request`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BrowserDispatchContext {
    /// Correlating request identifier.
    pub request_id: String,
    /// Optional registered browser host subscription ID.
    pub subscription_id: Option<String>,
    /// Optional originating agent identifier.
    pub agent_id: Option<String>,
    /// Optional working directory context.
    pub cwd: Option<String>,
    /// Optional owning workspace identifier.
    pub workspace_id: Option<String>,
    /// Keyboard isolation origin (`KeyEventSource::Agent` for all reverse-RPC commands).
    pub key_source: KeyEventSource,
}

/// Successful command execution payload returned by [`BrowserBackend`].
#[derive(Debug, Clone, PartialEq)]
pub struct BrowserCommandOutput {
    /// Structured command result JSON.
    pub result: Value,
    /// Optional JS dialogs (`alert`/`confirm`/`prompt`) observed during execution.
    pub dialogs: Vec<Value>,
}

/// Stable error payload returned by [`BrowserBackend`] or dispatcher validation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BrowserDispatchError {
    /// Stable snake_case error code.
    pub code: String,
    /// Human-readable error message.
    pub message: String,
}

impl BrowserDispatchError {
    /// Creates a new [`BrowserDispatchError`].
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
        }
    }
}

impl fmt::Display for BrowserDispatchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for BrowserDispatchError {}

/// Boxed future returned by [`BrowserBackend::execute`] (pure `std`, `wasm32`-clean).
pub type BrowserBackendFuture =
    Pin<Box<dyn Future<Output = Result<BrowserCommandOutput, BrowserDispatchError>> + Send>>;

/// Platform backend implementing the 22 browser automation commands.
pub trait BrowserBackend: Send + Sync {
    /// Executes a validated browser automation command strictly within the target context.
    fn execute(
        &self,
        ctx: BrowserDispatchContext,
        command: BrowserAutomationCommand,
    ) -> BrowserBackendFuture;
}

/// Client-side reverse-RPC dispatcher for `browser.automation.execute.request` ↔ `.response`.
pub struct BrowserAutomationDispatcher {
    backend: Arc<dyn BrowserBackend>,
}

impl fmt::Debug for BrowserAutomationDispatcher {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BrowserAutomationDispatcher").finish()
    }
}

impl BrowserAutomationDispatcher {
    /// Creates a dispatcher delegating validated commands to `backend`.
    pub fn new(backend: Arc<dyn BrowserBackend>) -> Self {
        Self { backend }
    }

    /// Strictly decodes, validates, dispatches, and formats a `browser.automation.execute.response`.
    pub async fn dispatch_raw_json(&self, raw_json: &str) -> Value {
        let best_effort_req_id = serde_json::from_str::<Value>(raw_json)
            .ok()
            .and_then(|v| {
                v.get("requestId")
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned)
            })
            .unwrap_or_default();

        let request: BrowserAutomationExecuteRequest = match serde_json::from_str(raw_json) {
            Ok(req) => req,
            Err(err) => {
                return format_error_response(
                    &best_effort_req_id,
                    "invalid_browser_request",
                    &format!("Strict request decode failed: {err}"),
                );
            }
        };

        if request.kind != "browser.automation.execute.request" {
            return format_error_response(
                &request.request_id,
                "invalid_browser_request",
                "Unexpected message type for browser automation dispatcher",
            );
        }

        if let Err(err) = validate_command(&request.command) {
            return format_error_response(&request.request_id, &err.code, &err.message);
        }

        let ctx = BrowserDispatchContext {
            request_id: request.request_id.clone(),
            subscription_id: request.subscription_id,
            agent_id: request.agent_id,
            cwd: request.cwd,
            workspace_id: request.workspace_id,
            key_source: KeyEventSource::Agent,
        };

        match self.backend.execute(ctx, request.command).await {
            Ok(output) => format_ok_response(&request.request_id, output),
            Err(err) => format_error_response(&request.request_id, &err.code, &err.message),
        }
    }
}

fn validate_command(command: &BrowserAutomationCommand) -> Result<(), BrowserDispatchError> {
    match command {
        BrowserAutomationCommand::ListTabs { .. } => Ok(()),
        BrowserAutomationCommand::NewTab { args } => {
            if let Some(url) = args.url.as_deref() {
                validate_browser_url(url)
                    .map_err(|msg| BrowserDispatchError::new("invalid_browser_url", msg))?;
            }
            Ok(())
        }
        BrowserAutomationCommand::Snapshot { args }
        | BrowserAutomationCommand::Back { args }
        | BrowserAutomationCommand::Forward { args }
        | BrowserAutomationCommand::Reload { args }
        | BrowserAutomationCommand::CloseTab { args } => {
            require_non_empty(&args.browser_id, "browserId")
        }
        BrowserAutomationCommand::Navigate { args } => {
            require_browser_id_in_value(args)?;
            let url = args
                .get("url")
                .and_then(Value::as_str)
                .ok_or_else(|| BrowserDispatchError::new("invalid_browser_url", "missing 'url'"))?;
            validate_browser_url(url)
                .map_err(|msg| BrowserDispatchError::new("invalid_browser_url", msg))?;
            validate_optional_refs(args)
        }
        BrowserAutomationCommand::Click { args }
        | BrowserAutomationCommand::Fill { args }
        | BrowserAutomationCommand::Hover { args }
        | BrowserAutomationCommand::Select { args }
        | BrowserAutomationCommand::Upload { args } => {
            require_browser_id_in_value(args)?;
            require_ref_in_value(args, "ref")?;
            validate_optional_refs(args)
        }
        BrowserAutomationCommand::Drag { args } => {
            require_browser_id_in_value(args)?;
            validate_optional_refs(args)?;
            let has_from_to = args.get("fromRef").is_some() && args.get("toRef").is_some();
            let has_src_dst = args.get("sourceRef").is_some() && args.get("targetRef").is_some();
            if !has_from_to && !has_src_dst {
                return Err(BrowserDispatchError::new(
                    "invalid_element_ref",
                    "drag requires ('fromRef' and 'toRef') or ('sourceRef' and 'targetRef')",
                ));
            }
            Ok(())
        }
        BrowserAutomationCommand::Wait { args }
        | BrowserAutomationCommand::Type { args }
        | BrowserAutomationCommand::Keypress { args }
        | BrowserAutomationCommand::Screenshot { args }
        | BrowserAutomationCommand::Logs { args }
        | BrowserAutomationCommand::Evaluate { args }
        | BrowserAutomationCommand::Scroll { args }
        | BrowserAutomationCommand::Resize { args } => {
            require_browser_id_in_value(args)?;
            validate_optional_refs(args)
        }
    }
}

fn require_non_empty(value: &str, field: &str) -> Result<(), BrowserDispatchError> {
    if value.trim().is_empty() {
        return Err(BrowserDispatchError::new(
            "invalid_browser_arguments",
            format!("'{field}' must be non-empty"),
        ));
    }
    Ok(())
}

fn require_browser_id_in_value(args: &Value) -> Result<(), BrowserDispatchError> {
    match args.get("browserId").and_then(Value::as_str) {
        Some(id) if !id.trim().is_empty() => Ok(()),
        _ => Err(BrowserDispatchError::new(
            "invalid_browser_arguments",
            "Missing required non-empty 'browserId'",
        )),
    }
}

fn require_ref_in_value(args: &Value, key: &str) -> Result<(), BrowserDispatchError> {
    let val = args.get(key).and_then(Value::as_str).ok_or_else(|| {
        BrowserDispatchError::new(
            "invalid_element_ref",
            format!("Missing required element reference '{key}'"),
        )
    })?;
    validate_element_ref(val)
        .map_err(|msg| BrowserDispatchError::new("invalid_element_ref", format!("'{key}': {msg}")))
}

fn validate_optional_refs(args: &Value) -> Result<(), BrowserDispatchError> {
    let Some(obj) = args.as_object() else {
        return Ok(());
    };
    for key in ["ref", "fromRef", "toRef", "sourceRef", "targetRef"] {
        if let Some(val) = obj.get(key) {
            let ref_str = val.as_str().ok_or_else(|| {
                BrowserDispatchError::new(
                    "invalid_element_ref",
                    format!("'{key}' must be a string matching ^@e[0-9]+$"),
                )
            })?;
            validate_element_ref(ref_str).map_err(|msg| {
                BrowserDispatchError::new("invalid_element_ref", format!("'{key}': {msg}"))
            })?;
        }
    }
    Ok(())
}

fn format_ok_response(request_id: &str, output: BrowserCommandOutput) -> Value {
    let mut payload = json!({
        "requestId": request_id,
        "ok": true,
        "result": output.result,
    });
    if !output.dialogs.is_empty()
        && let Some(obj) = payload.as_object_mut()
    {
        obj.insert("dialogs".to_owned(), Value::Array(output.dialogs));
    }
    json!({
        "type": "browser.automation.execute.response",
        "payload": payload,
    })
}

fn format_error_response(request_id: &str, code: &str, message: &str) -> Value {
    json!({
        "type": "browser.automation.execute.response",
        "payload": {
            "requestId": request_id,
            "ok": false,
            "error": {
                "code": code,
                "message": message,
            }
        }
    })
}
