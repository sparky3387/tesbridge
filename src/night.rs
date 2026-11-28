//! When to tell the phone it is dark.
//!
//! Android Auto has no clock of its own for this. Its automatic theme, and
//! the night palette navigation apps draw with, both follow the head unit's
//! night sensor - in a real car a wire from the headlight circuit. There is no
//! such wire here, so dusk is either worked out from where the car is or taken
//! from the hours the operator nominated.

use chrono::{Datelike, Local, TimeZone, Timelike};

/// Civil twilight: the sun six degrees below the horizon. This is the point
/// street lights come on and a car's headlights are expected, and it is late
/// enough after sunset that a screen flipping to its night colours matches
/// what the driver sees out of the windscreen.
const NIGHT_ALTITUDE: f64 = -6.0;

/// How the bridge decides whether it is night.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// Dusk and dawn where the car actually is, which needs a position from
    /// the browser.
    Dusk,
    /// A fixed pair of local times, for a car with no position to give.
    Clock,
}

impl Source {
    /// Parse the stored setting, defaulting to dusk.
    pub fn parse(name: &str) -> Self {
        match name {
            "clock" => Self::Clock,
            _ => Self::Dusk,
        }
    }
}

/// Minutes past local midnight, from an `HH:MM` setting.
pub fn parse_time(value: &str) -> Option<u32> {
    let (hours, minutes) = value.trim().split_once(':')?;
    let hours: u32 = hours.trim().parse().ok()?;
    let minutes: u32 = minutes.trim().parse().ok()?;
    if hours > 23 || minutes > 59 {
        return None;
    }
    Some(hours * 60 + minutes)
}

/// Whether `minutes` past midnight falls in the night that runs from `start`
/// to `end`.
///
/// The night nearly always wraps past midnight, so a start later than the end
/// is the ordinary case rather than an error.
pub fn in_clock_night(minutes: u32, start: u32, end: u32) -> bool {
    if start == end {
        return false;
    }
    if start < end {
        minutes >= start && minutes < end
    } else {
        minutes >= start || minutes < end
    }
}

/// Minutes past midnight in local time, for a moment given in seconds since
/// the Unix epoch.
pub fn local_minutes(unix_seconds: i64) -> u32 {
    match Local.timestamp_opt(unix_seconds, 0).single() {
        Some(local) => local.hour() * 60 + local.minute(),
        None => 0,
    }
}

/// Whether the sun is below civil twilight at a position, at a moment given
/// in seconds since the Unix epoch.
pub fn is_dark_at(latitude: f64, longitude: f64, unix_seconds: i64) -> bool {
    solar_altitude(latitude, longitude, unix_seconds) < NIGHT_ALTITUDE
}

/// The sun's altitude above the horizon, in degrees.
///
/// This is the low precision solar position from the Astronomical Almanac,
/// good to about a hundredth of a degree for the next century - far closer
/// than a dusk threshold needs, and short enough to carry no dependency
/// beyond the calendar.
fn solar_altitude(latitude: f64, longitude: f64, unix_seconds: i64) -> f64 {
    // Days since noon on 1 January 2000, the epoch the series is written for.
    let days = (unix_seconds as f64) / 86_400.0 + 2_440_587.5 - 2_451_545.0;

    let mean_longitude = (280.460 + 0.985_647_4 * days).rem_euclid(360.0);
    let mean_anomaly = (357.528 + 0.985_600_3 * days)
        .rem_euclid(360.0)
        .to_radians();

    // The ecliptic longitude of the sun, the mean longitude corrected for the
    // eccentricity of the orbit.
    let ecliptic =
        (mean_longitude + 1.915 * mean_anomaly.sin() + 0.020 * (2.0 * mean_anomaly).sin())
            .to_radians();
    let obliquity = (23.439 - 0.000_000_4 * days).to_radians();

    let declination = (obliquity.sin() * ecliptic.sin()).asin();
    let right_ascension = (obliquity.cos() * ecliptic.sin()).atan2(ecliptic.cos());

    // Greenwich mean sidereal time, turned into the angle between the
    // meridian the car is on and the one the sun is on.
    let sidereal = (18.697_374_558 + 24.065_709_824_419_08 * days).rem_euclid(24.0);
    let hour_angle = ((sidereal * 15.0 + longitude) - right_ascension.to_degrees())
        .rem_euclid(360.0)
        .to_radians();

    let latitude = latitude.to_radians();
    (latitude.sin() * declination.sin() + latitude.cos() * declination.cos() * hour_angle.cos())
        .asin()
        .to_degrees()
}

/// A readable form of a moment, for the log line that reports a change.
pub fn describe(unix_seconds: i64) -> String {
    match Local.timestamp_opt(unix_seconds, 0).single() {
        Some(local) => format!(
            "{:04}-{:02}-{:02} {:02}:{:02}",
            local.year(),
            local.month(),
            local.day(),
            local.hour(),
            local.minute()
        ),
        None => "an unknown time".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A southern hemisphere city, so a summer evening here is a winter
    /// morning in the tests below.
    const BRISBANE: (f64, f64) = (-27.47, 153.03);

    /// 2026-11-28 09:38 UTC, which is 19:38 local and well after sunset.
    const EVENING: i64 = 1_796_031_480;
    /// Twelve hours earlier: the middle of the same summer day.
    const MIDDAY: i64 = EVENING - 12 * 3600;

    #[test]
    fn evening_is_dark_and_midday_is_not() {
        assert!(is_dark_at(BRISBANE.0, BRISBANE.1, EVENING));
        assert!(!is_dark_at(BRISBANE.0, BRISBANE.1, MIDDAY));
    }

    #[test]
    fn the_other_hemisphere_is_the_other_way_around() {
        // Madrid at the same two moments, where the same clock reading is the
        // middle of the night and the middle of the morning respectively.
        let madrid = (40.42, -3.70);
        assert!(!is_dark_at(madrid.0, madrid.1, EVENING));
        assert!(is_dark_at(madrid.0, madrid.1, MIDDAY));
    }

    #[test]
    fn midsummer_above_the_arctic_circle_never_gets_dark() {
        // Tromso on the longest day: the sun does not set at all.
        let june = 1_782_000_000; // 2026-06-21, around midday UTC
        assert!(!is_dark_at(69.65, 18.96, june));
        assert!(!is_dark_at(69.65, 18.96, june + 12 * 3600));
    }

    #[test]
    fn a_night_that_wraps_past_midnight() {
        let (start, end) = (18 * 60, 6 * 60);
        assert!(in_clock_night(19 * 60, start, end));
        assert!(in_clock_night(2 * 60, start, end));
        assert!(!in_clock_night(12 * 60, start, end));
        assert!(!in_clock_night(6 * 60, start, end));
        assert!(in_clock_night(18 * 60, start, end));
    }

    #[test]
    fn a_night_that_does_not_wrap() {
        assert!(in_clock_night(13 * 60, 12 * 60, 14 * 60));
        assert!(!in_clock_night(15 * 60, 12 * 60, 14 * 60));
    }

    #[test]
    fn times_are_read_or_rejected() {
        assert_eq!(parse_time("18:30"), Some(18 * 60 + 30));
        assert_eq!(parse_time(" 6:05 "), Some(6 * 60 + 5));
        assert_eq!(parse_time("24:00"), None);
        assert_eq!(parse_time("18:60"), None);
        assert_eq!(parse_time("evening"), None);
    }
}
