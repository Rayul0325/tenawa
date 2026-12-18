//! A time, for a person: in this computer's local time.
//!
//! What leaves tenawa as data (a tool's result, `--json`, the service log)
//! carries its times as RFC 3339 in UTC, and stays that way. The text a
//! command writes for a person shows the same moment as this computer's
//! clock has it, to the second, with the offset from UTC behind it, so that
//! the line itself says which clock it means: `2026-11-20 12:58:49 +09:00`.
//!
//! Which local time that is comes with the process ([`LocalZone`]): the
//! program says "this computer's", and the operating system is asked in one
//! place, [`LocalZone::offset_s`]. A test passes a fixed offset instead and
//! so never depends on the time zone of the computer it runs on.

use crate::process::LocalZone;
use tenawa_store::chrono::{DateTime, FixedOffset, Utc};

/// The moment the RFC 3339 text `utc` names, as the local time `zone` has
/// it: `2026-11-20 12:58:49 +09:00`.
///
/// A text that names no moment (the word for "none", a text of another
/// shape) is given back as it is, and so is every text when no clock has
/// the offset of `zone`: what cannot be shown as a local time is not
/// replaced by a guess.
pub(crate) fn local_time(utc: &str, zone: LocalZone) -> String {
    let shown = || {
        let moment = DateTime::parse_from_rfc3339(utc).ok()?;
        let offset = FixedOffset::east_opt(zone.offset_s(moment.with_timezone(&Utc)))?;
        Some(moment.with_timezone(&offset).format("%Y-%m-%d %H:%M:%S %:z").to_string())
    };
    shown().unwrap_or_else(|| utc.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The local time of a clock `east` whole hours east of UTC.
    const fn hours(east: i32) -> LocalZone {
        LocalZone::Fixed(east * 3600)
    }

    #[test]
    fn a_time_is_shown_as_the_clock_of_the_given_zone_has_it_to_the_second() {
        let moment = "2026-11-20T03:58:49.519235Z";
        assert_eq!(local_time(moment, hours(9)), "2026-11-20 12:58:49 +09:00");
        assert_eq!(local_time(moment, hours(0)), "2026-11-20 03:58:49 +00:00");
        // West of UTC it is still the day before.
        assert_eq!(local_time(moment, hours(-5)), "2026-11-19 22:58:49 -05:00");
        // An offset that is no whole hour.
        assert_eq!(local_time(moment, LocalZone::Fixed(5 * 3600 + 1800)), "2026-11-20 09:28:49 +05:30");
        // Without a fraction, and with an offset of its own: the same moment.
        assert_eq!(local_time("2026-03-01T10:10:00Z", hours(9)), "2026-03-01 19:10:00 +09:00");
        assert_eq!(local_time("2026-11-20T12:58:49+09:00", hours(0)), "2026-11-20 03:58:49 +00:00");
    }

    #[test]
    fn a_text_that_cannot_be_shown_as_a_local_time_is_shown_as_it_is() {
        for text in ["none", "없음", "x", "", "2026-11-20", "2026-11-20 12:58:49", "yesterday at noon"] {
            assert_eq!(local_time(text, hours(9)), text, "{text:?}");
        }
        // No clock is a whole day or more away from UTC.
        let moment = "2026-11-20T03:58:49Z";
        for offset_s in [24 * 3600, -24 * 3600, i32::MAX, i32::MIN] {
            assert_eq!(local_time(moment, LocalZone::Fixed(offset_s)), moment, "{offset_s}");
        }
    }
}
