//! TSP v1 wire constants, zero-trust `hello.kinds` whitelist, and APC parser.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

pub const PROTOCOL_VERSION: u32 = 1;
pub const DEFAULT_APC_LIMIT: usize = 65_536;
pub const DEFAULT_CREDITS: u32 = 2;
pub const MAX_BLOB_BYTES: usize = 16 * 1024 * 1024;

/// Zero-trust `hello.kinds` whitelist.
///
/// Explicitly EXCLUDES `web` (arbitrary URL WebView / SSRF risk) and `media`
/// (local file path read risk). Includes M4 native `lyrel.ast_diff` and
/// `lyrel.markdown` kinds (rendered on the client per ADR-0012).
pub const SAFE_KINDS: &[&str] = &[
    "col",
    "row",
    "card",
    "section",
    "rule",
    "spacer",
    "text",
    "md",
    "code",
    "diff",
    "ansi",
    "rows",
    "kv",
    "stats",
    "table",
    "tree",
    "json",
    "badge",
    "kbd",
    "icon",
    "image",
    "list",
    "item",
    "tabs",
    "picker",
    "spinner",
    "shimmer",
    "elapsed",
    "rate",
    "progress",
    "meter",
    "chart",
    "effort",
    "editor",
    "input",
    "button",
    "status",
    "seg",
    "toast",
    "overlay",
    "tool",
    "agent",
    "checklist",
    "block",
    "select",
    "switch",
    "slider",
    "field",
    "otp",
    "buttons",
    "avatar",
    "avatars",
    "breadcrumb",
    "pager",
    "empty",
    "skeleton",
    "menu",
    "menubar",
    "nav",
    "split",
    "scroll",
    "carousel",
    "message",
    "attachment",
    "trace",
    "stacktrace",
    "suggestions",
    "questions",
    "el",
    "lyrel.ast_diff",
    "lyrel.markdown",
];

/// Terminal features advertised in `hello` reply.
pub const TERMINAL_FEATURES: &[&str] =
    &["blobs", "settle", "adopt", "dock", "flow", "font", "scroll"];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    #[default]
    Inline,
    Screen,
    Flow,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Font {
    #[default]
    Mono,
    Sans,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Region {
    Main,
    Dock,
    Layer,
}

impl Region {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Main => "main",
            Self::Dock => "dock",
            Self::Layer => "layer",
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        match id {
            "main" => Some(Self::Main),
            "dock" => Some(Self::Dock),
            "layer" => Some(Self::Layer),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct WireNode {
    pub id: String,
    pub k: String,
    #[serde(default, skip_serializing_if = "Map::is_empty")]
    pub p: Map<String, Value>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub c: Vec<Self>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpenMsg {
    pub id: String,
    #[serde(default)]
    pub mode: Option<Mode>,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub role: Option<String>,
    #[serde(default)]
    pub listen: Option<bool>,
    #[serde(default)]
    pub adopt: Option<bool>,
    #[serde(default)]
    pub closable: Option<bool>,
    #[serde(default)]
    pub font: Option<Font>,
    #[serde(default)]
    pub chat: Option<bool>,
    #[serde(default)]
    pub sendable: Option<bool>,
}

fn default_true() -> bool {
    true
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CloseMsg {
    pub id: String,
    #[serde(default = "default_true")]
    pub keep: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SheetMsg {
    #[serde(default)]
    pub sf: Option<String>,
    pub name: String,
    #[serde(default)]
    pub css: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FrameMsg {
    pub sf: String,
    pub s: u64,
    #[serde(default)]
    pub ops: Vec<Value>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedApc<'a> {
    pub verb: &'a str,
    pub params: Vec<(&'a str, &'a str)>,
    pub body: &'a [u8],
}

impl<'a> ParsedApc<'a> {
    pub fn param(&self, name: &str) -> Option<&'a str> {
        self.params
            .iter()
            .find_map(|(k, v)| (*k == name).then_some(*v))
    }
}

/// Parses the content after `ESC _ tsp;` (without terminator):
/// `<verb>[;k=v]*;<body>`.
pub fn parse_apc_content(content: &[u8]) -> Option<ParsedApc<'_>> {
    let semi = content.iter().position(|&b| b == b';')?;
    let verb = std::str::from_utf8(&content[..semi]).ok()?;
    let mut pos = semi + 1;
    let mut params = Vec::new();
    while let Some(len) = content[pos..].iter().position(|&b| b == b';') {
        let segment = &content[pos..pos + len];
        let Some((k, v)) = parse_param(segment) else {
            break;
        };
        params.push((k, v));
        pos += len + 1;
    }
    Some(ParsedApc {
        verb,
        params,
        body: &content[pos..],
    })
}

fn parse_param(segment: &[u8]) -> Option<(&str, &str)> {
    let eq = segment.iter().position(|&b| b == b'=')?;
    let (key, val) = (&segment[..eq], &segment[eq + 1..]);
    if key.is_empty()
        || !key
            .iter()
            .all(|&b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        || !val.iter().all(|&b| (0x21..=0x7e).contains(&b) && b != b';')
    {
        return None;
    }
    Some((
        std::str::from_utf8(key).ok()?,
        std::str::from_utf8(val).ok()?,
    ))
}

pub fn blob_sha256_hex(data: &[u8]) -> String {
    use sha2::{Digest as _, Sha256};
    use std::fmt::Write as _;
    let digest = Sha256::digest(data);
    let mut out = String::with_capacity(64);
    for b in digest {
        let _ = write!(out, "{b:02x}");
    }
    out
}
