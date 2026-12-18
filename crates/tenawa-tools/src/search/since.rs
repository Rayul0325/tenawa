//! The `since` input: a span back from now, or a date.

use crate::input::invalid;
use tenawa_core::ToolResult;
use tenawa_store::chrono::{DateTime, NaiveDate, TimeDelta, Utc};

/// The moment a `since` input names:
///
/// - a span back from `now`: a whole number and a unit, `m` (minutes), `h`
///   (hours), `d` (days) or `w` (weeks), like `7d`;
/// - a date like `2026-03-01`: the start of that day in UTC;
/// - a time like `2026-03-01T10:00:00Z` (RFC 3339).
///
/// Anything else is `invalid_input`.
pub(crate) fn parse(text: &str, now: DateTime<Utc>) -> ToolResult<DateTime<Utc>> {
    span_back(text, now).or_else(|| time(text)).or_else(|| day(text)).ok_or_else(|| {
        invalid(
            "`since` must be a span back from now like 7d (a whole number and m, h, d or w), a date like 2026-03-01, or a time like 2026-03-01T10:00:00Z.",
        )
    })
}

fn span_back(text: &str, now: DateTime<Utc>) -> Option<DateTime<Utc>> {
    let unit = text.chars().last()?;
    let number = text.strip_suffix(unit)?;
    if !number.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let count = i64::from(number.parse::<u32>().ok()?);
    let span = match unit {
        'm' => TimeDelta::try_minutes(count),
        'h' => TimeDelta::try_hours(count),
        'd' => TimeDelta::try_days(count),
        'w' => TimeDelta::try_weeks(count),
        _ => None,
    }?;
    now.checked_sub_signed(span)
}

fn time(text: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(text).ok().map(|time| time.with_timezone(&Utc))
}

fn day(text: &str) -> Option<DateTime<Utc>> {
    let date = NaiveDate::parse_from_str(text, "%Y-%m-%d").ok()?;
    Some(date.and_hms_opt(0, 0, 0)?.and_utc())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(text: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(text).unwrap().with_timezone(&Utc)
    }

    #[test]
    fn spans_dates_and_times() {
        let now = at("2026-03-01T10:00:00Z");
        assert_eq!(parse("7d", now).unwrap(), at("2026-02-22T10:00:00Z"));
        assert_eq!(parse("2w", now).unwrap(), at("2026-02-15T10:00:00Z"));
        assert_eq!(parse("36h", now).unwrap(), at("2026-02-27T22:00:00Z"));
        assert_eq!(parse("90m", now).unwrap(), at("2026-03-01T08:30:00Z"));
        assert_eq!(parse("0d", now).unwrap(), now);
        assert_eq!(parse("2026-02-23", now).unwrap(), at("2026-02-23T00:00:00Z"));
        assert_eq!(parse("2026-02-23T09:00:00+09:00", now).unwrap(), at("2026-02-23T00:00:00Z"));
    }

    #[test]
    fn anything_else_is_refused() {
        let now = at("2026-03-01T10:00:00Z");
        for bad in
            ["", "d", "7", "7x", "7D", "+7d", "-7d", "7.5d", "７d", "7 d", "7dd", "yesterday", "2026-13-01"]
        {
            assert!(parse(bad, now).is_err(), "{bad:?}");
        }
        // A span that reaches back before any date there is.
        assert!(parse("4294967295w", now).is_err());
    }
}
