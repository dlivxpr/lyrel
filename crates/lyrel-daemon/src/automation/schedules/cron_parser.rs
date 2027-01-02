//! Pure Rust 5-field cron evaluator with DOM/DOW OR semantics, Gregorian 400-year
//! search bound, and IANA timezone / DST handling via `chrono-tz`.

use chrono::{DateTime, Datelike, LocalResult, NaiveDate, TimeZone, Timelike, Utc};
use chrono_tz::Tz;
use lyrel_protocol::session::schedules::ScheduleCadence;

use super::service::ScheduleError;

/// Exact number of days in one Gregorian 400-year cycle (cron search upper bound).
pub const MAX_CRON_SEARCH_DAYS: i64 = 146_097;

#[derive(Debug, Clone)]
struct CronField {
    allowed: Vec<bool>,
    offset: u32,
    is_wildcard: bool,
}

impl CronField {
    fn matches(&self, value: u32) -> bool {
        value
            .checked_sub(self.offset)
            .and_then(|idx| self.allowed.get(idx as usize))
            .copied()
            .unwrap_or(false)
    }
}

#[derive(Debug, Clone)]
struct ParsedCron {
    minute: CronField,
    hour: CronField,
    dom: CronField,
    month: CronField,
    dow: CronField,
}

impl ParsedCron {
    fn parse(raw: &str) -> Result<Self, ScheduleError> {
        let trimmed = raw.trim();
        let parts: Vec<&str> = trimmed.split_whitespace().collect();
        if parts.len() != 5 {
            return Err(ScheduleError::InvalidCron(format!(
                "expected 5 fields (minute hour dom month dow), got {}",
                parts.len()
            )));
        }
        Ok(Self {
            minute: parse_cron_field(parts[0], 0, 59, false)?,
            hour: parse_cron_field(parts[1], 0, 23, false)?,
            dom: parse_cron_field(parts[2], 1, 31, false)?,
            month: parse_cron_field(parts[3], 1, 12, false)?,
            dow: parse_cron_field(parts[4], 0, 7, true)?,
        })
    }

    fn matches_day(&self, date: NaiveDate) -> bool {
        let dom_match = self.dom.matches(date.day());
        let dow_num = date.weekday().num_days_from_sunday(); // 0=Sun..=6=Sat
        let dow_match = self.dow.matches(dow_num);
        if !self.dom.is_wildcard && !self.dow.is_wildcard {
            // Standard Vixie cron OR semantics when both DOM and DOW are restricted.
            dom_match || dow_match
        } else {
            dom_match && dow_match
        }
    }
}

fn parse_cron_field(
    field: &str,
    min: u32,
    max: u32,
    normalize_sunday_7: bool,
) -> Result<CronField, ScheduleError> {
    if field.is_empty() {
        return Err(ScheduleError::InvalidCron("empty cron field".to_owned()));
    }
    let len = (max - min + 1) as usize;
    let mut allowed = vec![false; len];
    let is_wildcard = field.starts_with('*');

    for part in field.split(',') {
        if part.is_empty() {
            return Err(ScheduleError::InvalidCron(format!(
                "empty list item in field '{field}'"
            )));
        }
        let mut slash_iter = part.split('/');
        let base = slash_iter.next().unwrap_or("");
        let step = if let Some(step_str) = slash_iter.next() {
            if slash_iter.next().is_some() {
                return Err(ScheduleError::InvalidCron(format!(
                    "multiple '/' in '{part}'"
                )));
            }
            let s = parse_ascii_u32(step_str)?;
            if s == 0 {
                return Err(ScheduleError::InvalidCron(format!(
                    "step must be > 0 in '{part}'"
                )));
            }
            s
        } else {
            1
        };

        let (start, end) = if base == "*" {
            (min, max)
        } else if let Some((a_str, b_str)) = base.split_once('-') {
            if b_str.contains('-') {
                return Err(ScheduleError::InvalidCron(format!(
                    "invalid range '{base}'"
                )));
            }
            let a = parse_ascii_u32(a_str)?;
            let b = parse_ascii_u32(b_str)?;
            if a < min || b > max || a > b {
                return Err(ScheduleError::InvalidCron(format!(
                    "range '{base}' out of bounds {min}..={max}"
                )));
            }
            (a, b)
        } else {
            let v = parse_ascii_u32(base)?;
            if v < min || v > max {
                return Err(ScheduleError::InvalidCron(format!(
                    "value {v} out of bounds {min}..={max}"
                )));
            }
            let end = if step > 1 { max } else { v };
            (v, end)
        };

        let mut cur = start;
        while cur <= end {
            let normalized = if normalize_sunday_7 && cur == 7 {
                0
            } else {
                cur
            };
            allowed[(normalized - min) as usize] = true;
            match cur.checked_add(step) {
                Some(next) => cur = next,
                None => break,
            }
        }
    }

    Ok(CronField {
        allowed,
        offset: min,
        is_wildcard,
    })
}

fn parse_ascii_u32(s: &str) -> Result<u32, ScheduleError> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return Err(ScheduleError::InvalidCron(format!("invalid number '{s}'")));
    }
    s.parse::<u32>()
        .map_err(|_| ScheduleError::InvalidCron(format!("number overflow '{s}'")))
}

fn parse_timezone(tz_name: Option<&str>) -> Result<Tz, ScheduleError> {
    match tz_name.map(str::trim).filter(|s| !s.is_empty()) {
        None => Ok(chrono_tz::UTC),
        Some(name) => name
            .parse::<Tz>()
            .map_err(|_| ScheduleError::InvalidTimezone(format!("unknown IANA timezone '{name}'"))),
    }
}

fn truncate_to_minute(dt: DateTime<Utc>) -> DateTime<Utc> {
    dt.date_naive()
        .and_hms_opt(dt.hour(), dt.minute(), 0)
        .map(|n| n.and_utc())
        .unwrap_or(dt)
}

fn first_day_of_next_month(date: NaiveDate) -> Option<NaiveDate> {
    if date.month() == 12 {
        NaiveDate::from_ymd_opt(date.year().checked_add(1)?, 1, 1)
    } else {
        NaiveDate::from_ymd_opt(date.year(), date.month() + 1, 1)
    }
}

/// Computes the next UTC firing timestamp strictly after `after_utc` for a 5-field cron
/// expression bound to an optional IANA timezone.
///
/// - Standard DOM/DOW OR semantics when both DOM and DOW are non-wildcard.
/// - Searches at most [`MAX_CRON_SEARCH_DAYS`] (`146_097`, one Gregorian 400-year cycle).
/// - DST spring-forward gaps (`LocalResult::None`) are skipped without panicking.
/// - DST fall-back ambiguities (`LocalResult::Ambiguous`) resolve deterministically to the
///   earliest instant strictly greater than `after_utc` (falling through to `latest` only when
///   `after_utc` is already past `earliest`, ensuring monotonic progress without duplicate firing).
pub fn next_cron_run_after(
    expression: &str,
    timezone: Option<&str>,
    after_utc: DateTime<Utc>,
) -> Result<DateTime<Utc>, ScheduleError> {
    let cron = ParsedCron::parse(expression)?;
    let tz = parse_timezone(timezone)?;

    let start_utc = truncate_to_minute(after_utc) + chrono::Duration::minutes(1);
    let start_local = start_utc.with_timezone(&tz).naive_local();
    let start_date = start_local.date();
    let max_date = start_date
        .checked_add_signed(chrono::Duration::days(MAX_CRON_SEARCH_DAYS))
        .unwrap_or(NaiveDate::MAX);

    let mut date = start_date;
    while date <= max_date {
        if !cron.month.matches(date.month()) {
            match first_day_of_next_month(date) {
                Some(next_month) => {
                    date = next_month;
                    continue;
                }
                None => break,
            }
        }
        if !cron.matches_day(date) {
            match date.succ_opt() {
                Some(next_day) => {
                    date = next_day;
                    continue;
                }
                None => break,
            }
        }

        let start_hour = if date == start_date {
            start_local.hour()
        } else {
            0
        };
        for hour in start_hour..=23 {
            if !cron.hour.matches(hour) {
                continue;
            }
            let start_min = if date == start_date && hour == start_local.hour() {
                start_local.minute()
            } else {
                0
            };
            for minute in start_min..=59 {
                if !cron.minute.matches(minute) {
                    continue;
                }
                let Some(naive) = date.and_hms_opt(hour, minute, 0) else {
                    continue;
                };
                match tz.from_local_datetime(&naive) {
                    LocalResult::None => {
                        // DST spring-forward non-existent local time: skip cleanly.
                    }
                    LocalResult::Single(dt) => {
                        let candidate = dt.with_timezone(&Utc);
                        if candidate > after_utc {
                            return Ok(candidate);
                        }
                    }
                    LocalResult::Ambiguous(earliest, latest) => {
                        let early_utc = earliest.with_timezone(&Utc);
                        if early_utc > after_utc {
                            return Ok(early_utc);
                        }
                        let late_utc = latest.with_timezone(&Utc);
                        if late_utc > after_utc {
                            return Ok(late_utc);
                        }
                    }
                }
            }
        }

        match date.succ_opt() {
            Some(next_day) => date = next_day,
            None => break,
        }
    }

    Err(ScheduleError::InvalidCron(format!(
        "cron expression '{expression}' has no match within {MAX_CRON_SEARCH_DAYS} days"
    )))
}

/// Validates a cadence descriptor (`cron`, `once`, or legacy `COMPAT(scheduleEveryMs)` `everyMs`).
pub fn validate_cadence(cadence: &ScheduleCadence) -> Result<(), ScheduleError> {
    cadence
        .validate()
        .map_err(|msg| ScheduleError::Invalid(msg.to_owned()))?;
    match cadence {
        ScheduleCadence::Cron {
            expression,
            timezone,
        } => {
            let _ = ParsedCron::parse(expression)?;
            let _ = parse_timezone(timezone.as_deref())?;
            Ok(())
        }
        ScheduleCadence::Once { run_at } => {
            let _ = parse_rfc3339(run_at)?;
            Ok(())
        }
        // COMPAT(scheduleEveryMs): retained for wire parsing compatibility; remove after 2027-01-17.
        ScheduleCadence::EveryMs { every_ms } => {
            if *every_ms == 0 {
                return Err(ScheduleError::Invalid(
                    "schedule everyMs interval must be greater than zero".to_owned(),
                ));
            }
            Ok(())
        }
    }
}

/// Computes the next UTC execution timestamp for `cadence` strictly after `after_utc`.
pub fn compute_next_run_at(
    cadence: &ScheduleCadence,
    after_utc: DateTime<Utc>,
    is_initial: bool,
) -> Result<Option<DateTime<Utc>>, ScheduleError> {
    match cadence {
        ScheduleCadence::Cron {
            expression,
            timezone,
        } => next_cron_run_after(expression, timezone.as_deref(), after_utc).map(Some),
        ScheduleCadence::Once { run_at } => {
            if !is_initial {
                return Ok(None);
            }
            let target = parse_rfc3339(run_at)?;
            Ok(Some(target))
        }
        // COMPAT(scheduleEveryMs): retained for wire parsing compatibility; remove after 2027-01-17.
        ScheduleCadence::EveryMs { every_ms } => {
            if *every_ms == 0 {
                return Err(ScheduleError::Invalid(
                    "schedule everyMs interval must be greater than zero".to_owned(),
                ));
            }
            let capped = (*every_ms).min(i64::MAX as u64) as i64;
            Ok(after_utc.checked_add_signed(chrono::Duration::milliseconds(capped)))
        }
    }
}

pub(super) fn parse_rfc3339(raw: &str) -> Result<DateTime<Utc>, ScheduleError> {
    DateTime::parse_from_rfc3339(raw.trim())
        .map(|dt| dt.with_timezone(&Utc))
        .map_err(|err| ScheduleError::Invalid(format!("invalid ISO-8601 timestamp '{raw}': {err}")))
}
