//! Canonical diff comparison specification parsing and validation.

use std::path::PathBuf;

use lyrel_protocol::session::checkout_forge::{CheckoutDiffRequest, DiffSubscribeRequest};
use serde_json::Value;

use crate::checkout_ops::{CheckoutOpError, validate_checkout_cwd};
use crate::file_guard::DaemonStateGuard;

use super::normalize_diff_cwd_key;

/// Canonical diff comparison specification used as the aggregation key across subscribers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompareSpec {
    /// Canonical working directory path.
    pub cwd: PathBuf,
    /// Normalized lowercase path key for deduplication.
    pub cwd_key: String,
    /// Compare mode (`"range"`, `"working_tree"`, `"staged"`, `"unstaged"`, `"commit"`).
    pub mode: String,
    /// Base git ref/SHA or sentinel (`"HEAD"`, `"INDEX"`, `""`).
    pub base: String,
    /// Head git ref/SHA or sentinel (`"WORKTREE"`, `"INDEX"`, `"HEAD"`).
    pub head: String,
    /// Optional explicit merge-base override or flag (`"true"`/`"false"`/`"<sha>"`).
    pub merge_base: Option<String>,
    /// Whether whitespace changes are ignored.
    pub ignore_whitespace: bool,
    /// Whether Rust UTF-16 syntax highlight runs are emitted.
    pub highlight: bool,
}

impl CompareSpec {
    /// Produces the deterministic aggregation key shared by identical subscribers.
    pub fn compare_key(&self) -> String {
        format!(
            "{}|{}|{}|{}|{}|{}|{}",
            self.cwd_key,
            self.mode,
            self.base,
            self.head,
            self.merge_base.as_deref().unwrap_or(""),
            u8::from(self.ignore_whitespace),
            u8::from(self.highlight),
        )
    }

    /// Parses a [`DiffSubscribeRequest`] into a validated [`CompareSpec`].
    pub fn from_diff_subscribe(
        req: &DiffSubscribeRequest,
        file_guard: &DaemonStateGuard,
    ) -> Result<Self, CheckoutOpError> {
        let cwd = validate_checkout_cwd(&req.cwd, file_guard)?;
        let cwd_key = normalize_diff_cwd_key(&cwd);
        let base = req.base.trim().to_owned();
        let head = req.head.trim().to_owned();
        let mode = classify_range_mode(&base, &head);
        if mode == "range" {
            validate_ref_token(&base, "base")?;
            validate_ref_token(&head, "head")?;
        }
        let merge_base = req
            .merge_base
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        if let Some(ref mb) = merge_base {
            validate_ref_token(mb, "mergeBase")?;
        }
        Ok(Self {
            cwd,
            cwd_key,
            mode,
            base,
            head,
            merge_base,
            ignore_whitespace: req.ignore_whitespace.unwrap_or(false),
            highlight: req.highlight.unwrap_or(true),
        })
    }

    /// Parses a [`CheckoutDiffRequest`] (`compare` JSON object or string) into a [`CompareSpec`].
    pub fn from_checkout_diff(
        req: &CheckoutDiffRequest,
        file_guard: &DaemonStateGuard,
    ) -> Result<Self, CheckoutOpError> {
        let cwd = validate_checkout_cwd(&req.cwd, file_guard)?;
        let cwd_key = normalize_diff_cwd_key(&cwd);

        let mut mode = "working_tree".to_owned();
        let mut base = "HEAD".to_owned();
        let mut head = "WORKTREE".to_owned();
        let mut merge_base = None;
        let mut ignore_whitespace = false;
        let mut highlight = true;

        match &req.compare {
            Value::String(s) => match s.trim().to_ascii_lowercase().as_str() {
                "staged" | "index" => {
                    mode = "staged".to_owned();
                    base = "HEAD".to_owned();
                    head = "INDEX".to_owned();
                }
                "unstaged" => {
                    mode = "unstaged".to_owned();
                    base = "INDEX".to_owned();
                    head = "WORKTREE".to_owned();
                }
                _ => {
                    mode = "working_tree".to_owned();
                    base = "HEAD".to_owned();
                    head = "WORKTREE".to_owned();
                }
            },
            Value::Object(map) => {
                ignore_whitespace = map
                    .get("ignoreWhitespace")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                highlight = map
                    .get("highlight")
                    .and_then(Value::as_bool)
                    .unwrap_or(true);
                merge_base = map.get("mergeBase").and_then(|v| match v {
                    Value::String(s) if !s.trim().is_empty() => Some(s.trim().to_owned()),
                    Value::Bool(true) => Some("auto".to_owned()),
                    _ => None,
                });

                let raw_mode = map
                    .get("mode")
                    .or_else(|| map.get("kind"))
                    .and_then(Value::as_str)
                    .map(|s| s.trim().to_ascii_lowercase());

                match raw_mode.as_deref() {
                    Some("staged") | Some("index") => {
                        mode = "staged".to_owned();
                        base = "HEAD".to_owned();
                        head = "INDEX".to_owned();
                    }
                    Some("unstaged") => {
                        mode = "unstaged".to_owned();
                        base = "INDEX".to_owned();
                        head = "WORKTREE".to_owned();
                    }
                    Some("working_tree") | Some("working") | Some("uncommitted") => {
                        mode = "working_tree".to_owned();
                        base = "HEAD".to_owned();
                        head = "WORKTREE".to_owned();
                    }
                    Some("commit") => {
                        let sha = map
                            .get("sha")
                            .or_else(|| map.get("commit"))
                            .or_else(|| map.get("head"))
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .ok_or_else(|| {
                                CheckoutOpError::new("invalid_compare", "commit sha is required")
                            })?;
                        validate_ref_token(sha, "sha")?;
                        mode = "commit".to_owned();
                        base = "".to_owned();
                        head = sha.to_owned();
                    }
                    _ => {
                        if let (Some(b), Some(h)) = (
                            map.get("base").and_then(Value::as_str),
                            map.get("head").and_then(Value::as_str),
                        ) {
                            base = b.trim().to_owned();
                            head = h.trim().to_owned();
                            mode = classify_range_mode(&base, &head);
                            if mode == "range" {
                                validate_ref_token(&base, "base")?;
                                validate_ref_token(&head, "head")?;
                            }
                        } else if let Some(b) = map
                            .get("base")
                            .or_else(|| map.get("baseRef"))
                            .and_then(Value::as_str)
                        {
                            base = b.trim().to_owned();
                            validate_ref_token(&base, "base")?;
                            head = "WORKTREE".to_owned();
                            mode = "working_tree_vs_ref".to_owned();
                        }
                    }
                }
            }
            _ => {}
        }

        Ok(Self {
            cwd,
            cwd_key,
            mode,
            base,
            head,
            merge_base,
            ignore_whitespace,
            highlight,
        })
    }
}

fn classify_range_mode(base: &str, head: &str) -> String {
    let b = base.to_ascii_uppercase();
    let h = head.to_ascii_uppercase();
    if (b == "HEAD" || b.is_empty())
        && matches!(h.as_str(), "WORKTREE" | "WORKING_TREE" | "UNCOMMITTED")
    {
        "working_tree".to_owned()
    } else if (b == "HEAD" || b.is_empty()) && h == "INDEX" {
        "staged".to_owned()
    } else if b == "INDEX" && matches!(h.as_str(), "WORKTREE" | "WORKING_TREE") {
        "unstaged".to_owned()
    } else if matches!(h.as_str(), "WORKTREE" | "WORKING_TREE") && !base.is_empty() {
        "working_tree_vs_ref".to_owned()
    } else {
        "range".to_owned()
    }
}

fn validate_ref_token(raw: &str, label: &str) -> Result<(), CheckoutOpError> {
    if raw.is_empty() || raw.starts_with('-') || raw.contains('\0') {
        return Err(CheckoutOpError::new(
            "invalid_compare",
            format!("invalid {label} ref"),
        ));
    }
    Ok(())
}
