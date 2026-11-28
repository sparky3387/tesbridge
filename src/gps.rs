//! Forwards browser geolocation to the phone as Android Auto sensor data.
//!
//! The phone uses this for navigation when it has no usable fix of its own,
//! which is the normal case for a phone sitting in a car with the head unit
//! between it and the sky.

use android_auto::Wifi;
use serde::Deserialize;

/// The payload the frontend's GPS controller sends. Every field arrives as a
/// string, including ones that may be JavaScript `null`.
#[derive(Debug, Deserialize)]
pub struct LocationUpdate {
    pub latitude: String,
    pub longitude: String,
    pub speed: String,
    pub bearing: String,
    pub vertical_accuracy: String,
    pub timestamp: String,
}

/// Parse a string field, treating JavaScript's null/undefined/NaN as absent.
fn number(value: &str) -> Option<f64> {
    match value.trim() {
        "" | "null" | "undefined" | "NaN" => None,
        other => other.parse::<f64>().ok().filter(|v| v.is_finite()),
    }
}

impl LocationUpdate {
    /// When the fix was taken, in milliseconds since the Unix epoch, by the
    /// clock of the browser that sent it.
    pub fn taken_at(&self) -> Option<f64> {
        number(&self.timestamp)
    }

    /// The position, if this update carries a usable one.
    pub fn position(&self) -> Option<(f64, f64)> {
        Some((number(&self.latitude)?, number(&self.longitude)?))
    }

    /// Convert to a sensor event, or `None` if there is no usable position.
    ///
    /// The protocol carries fixed point integers: degrees scaled by 1e7,
    /// bearing by 1e6, and speed and accuracy in millimetres per second and
    /// millimetres respectively.
    pub fn to_sensor_event(&self) -> Option<Wifi::SensorEventIndication> {
        let latitude = number(&self.latitude)?;
        let longitude = number(&self.longitude)?;

        let mut location = Wifi::GPSLocation::new();
        location.set_timestamp(
            number(&self.timestamp)
                .map(|t| (t * 1000.0) as u64)
                .unwrap_or_else(now_micros),
        );
        location.set_latitude((latitude * 1e7) as i32);
        location.set_longitude((longitude * 1e7) as i32);
        location.set_accuracy(
            number(&self.vertical_accuracy)
                .map(|a| (a * 1000.0).max(0.0) as u32)
                .unwrap_or(0),
        );

        if let Some(speed) = number(&self.speed) {
            location.set_speed((speed * 1000.0) as i32);
        }
        if let Some(bearing) = number(&self.bearing) {
            location.set_bearing((bearing * 1e6) as i32);
        }

        let mut event = Wifi::SensorEventIndication::new();
        event.gps_location.push(location);
        Some(event)
    }
}

/// Microseconds since the Unix epoch.
fn now_micros() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_micros() as u64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn update(speed: &str, bearing: &str) -> LocationUpdate {
        LocationUpdate {
            latitude: "-27.4698".to_string(),
            longitude: "153.0251".to_string(),
            speed: speed.to_string(),
            bearing: bearing.to_string(),
            vertical_accuracy: "12.5".to_string(),
            timestamp: "1764200000000".to_string(),
        }
    }

    #[test]
    fn scales_position_to_fixed_point() {
        let event = update("13.4", "271.5").to_sensor_event().expect("event");
        let location = &event.gps_location[0];
        assert_eq!(location.latitude(), -274_698_000);
        assert_eq!(location.longitude(), 1_530_251_000);
        assert_eq!(location.accuracy(), 12_500);
        assert_eq!(location.speed(), 13_400);
        assert_eq!(location.bearing(), 271_500_000);
        // Browser milliseconds become protocol microseconds.
        assert_eq!(location.timestamp(), 1_764_200_000_000_000);
    }

    #[test]
    fn tolerates_null_speed_and_bearing() {
        // A stationary fix reports speed and heading as null.
        let event = update("null", "null").to_sensor_event().expect("event");
        let location = &event.gps_location[0];
        assert!(!location.has_speed());
        assert!(!location.has_bearing());
    }

    #[test]
    fn rejects_an_update_without_a_position() {
        let mut u = update("1", "1");
        u.latitude = "null".to_string();
        assert!(u.to_sensor_event().is_none());
    }

    #[test]
    fn parses_the_frontend_payload() {
        let json = r#"{"latitude":"1.5","longitude":"2.5","speed":"null","bearing":"null","vertical_accuracy":"5","timestamp":"1764200000000"}"#;
        let parsed: LocationUpdate = serde_json::from_str(json).expect("parse");
        assert!(parsed.to_sensor_event().is_some());
    }
}
