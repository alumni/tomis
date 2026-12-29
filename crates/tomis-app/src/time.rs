//! Puts times the way people read them.

use jiff::Timestamp;
use jiff::tz::TimeZone;

/// An engine's time on this computer's clock. Text that isn't a time stays
/// as it is.
pub fn local(time: &str) -> String {
    in_zone(time, TimeZone::system())
}

fn in_zone(time: &str, zone: TimeZone) -> String {
    match time.parse::<Timestamp>() {
        Ok(time) => time
            .to_zoned_datetime(zone)
            .strftime("%Y-%m-%d %H:%M:%S")
            .to_string(),
        Err(_) => time.to_owned(),
    }
}

/// How long ago something was, both in seconds since 1970.
pub fn ago(then: i64, now: i64) -> String {
    const MINUTE: i64 = 60;
    const HOUR: i64 = 60 * MINUTE;
    const DAY: i64 = 24 * HOUR;
    // Clocks can disagree a little, above all with an engine in a machine.
    let passed = (now - then).max(0);
    let (count, unit) = match passed {
        ..MINUTE => return "Just now".to_owned(),
        MINUTE..HOUR => (passed / MINUTE, "minute"),
        HOUR..DAY => (passed / HOUR, "hour"),
        _ if passed < 30 * DAY => (passed / DAY, "day"),
        _ if passed < 365 * DAY => (passed / (30 * DAY), "month"),
        _ => (passed / (365 * DAY), "year"),
    };
    let plural = if count == 1 { "" } else { "s" };
    format!("{count} {unit}{plural} ago")
}

pub fn now() -> i64 {
    Timestamp::now().as_second()
}

#[cfg(test)]
mod tests {
    use jiff::tz::Offset;

    use super::*;

    #[test]
    fn times_are_shown_on_the_local_clock() {
        let zone = || TimeZone::fixed(Offset::constant(2));
        assert_eq!(
            in_zone("2026-12-30T23:12:44.123456789Z", zone()),
            "2026-12-31 01:12:44"
        );
        assert_eq!(
            in_zone("2026-12-30T01:12:44+02:00", zone()),
            "2026-12-30 01:12:44"
        );
        assert_eq!(in_zone("soon", zone()), "soon");
    }

    #[test]
    fn ages_use_the_largest_unit_that_fits() {
        assert_eq!(ago(100, 90), "Just now");
        assert_eq!(ago(0, 59), "Just now");
        assert_eq!(ago(0, 60), "1 minute ago");
        assert_eq!(ago(0, 7_200), "2 hours ago");
        assert_eq!(ago(0, 86_400 * 29), "29 days ago");
        assert_eq!(ago(0, 86_400 * 364), "12 months ago");
        assert_eq!(ago(0, 86_400 * 800), "2 years ago");
    }
}
