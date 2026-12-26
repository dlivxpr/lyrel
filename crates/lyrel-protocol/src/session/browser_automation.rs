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
