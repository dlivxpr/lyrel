//! Duration string and millisecond parsers matching Paseo's workflow contract.

use std::fmt;

/// Error returned when a duration value cannot be parsed into positive milliseconds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DurationError {
    pub message: String,
}

impl fmt::Display for DurationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for DurationError {}

/// Parse a positive duration string matching `/^([1-9][0-9]*)(ms|s|m|h|d)$/`.
pub fn parse_duration_str(value: &str) -> Result<u64, DurationError> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Err(DurationError {
            message: format!(
                "duration must be a positive duration like \"30s\", \"15m\", \"2h\", or \"14d\" (got {value:?})"
            ),
        });
    }

    let split = trimmed
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(trimmed.len());
    let (digits, unit) = trimmed.split_at(split);

    if digits.is_empty() || digits.starts_with('0') {
        return Err(DurationError {
            message: format!(
                "duration must be a positive duration like \"30s\", \"15m\", \"2h\", or \"14d\" (got {value:?})"
            ),
        });
    }

    let multiplier: u64 = match unit {
        "ms" => 1,
        "s" => 1_000,
        "m" => 60_000,
        "h" => 3_600_000,
        "d" => 86_400_000,
        _ => {
            return Err(DurationError {
                message: format!(
                    "duration must be a positive duration like \"30s\", \"15m\", \"2h\", or \"14d\" (got {value:?})"
                ),
            });
        }
    };

    let amount = digits.parse::<u64>().map_err(|_| DurationError {
        message: format!("duration is out of range: {value:?}"),
    })?;
    let total = amount
        .checked_mul(multiplier)
        .ok_or_else(|| DurationError {
            message: format!("duration is out of range: {value:?}"),
        })?;
    // Match Paseo's Number.isSafeInteger(total) guard for JSON interoperability.
    const MAX_SAFE_INT: u64 = (1u64 << 53) - 1;
    if total == 0 || total > MAX_SAFE_INT {
        return Err(DurationError {
            message: format!("duration is out of range: {value:?}"),
        });
    }
    Ok(total)
}

/// Parse a numeric millisecond duration (must be positive, finite, and >= 1).
pub fn parse_duration_f64(value: f64) -> Result<u64, DurationError> {
    if !value.is_finite() || value < 1.0 {
        return Err(DurationError {
            message: "duration must be a positive finite number of milliseconds".to_string(),
        });
    }
    let truncated = value.trunc();
    if truncated > ((1u64 << 53) - 1) as f64 {
        return Err(DurationError {
            message: "duration is out of range".to_string(),
        });
    }
    Ok(truncated as u64)
}
