//! Puts times and sizes the way people read them.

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

/// The time of day on this computer's clock.
pub fn clock(seconds: i64) -> String {
    match Timestamp::from_second(seconds) {
        Ok(time) => time
            .to_zoned_datetime(TimeZone::system())
            .strftime("%H:%M:%S")
            .to_string(),
        Err(_) => String::new(),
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

pub fn size(bytes: u64) -> String {
    let mut value = bytes as f64;
    let mut unit = "B";
    for larger in ["kB", "MB", "GB", "TB"] {
        // Rounds up to the next unit instead of showing "1000 kB".
        if value < 999.5 {
            break;
        }
        value /= 1000.;
        unit = larger;
    }
    // Three digits say enough.
    let decimals = match value {
        _ if unit == "B" => 0,
        ..9.995 => 2,
        ..99.95 => 1,
        _ => 0,
    };
    format!("{value:.decimals$} {unit}")
}

/// In the units machines are made with, where 4g means 4 times 1024³ bytes.
pub fn gibibytes(bytes: u64) -> String {
    let amount = bytes as f64 / f64::from(1 << 30);
    format!("{} GiB", (amount * 10.).round() / 10.)
}

pub fn now() -> i64 {
    Timestamp::now().as_second()
}

#[cfg(test)]
mod tests {
    use jiff::tz::Offset;

    use super::*;

    #[test]
    fn machine_sizes_read_as_they_were_typed() {
        assert_eq!(super::gibibytes(4 << 30), "4 GiB");
        assert_eq!(super::gibibytes(1536 << 20), "1.5 GiB");
    }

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
    fn sizes_have_three_digits() {
        assert_eq!(size(0), "0 B");
        assert_eq!(size(999), "999 B");
        assert_eq!(size(1_000), "1.00 kB");
        assert_eq!(size(12_345), "12.3 kB");
        assert_eq!(size(999_900), "1.00 MB");
        assert_eq!(size(165_432_100), "165 MB");
        assert_eq!(size(2_500_000_000_000_000), "2500 TB");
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
