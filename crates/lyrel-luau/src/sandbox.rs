//! Shared sandboxed Luau VM builder, deadline + cancellation interrupt guard,
//! memory limit enforcement, and `<= 1 KiB` formatter / pattern-backtracking
//! guards for Dual-Half Luau plugins.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use mlua::{Error as LuaError, Lua, Result as LuaResult, StdLib, Table, Value, VmState};

/// Maximum text input length (1 KiB) allowed into window-half formatters and
/// string pattern operations. This is a fast pre-rejection layer on top of the
/// runtime guarantee: vendored Luau 0.663 checks `interrupt(L, -1)` inside
/// `lstrlib` pattern-matching recursion, so backtracking cannot stall past the
/// armed deadline even without these caps.
pub const WINDOW_FORMATTER_MAX_BYTES: usize = 1024;

/// Maximum Lua pattern length permitted in window-half string matching.
pub const WINDOW_PATTERN_MAX_BYTES: usize = 128;

/// Maximum number of quantifiers (`*`, `+`, `-`, `?`) permitted in a single
/// window-half Lua pattern to prevent catastrophic backtracking.
pub const WINDOW_PATTERN_MAX_QUANTIFIERS: usize = 4;

/// Shared interrupt state checked by `Lua::set_interrupt` on every VM step.
#[derive(Debug)]
pub struct ExecutionGuard {
    cancelled: Arc<AtomicBool>,
    deadline_ns: AtomicU64,
    epoch: Instant,
    timed_out: AtomicBool,
}

impl ExecutionGuard {
    pub fn new(cancelled: Arc<AtomicBool>) -> Arc<Self> {
        Arc::new(Self {
            cancelled,
            deadline_ns: AtomicU64::new(u64::MAX),
            epoch: Instant::now(),
            timed_out: AtomicBool::new(false),
        })
    }

    /// Arm a fresh deadline for the next synchronous or asynchronous call.
    pub fn arm(&self, budget: Duration) {
        self.timed_out.store(false, Ordering::Release);
        let now_ns = self.epoch.elapsed().as_nanos() as u64;
        let deadline = now_ns.saturating_add(budget.as_nanos() as u64);
        self.deadline_ns.store(deadline, Ordering::Release);
    }

    /// Disarm the deadline when idle between calls.
    pub fn disarm(&self) {
        self.deadline_ns.store(u64::MAX, Ordering::Release);
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }

    pub fn did_timeout(&self) -> bool {
        self.timed_out.load(Ordering::Acquire)
    }

    /// Remaining time on the armed deadline, or `None` when disarmed. Unlike
    /// `did_timeout` (which only flips when the Lua interrupt fires) this is
    /// authoritative for Rust-side polling loops such as `lyrel.process.exec`
    /// that hold the worker thread outside VM execution.
    pub fn remaining(&self) -> Option<Duration> {
        let deadline = self.deadline_ns.load(Ordering::Acquire);
        if deadline == u64::MAX {
            return None;
        }
        let now_ns = self.epoch.elapsed().as_nanos() as u64;
        Some(Duration::from_nanos(deadline.saturating_sub(now_ns)))
    }

    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
    }

    fn check(&self) -> LuaResult<VmState> {
        if self.cancelled.load(Ordering::Acquire) {
            return Err(LuaError::RuntimeError(
                "plugin execution cancelled".to_owned(),
            ));
        }
        let deadline = self.deadline_ns.load(Ordering::Acquire);
        if deadline != u64::MAX {
            let now_ns = self.epoch.elapsed().as_nanos() as u64;
            if now_ns >= deadline {
                self.timed_out.store(true, Ordering::Release);
                return Err(LuaError::RuntimeError(
                    "plugin execution time quota exceeded".to_owned(),
                ));
            }
        }
        Ok(VmState::Continue)
    }
}

/// Construct a new sandboxed Luau VM with strict memory limit, safe stdlib
/// subset (no `io`, `os`, `package`, `debug`), and an interrupt hook wired to
/// `guard`.
pub fn create_sandboxed_vm(
    memory_limit_bytes: usize,
    guard: Arc<ExecutionGuard>,
    install_window_string_guards: bool,
) -> LuaResult<Lua> {
    let stdlib = StdLib::COROUTINE
        | StdLib::TABLE
        | StdLib::STRING
        | StdLib::UTF8
        | StdLib::BIT
        | StdLib::MATH
        | StdLib::BUFFER;
    let lua = Lua::new_with(stdlib, mlua::LuaOptions::default())?;
    lua.set_memory_limit(memory_limit_bytes)?;

    // Explicitly strip any host-ambient globals if present.
    let globals = lua.globals();
    for forbidden in [
        "io",
        "os",
        "package",
        "debug",
        "dofile",
        "loadfile",
        "require",
        "collectgarbage",
    ] {
        let _ = globals.set(forbidden, Value::Nil);
    }

    if install_window_string_guards {
        install_pattern_backtracking_guards(&lua)?;
    }

    lua.sandbox(true)?;

    lua.set_interrupt(move |_| guard.check());
    Ok(lua)
}

/// Validates formatter text input against the `<= 1 KiB` window-half cap.
pub fn validate_formatter_input(text: &str) -> Result<(), String> {
    if text.len() > WINDOW_FORMATTER_MAX_BYTES {
        return Err(format!(
            "formatter input length {} bytes exceeds window-half cap of {WINDOW_FORMATTER_MAX_BYTES} bytes",
            text.len()
        ));
    }
    Ok(())
}

/// Validates a Lua pattern string against catastrophic backtracking heuristics
/// (nested quantifiers, excessive quantifiers, excessive pattern length, or
/// pathological frontier/capture nesting).
pub fn validate_safe_pattern(pattern: &str) -> Result<(), String> {
    if pattern.len() > WINDOW_PATTERN_MAX_BYTES {
        return Err(format!(
            "pattern length {} exceeds safe limit of {WINDOW_PATTERN_MAX_BYTES} bytes",
            pattern.len()
        ));
    }

    let bytes = pattern.as_bytes();
    let mut quantifiers = 0usize;
    let mut prev_was_quantifier = false;
    let mut i = 0usize;
    let mut capture_depth = 0usize;

    while i < bytes.len() {
        let b = bytes[i];
        if b == b'%' {
            // Skip escaped literal or character class.
            i += 2;
            prev_was_quantifier = false;
            continue;
        }
        if b == b'(' {
            capture_depth += 1;
            if capture_depth > 4 {
                return Err("pattern capture nesting exceeds safe limit (4)".to_owned());
            }
            prev_was_quantifier = false;
            i += 1;
            continue;
        }
        if b == b')' {
            capture_depth = capture_depth.saturating_sub(1);
            prev_was_quantifier = false;
            i += 1;
            continue;
        }
        if matches!(b, b'*' | b'+' | b'-' | b'?') {
            quantifiers += 1;
            if prev_was_quantifier {
                return Err(
                    "pattern contains adjacent/nested quantifiers (backtracking guard)".to_owned(),
                );
            }
            if quantifiers > WINDOW_PATTERN_MAX_QUANTIFIERS {
                return Err(format!(
                    "pattern contains {quantifiers} quantifiers (max {WINDOW_PATTERN_MAX_QUANTIFIERS} for backtracking guard)"
                ));
            }
            prev_was_quantifier = true;
            i += 1;
            continue;
        }
        prev_was_quantifier = false;
        i += 1;
    }

    Ok(())
}

/// Wraps `string.find`, `string.match`, `string.gmatch`, and `string.gsub`
/// inside window-half VMs before `lua.sandbox(true)` freezes globals. These
/// caps are a fast pre-rejection layer: vendored Luau 0.663 already checks
/// `interrupt(L, -1)` inside `lstrlib` pattern-matching recursion, so anything
/// that passes pre-rejection is still bounded by the armed callback deadline.
fn install_pattern_backtracking_guards(lua: &Lua) -> LuaResult<()> {
    let globals = lua.globals();
    let string_tbl: Table = globals.get("string")?;

    for name in ["find", "match", "gmatch", "gsub"] {
        let orig: mlua::Function = string_tbl.get(name)?;
        let fn_name = name.to_owned();
        let wrapped = lua.create_function(move |_, args: mlua::MultiValue| {
            let mut iter = args.iter();
            if let Some(Value::String(subject)) = iter.next() {
                let bytes = subject.as_bytes();
                if bytes.len() > WINDOW_FORMATTER_MAX_BYTES {
                    return Err(LuaError::RuntimeError(format!(
                        "string.{fn_name} subject length {} exceeds window-half cap of {WINDOW_FORMATTER_MAX_BYTES} bytes",
                        bytes.len()
                    )));
                }
            }
            if let Some(Value::String(pat)) = iter.next() {
                let pat_str = pat.to_str()?;
                // For string.find(s, pat, init, plain), if 4th arg is truthy plain search, skip pattern check.
                let is_plain = fn_name == "find"
                    && matches!(args.get(3), Some(Value::Boolean(true)));
                if !is_plain
                    && let Err(msg) = validate_safe_pattern(&pat_str) {
                        return Err(LuaError::RuntimeError(format!(
                            "string.{fn_name} rejected: {msg}"
                        )));
                    }
            }
            orig.call::<mlua::MultiValue>(args)
        })?;
        string_tbl.set(name, wrapped)?;
    }

    Ok(())
}
