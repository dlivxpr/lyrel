//! Browser automation Session RPC domain (`2` inbound / `2` outbound).
//!
//! `browser.automation.execute.request` is a **reverse RPC** sent Daemon → Client
//! (outbound) while `browser.automation.execute.response` is sent Client → Daemon
//! (inbound).
//!
//! The 4 structs matching Paseo `v0.22.4` `.strict()` schemas are the **only** types
//! in `lyrel-protocol` allowed to carry `#[serde(deny_unknown_fields)]`:
//! - [`BrowserAutomationTabTarget`]
//! - [`BrowserAutomationListTabsArgs`]
//! - [`BrowserAutomationNewTabArgs`]
//! - [`BrowserAutomationExecuteRequest`]

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::validation::WireDecodeError;

/// Exact Paseo `v0.22.4` inbound wire tags owned by [`BrowserAutomationInbound`].
pub const INBOUND_TAGS: &[&str] = &[
    "browser.host.register.request",
    "browser.automation.execute.response",
];

/// Exact Paseo `v0.22.4` outbound wire tags owned by [`BrowserAutomationOutbound`].
pub const OUTBOUND_TAGS: &[&str] = &[
    "browser.host.register.response",
    "browser.automation.execute.request",
];

/// Canonical names of all `22` reverse-RPC commands in [`BrowserAutomationCommand`].
pub const BROWSER_AUTOMATION_COMMANDS: [&str; 22] = [
    "list_tabs",
    "new_tab",
    "snapshot",
    "click",
    "fill",
    "wait",
    "type",
    "keypress",
    "navigate",
    "back",
    "forward",
    "reload",
    "screenshot",
    "upload",
    "select",
    "hover",
    "drag",
    "logs",
    "evaluate",
    "scroll",
    "resize",
    "close_tab",
];

/// Canonical names of all `23` internal Agent browser tools (`browser_list_hosts` plus the `22` commands).
pub const BROWSER_TOOL_NAMES: [&str; 23] = [
    "browser_list_hosts",
    "browser_list_tabs",
    "browser_new_tab",
    "browser_snapshot",
    "browser_click",
    "browser_fill",
    "browser_wait",
    "browser_type",
    "browser_keypress",
    "browser_navigate",
    "browser_back",
    "browser_forward",
    "browser_reload",
    "browser_screenshot",
    "browser_upload",
    "browser_hover",
    "browser_select",
    "browser_drag",
    "browser_logs",
    "browser_evaluate",
    "browser_scroll",
    "browser_resize",
    "browser_close_tab",
];

/// Validates that a browser navigation URL uses `http:` or `https:`, has a non-empty host,
/// and contains no ASCII whitespace or control characters.
pub fn validate_browser_url(url: &str) -> Result<(), &'static str> {
    if url.is_empty() {
        return Err("browser URL must not be empty");
    }
    if url.bytes().any(|b| b <= 0x20 || b == 0x7f) {
        return Err("browser URL must not contain whitespace or control characters");
    }
    let rest = if let Some(after) = url
        .get(..7)
        .filter(|p| p.eq_ignore_ascii_case("http://"))
        .map(|_| &url[7..])
    {
        after
    } else if let Some(after) = url
        .get(..8)
        .filter(|p| p.eq_ignore_ascii_case("https://"))
        .map(|_| &url[8..])
    {
        after
    } else {
        return Err("browser URL must use http:// or https:// scheme");
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let hostport = authority
        .rsplit_once('@')
        .map_or(authority, |(_, after)| after);
    let host = if let Some(bracketed) = hostport.strip_prefix('[') {
        let Some((ipv6, _after)) = bracketed.split_once(']') else {
            return Err("browser URL has malformed IPv6 host");
        };
        ipv6
    } else {
        hostport.split(':').next().unwrap_or("")
    };
    if host.is_empty() {
        return Err("browser URL must include a non-empty host");
    }
    Ok(())
}

/// Returns `true` when `url` passes [`validate_browser_url`].
pub fn is_valid_browser_url(url: &str) -> bool {
    validate_browser_url(url).is_ok()
}

/// Validates that an element reference matches `/^@e\d+$/`.
pub fn validate_element_ref(reference: &str) -> Result<(), &'static str> {
    let Some(digits) = reference.strip_prefix("@e") else {
        return Err("element ref must start with '@e' followed by ASCII digits");
    };
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return Err("element ref must match ^@e[0-9]+$");
    }
    Ok(())
}

/// Returns `true` when `reference` matches `/^@e\d+$/`.
pub fn is_valid_element_ref(reference: &str) -> bool {
    validate_element_ref(reference).is_ok()
}

/// Strict tab target argument matching Paseo's `BrowserAutomationTabTargetSchema.strict()`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BrowserAutomationTabTarget {
    /// Identifier returned by `new_tab` or `list_tabs`.
    pub browser_id: String,
}

/// Strict empty arguments object matching Paseo's `list_tabs` `.strict()`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BrowserAutomationListTabsArgs {}

/// Strict arguments object matching Paseo's `new_tab` `.strict()`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BrowserAutomationNewTabArgs {
    /// Optional initial HTTP/HTTPS URL to open.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
}

/// Discriminated union of all `22` browser automation commands defined in Paseo `v0.22.4`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "command", rename_all = "snake_case")]
pub enum BrowserAutomationCommand {
    /// List open tabs.
    ListTabs {
        /// Strict empty args object.
        #[serde(default)]
        args: BrowserAutomationListTabsArgs,
    },
    /// Open a new tab.
    NewTab {
        /// Strict new-tab args object.
        #[serde(default)]
        args: BrowserAutomationNewTabArgs,
    },
    /// Capture an accessibility snapshot of a tab.
    Snapshot {
        /// Strict tab target.
        args: BrowserAutomationTabTarget,
    },
    /// Click an element reference.
    Click {
        /// Extended click args (non-strict in Paseo).
        args: Value,
    },
    /// Fill a text input reference.
    Fill {
        /// Extended fill args (non-strict in Paseo).
        args: Value,
    },
    /// Wait for text or URL condition.
    Wait {
        /// Extended wait args (non-strict in Paseo).
        args: Value,
    },
    /// Type raw text into the focused element or ref.
    Type {
        /// Extended type args (non-strict in Paseo).
        args: Value,
    },
    /// Send a keypress event.
    Keypress {
        /// Extended keypress args (non-strict in Paseo).
        args: Value,
    },
    /// Navigate a tab to an HTTP/HTTPS URL.
    Navigate {
        /// Extended navigate args (non-strict in Paseo).
        args: Value,
    },
    /// Navigate backward in tab history.
    Back {
        /// Strict tab target.
        args: BrowserAutomationTabTarget,
    },
    /// Navigate forward in tab history.
    Forward {
        /// Strict tab target.
        args: BrowserAutomationTabTarget,
    },
    /// Reload the active tab page.
    Reload {
        /// Strict tab target.
        args: BrowserAutomationTabTarget,
    },
    /// Capture a screenshot of a tab.
    Screenshot {
        /// Extended screenshot args (non-strict in Paseo).
        args: Value,
    },
    /// Upload files to an input reference.
    Upload {
        /// Extended upload args (non-strict in Paseo).
        args: Value,
    },
    /// Select an option on a `<select>` reference.
    Select {
        /// Extended select args (non-strict in Paseo).
        args: Value,
    },
    /// Hover over an element reference.
    Hover {
        /// Extended hover args (non-strict in Paseo).
        args: Value,
    },
    /// Drag one element reference onto another.
    Drag {
        /// Extended drag args (non-strict in Paseo).
        args: Value,
    },
    /// Fetch console/network logs for a tab.
    Logs {
        /// Extended logs args (non-strict in Paseo).
        args: Value,
    },
    /// Evaluate JavaScript in a tab context.
    Evaluate {
        /// Extended evaluate args (non-strict in Paseo).
        args: Value,
    },
    /// Scroll a tab viewport or element.
    Scroll {
        /// Extended scroll args (non-strict in Paseo).
        args: Value,
    },
    /// Resize a tab viewport.
    Resize {
        /// Extended resize args (non-strict in Paseo).
        args: Value,
    },
    /// Close an open tab.
    CloseTab {
        /// Strict tab target.
        args: BrowserAutomationTabTarget,
    },
}

impl BrowserAutomationCommand {
    /// Returns the exact snake_case wire command name for this variant.
    pub const fn name(&self) -> &'static str {
        match self {
            Self::ListTabs { .. } => "list_tabs",
            Self::NewTab { .. } => "new_tab",
            Self::Snapshot { .. } => "snapshot",
            Self::Click { .. } => "click",
            Self::Fill { .. } => "fill",
            Self::Wait { .. } => "wait",
            Self::Type { .. } => "type",
            Self::Keypress { .. } => "keypress",
            Self::Navigate { .. } => "navigate",
            Self::Back { .. } => "back",
            Self::Forward { .. } => "forward",
            Self::Reload { .. } => "reload",
            Self::Screenshot { .. } => "screenshot",
            Self::Upload { .. } => "upload",
            Self::Select { .. } => "select",
            Self::Hover { .. } => "hover",
            Self::Drag { .. } => "drag",
            Self::Logs { .. } => "logs",
            Self::Evaluate { .. } => "evaluate",
            Self::Scroll { .. } => "scroll",
            Self::Resize { .. } => "resize",
            Self::CloseTab { .. } => "close_tab",
        }
    }
}

/// Request payload for `browser.host.register.request` (Client → Daemon).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserHostRegisterRequest {
    /// Correlating request identifier.
    pub request_id: String,
    /// Host kind descriptor (e.g. `"desktop"`).
    pub host_kind: String,
    /// Optional human-readable host label.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// Optional UUID instance identifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instance_id: Option<String>,
    /// Supported browser automation command names.
    pub supported_commands: Vec<String>,
}

/// Reverse-RPC request payload for `browser.automation.execute.request` (Daemon → Client).
///
/// Strictly rejects unknown top-level fields to match Paseo's `.strict()` contract.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BrowserAutomationExecuteRequest {
    /// Discriminator tag (always `"browser.automation.execute.request"`).
    #[serde(rename = "type")]
    pub kind: String,
    /// Optional subscription identifier identifying the registered host.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subscription_id: Option<String>,
    /// Correlating request identifier.
    pub request_id: String,
    /// Optional originating agent identifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    /// Optional working directory context.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// Optional workspace identifier context.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<String>,
    /// Command invocation payload.
    pub command: BrowserAutomationCommand,
}

/// Inbound Session RPC variants for the `BrowserAutomation` domain (`2` variants).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "type")]
pub enum BrowserAutomationInbound {
    /// `browser.host.register.request`
    #[serde(rename = "browser.host.register.request")]
    HostRegisterRequest(BrowserHostRegisterRequest),
    /// `browser.automation.execute.response` (Client → Daemon reverse-RPC reply)
    #[serde(rename = "browser.automation.execute.response")]
    ExecuteResponse {
        /// Execution result payload (`{ requestId, ok, result | error, dialogs? }`).
        payload: Value,
    },
}

impl BrowserAutomationInbound {
    /// Returns the exact wire `"type"` tag for this message.
    pub const fn wire_type(&self) -> &'static str {
        match self {
            Self::HostRegisterRequest(_) => "browser.host.register.request",
            Self::ExecuteResponse { .. } => "browser.automation.execute.response",
        }
    }
}

/// Outbound Session RPC variants for the `BrowserAutomation` domain (`2` variants).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(untagged)]
pub enum BrowserAutomationOutbound {
    /// `browser.host.register.response`
    HostRegisterResponse(BrowserHostRegisterResponseEnvelope),
    /// `browser.automation.execute.request` (Daemon → Client reverse RPC)
    ExecuteRequest(BrowserAutomationExecuteRequest),
}

/// Tagged envelope for `browser.host.register.response`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct BrowserHostRegisterResponseEnvelope {
    /// Wire discriminator tag (`"browser.host.register.response"`).
    #[serde(rename = "type")]
    pub kind: &'static str,
    /// Response payload.
    pub payload: Value,
}

impl BrowserAutomationOutbound {
    /// Returns the exact wire `"type"` tag for this message.
    pub const fn wire_type(&self) -> &'static str {
        match self {
            Self::HostRegisterResponse(_) => "browser.host.register.response",
            Self::ExecuteRequest(_) => "browser.automation.execute.request",
        }
    }
}

#[derive(Deserialize)]
struct PayloadWrapper<T> {
    payload: T,
}

fn parse<T: serde::de::DeserializeOwned>(raw_json: &str) -> Result<T, WireDecodeError> {
    serde_json::from_str(raw_json).map_err(|err| WireDecodeError::malformed(err.to_string()))
}

pub(super) fn decode_inbound(
    tag: &str,
    raw_json: &str,
) -> Result<Option<BrowserAutomationInbound>, WireDecodeError> {
    let msg = match tag {
        "browser.host.register.request" => {
            BrowserAutomationInbound::HostRegisterRequest(parse(raw_json)?)
        }
        "browser.automation.execute.response" => BrowserAutomationInbound::ExecuteResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        _ => return Ok(None),
    };
    Ok(Some(msg))
}

pub(super) fn decode_outbound(
    tag: &str,
    raw_json: &str,
) -> Result<Option<BrowserAutomationOutbound>, WireDecodeError> {
    let msg = match tag {
        "browser.host.register.response" => {
            BrowserAutomationOutbound::HostRegisterResponse(BrowserHostRegisterResponseEnvelope {
                kind: "browser.host.register.response",
                payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
            })
        }
        "browser.automation.execute.request" => {
            let req: BrowserAutomationExecuteRequest = parse(raw_json)?;
            BrowserAutomationOutbound::ExecuteRequest(req)
        }
        _ => return Ok(None),
    };
    Ok(Some(msg))
}
