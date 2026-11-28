//! What time it is, on a machine with no way of knowing.
//!
//! A Pi 5 without a battery on its real time clock comes up at roughly
//! whenever it last shut down, and a car gives it no internet to correct that
//! from. Both the dusk calculation and the certificate renewal depend on the
//! answer being right.
//!
//! The browser in the car does know. Every location update it sends carries
//! the moment the fix was taken, by the car's own clock, which Tesla keeps
//! synchronised - so the same messages the phone navigates by also say what
//! time it is. That is taken as the truth whenever nothing better is
//! available, and ignored entirely when NTP has had its say.

use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};

/// How far the system clock is behind the car's, in milliseconds.
static OFFSET_MS: AtomicI64 = AtomicI64::new(0);
/// Whether the system clock has already been set from the car, so that a
/// later fix corrects the remaining drift rather than announcing itself all
/// over again.
static STEPPED: AtomicBool = AtomicBool::new(false);

/// Past this much disagreement the system clock is set rather than merely
/// noted: small differences are the car's clock and ours being read a moment
/// apart, and a minute is far more than that.
const STEP_THRESHOLD_MS: i64 = 60_000;

/// Seconds since the Unix epoch, corrected by whatever the car last said.
pub fn now_seconds() -> i64 {
    (now_system_ms() + OFFSET_MS.load(Ordering::Relaxed)) / 1000
}

/// Milliseconds since the Unix epoch, by the system clock alone.
fn now_system_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// True once `systemd-timesyncd` has heard from a time server, in which case
/// the system clock is better than anything a browser can tell us.
fn ntp_synchronised() -> bool {
    std::path::Path::new("/run/systemd/timesync/synchronized").exists()
}

/// Whether a disagreement this large is worth setting the clock over.
fn worth_stepping(offset_ms: i64) -> bool {
    offset_ms.abs() > STEP_THRESHOLD_MS
}

/// Take the moment a location fix was taken as the current time.
///
/// Called for every fix, which is often; the work is an atomic store unless
/// the clock is actually wrong.
pub fn accept(browser_unix_ms: f64) {
    if !browser_unix_ms.is_finite() || browser_unix_ms <= 0.0 {
        return;
    }
    if ntp_synchronised() {
        OFFSET_MS.store(0, Ordering::Relaxed);
        return;
    }

    let offset = browser_unix_ms as i64 - now_system_ms();
    OFFSET_MS.store(offset, Ordering::Relaxed);

    if !worth_stepping(offset) {
        return;
    }

    // Setting the clock rather than only carrying the offset, because
    // everything else on the Pi reads the system clock: acme.sh checking a
    // certificate's dates, the renewal timer deciding whether it missed a
    // run, and every line in the journal.
    let seconds = (browser_unix_ms as i64) / 1000;
    let already_stepped = STEPPED.swap(true, Ordering::Relaxed);
    if !already_stepped {
        log::info!(
            "the system clock is {} seconds out; taking {} from the car instead",
            offset / 1000,
            crate::night::describe(seconds),
        );
    }

    match std::process::Command::new("date")
        .arg("-u")
        .arg("-s")
        .arg(format!("@{seconds}"))
        .output()
    {
        Ok(result) if result.status.success() => {
            OFFSET_MS.store(0, Ordering::Relaxed);
        }
        Ok(result) => log::warn!(
            "cannot set the clock: {}",
            String::from_utf8_lossy(&result.stderr).trim()
        ),
        Err(e) => log::warn!("cannot set the clock: {e}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_clock_a_minute_out_is_left_alone_but_one_an_hour_out_is_not() {
        assert!(!worth_stepping(30_000));
        assert!(!worth_stepping(-30_000));
        assert!(worth_stepping(3_600_000));
        assert!(worth_stepping(-3_600_000));
    }

    #[test]
    fn nonsense_timestamps_are_ignored() {
        let before = OFFSET_MS.load(Ordering::Relaxed);
        accept(f64::NAN);
        accept(0.0);
        accept(-1.0);
        assert_eq!(OFFSET_MS.load(Ordering::Relaxed), before);
    }
}
