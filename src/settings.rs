//! User settings: the parts of the configuration the frontend can change.
//!
//! `tesbridge.toml` provides the defaults and is never written back - it is
//! hand-edited and full of comments. Anything the settings pages change is
//! stored as an overlay in a small JSON file instead, so a change survives a
//! restart without the bridge having to rewrite the operator's config.
//!
//! Several of these are read by the protocol only once, when a phone session
//! starts, so changing them bounces the session rather than taking effect
//! mid-stream. See `main`'s session loop.

use std::path::Path;

use android_auto::Wifi;
use serde::{Deserialize, Serialize};

use crate::config::Config;

/// Everything the frontend is allowed to change, with its current values.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Settings {
    /// Whether the browser should play the mixed audio stream.
    pub audio_enabled: bool,
    /// Playback volume as a whole percentage, which is the unit the frontend
    /// reads from and writes to the configuration API.
    pub audio_volume: u8,
    /// Whether browser geolocation is forwarded to the phone.
    pub gps_enabled: bool,
    /// One of `480p`, `720p` or `1080p`. Session-fixed.
    pub resolution: String,
    /// 30 or 60. Session-fixed.
    pub fps: u32,
    /// Display density reported to the phone, which drives Android Auto's UI
    /// scaling. Session-fixed.
    pub dpi: u16,
    /// Where the driver sits: `left`, `right` or `centre`. Session-fixed.
    pub driver_position: String,
    /// Status bar elements the surrounding page already draws, so Android Auto
    /// leaves them out of its own: any of `clock`, `battery`, `signal`.
    /// Session-fixed.
    pub head_unit_ui_elements: Vec<String>,
    /// `auto`, `light` or `dark`. Session-fixed.
    pub theme: String,
    /// Where the night sensor's answer comes from: `dusk` for civil twilight
    /// where the car is, or `clock` for the hours below. Read live.
    pub night_source: String,
    /// When night starts and ends under `clock`, as `HH:MM` local times.
    pub night_start: String,
    pub night_end: String,
    /// What the certificate is issued for and with. Set once through the
    /// settings page rather than configured, because a certificate belongs to
    /// a deployment rather than to the software.
    pub certificate: CertificateSettings,
}

/// Everything Let's Encrypt needs, none of it hardcoded.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct CertificateSettings {
    /// The name the certificate is for, and the name the car has to ask for.
    /// Empty until configured.
    pub hostname: String,
    /// Contact address for expiry notices. Optional to Let's Encrypt and to
    /// us.
    pub email: String,
    /// Which DNS API answers the challenge. Only `cloudflare` so far.
    pub dns_provider: String,
    /// The API credential for that provider. Never returned by the API, only
    /// ever replaced.
    pub dns_token: String,
    /// Issue against Let's Encrypt's staging environment, whose certificates
    /// no browser trusts but whose rate limits forgive a wrong token.
    pub staging: bool,
}

impl CertificateSettings {
    /// Whether there is enough here to attempt an issuance.
    pub fn complete(&self) -> Result<(), String> {
        if self.hostname.trim().is_empty() {
            return Err("no hostname".to_string());
        }
        if !self.hostname.contains('.') {
            return Err(format!("{} is not a fully qualified name", self.hostname));
        }
        if self.dns_provider != "cloudflare" {
            return Err(format!(
                "unsupported dns provider {:?}; only cloudflare so far",
                self.dns_provider
            ));
        }
        if self.dns_token.trim().is_empty() {
            return Err("no dns api token".to_string());
        }
        Ok(())
    }
}

impl Settings {
    /// Defaults taken from the operator's configuration file.
    pub fn from_config(cfg: &Config) -> Self {
        Self {
            audio_enabled: true,
            audio_volume: 100,
            gps_enabled: true,
            resolution: cfg.video.resolution.clone(),
            fps: cfg.video.fps,
            dpi: cfg.video.dpi,
            driver_position: cfg.head_unit.driver_position.clone(),
            head_unit_ui_elements: cfg.head_unit.head_unit_ui_elements.clone(),
            theme: cfg.head_unit.theme.clone(),
            night_source: cfg.head_unit.night_source.clone(),
            night_start: cfg.head_unit.night_start.clone(),
            night_end: cfg.head_unit.night_end.clone(),
            certificate: CertificateSettings {
                dns_provider: "cloudflare".to_string(),
                ..CertificateSettings::default()
            },
        }
    }

    /// Load the stored overlay, falling back to the configuration defaults.
    ///
    /// A missing file is the normal first-run case. A corrupt one is reported
    /// and ignored rather than being fatal: losing a volume setting should not
    /// stop the bridge from starting.
    pub fn load(path: &Path, cfg: &Config) -> Self {
        let defaults = Self::from_config(cfg);

        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return defaults,
            Err(e) => {
                log::warn!("cannot read {}: {e}; using defaults", path.display());
                return defaults;
            }
        };

        match serde_json::from_str::<Stored>(&text) {
            Ok(stored) => stored.apply(defaults),
            Err(e) => {
                log::warn!("cannot parse {}: {e}; using defaults", path.display());
                defaults
            }
        }
    }

    /// Write the overlay out. Failures are logged, not propagated: the setting
    /// has already been applied in memory and the request should still succeed.
    pub fn save(&self, path: &Path) {
        let json = match serde_json::to_string_pretty(self) {
            Ok(json) => json,
            Err(e) => {
                log::error!("cannot serialise settings: {e}");
                return;
            }
        };

        // Written beside the real file and renamed over it, because the power
        // here goes away with the car and without warning. A write straight
        // over the file can be interrupted halfway, and a half written file
        // reads as corrupt - which costs the certificate hostname, the DNS
        // credential and every setting the pages have changed. A rename is
        // atomic, so a reader sees either the old file or the new one.
        let temporary = path.with_extension("json.new");

        if let Err(e) = Self::write_private(&temporary, &json) {
            log::error!("cannot write {}: {e}", temporary.display());
            let _ = std::fs::remove_file(&temporary);
            return;
        }

        if let Err(e) = std::fs::rename(&temporary, path) {
            log::error!("cannot replace {}: {e}", path.display());
            let _ = std::fs::remove_file(&temporary);
            return;
        }

        // The rename is only durable once the directory entry is, which on a
        // card that can lose power mid-sentence is worth the syscall.
        if let Some(directory) = path.parent()
            && let Ok(handle) = std::fs::File::open(directory)
        {
            let _ = handle.sync_all();
        }
    }

    /// Write the file with the contents already private, rather than
    /// tightening the permissions afterwards: it holds a DNS API credential,
    /// and the gap between the two would be world readable.
    fn write_private(path: &Path, json: &str) -> std::io::Result<()> {
        use std::io::Write;

        let mut options = std::fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }

        let mut file = options.open(path)?;
        file.write_all(json.as_bytes())?;
        // Without this the rename below can land before the contents do, and
        // a power cut in between leaves an empty file where the settings were.
        file.sync_all()
    }

    /// The protocol enum for the configured resolution.
    pub fn resolution_enum(&self) -> Wifi::video_resolution::Enum {
        match self.resolution.as_str() {
            "480p" => Wifi::video_resolution::Enum::_480p,
            "1080p" => Wifi::video_resolution::Enum::_1080p,
            _ => Wifi::video_resolution::Enum::_720p,
        }
    }

    /// Pixel dimensions matching the configured resolution. These are the
    /// coordinate space for touch events in both directions.
    pub fn dimensions(&self) -> (u16, u16) {
        match self.resolution.as_str() {
            "480p" => (800, 480),
            "1080p" => (1920, 1080),
            _ => (1280, 720),
        }
    }

    /// The protocol enum for the configured frame rate.
    pub fn fps_enum(&self) -> Wifi::video_fps::Enum {
        match self.fps {
            60 => Wifi::video_fps::Enum::_60,
            _ => Wifi::video_fps::Enum::_30,
        }
    }

    /// The protocol enum for where the driver sits.
    pub fn driver_position_enum(&self) -> Wifi::driver_position::Enum {
        match self.driver_position.as_str() {
            "right" => Wifi::driver_position::Enum::RIGHT,
            "centre" => Wifi::driver_position::Enum::CENTER,
            _ => Wifi::driver_position::Enum::LEFT,
        }
    }

    /// The protocol enum for the requested theme.
    pub fn theme_enum(&self) -> Wifi::ui_theme::Enum {
        match self.theme.as_str() {
            "light" => Wifi::ui_theme::Enum::LIGHT,
            "dark" => Wifi::ui_theme::Enum::DARK,
            _ => Wifi::ui_theme::Enum::AUTOMATIC,
        }
    }

    /// The status bar elements Android Auto should leave to the head unit.
    /// Unrecognised names are dropped by `clamp`, so this cannot fail.
    pub fn ui_elements(&self) -> Vec<Wifi::ui_element::Enum> {
        self.head_unit_ui_elements
            .iter()
            .filter_map(|name| match name.as_str() {
                "clock" => Some(Wifi::ui_element::Enum::CLOCK),
                "battery" => Some(Wifi::ui_element::Enum::BATTERY_LEVEL),
                "signal" => Some(Wifi::ui_element::Enum::PHONE_SIGNAL),
                _ => None,
            })
            .collect()
    }

    /// Normalise anything the frontend might send that the protocol cannot
    /// carry, so a bad value degrades instead of reaching the phone.
    pub fn clamp(&mut self) {
        if !matches!(self.resolution.as_str(), "480p" | "720p" | "1080p") {
            log::warn!("unsupported resolution {}; using 720p", self.resolution);
            self.resolution = "720p".to_string();
        }
        if self.fps != 30 && self.fps != 60 {
            log::warn!("unsupported frame rate {}; using 30", self.fps);
            self.fps = 30;
        }
        self.dpi = self.dpi.clamp(80, 320);
        self.audio_volume = self.audio_volume.min(100);

        if self.driver_position == "center" {
            self.driver_position = "centre".to_string();
        }
        if !matches!(self.driver_position.as_str(), "left" | "right" | "centre") {
            log::warn!(
                "unsupported driver position {}; using left",
                self.driver_position
            );
            self.driver_position = "left".to_string();
        }
        if !matches!(self.theme.as_str(), "auto" | "light" | "dark") {
            log::warn!("unsupported theme {}; using auto", self.theme);
            self.theme = "auto".to_string();
        }
        if !matches!(self.night_source.as_str(), "dusk" | "clock") {
            log::warn!(
                "unsupported night source {}; working it out from dusk",
                self.night_source
            );
            self.night_source = "dusk".to_string();
        }
        for (what, value, fallback) in [
            ("start", &mut self.night_start, "18:00"),
            ("end", &mut self.night_end, "06:00"),
        ] {
            if crate::night::parse_time(value).is_none() {
                log::warn!("unreadable night {what} {value}; using {fallback}");
                *value = fallback.to_string();
            }
        }
        self.head_unit_ui_elements.retain(|name| {
            let known = matches!(name.as_str(), "clock" | "battery" | "signal");
            if !known {
                log::warn!("ignoring unknown head unit ui element {name}");
            }
            known
        });
    }
}

/// The on-disk form, with every field optional so a file written by an older
/// build still loads and only overrides what it knows about.
#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Stored {
    audio_enabled: Option<bool>,
    audio_volume: Option<u8>,
    gps_enabled: Option<bool>,
    resolution: Option<String>,
    fps: Option<u32>,
    dpi: Option<u16>,
    driver_position: Option<String>,
    head_unit_ui_elements: Option<Vec<String>>,
    theme: Option<String>,
    night_source: Option<String>,
    night_start: Option<String>,
    night_end: Option<String>,
    certificate: Option<CertificateSettings>,
}

impl Stored {
    /// Overlay the stored values onto the configuration defaults.
    fn apply(self, defaults: Settings) -> Settings {
        let mut out = Settings {
            audio_enabled: self.audio_enabled.unwrap_or(defaults.audio_enabled),
            audio_volume: self.audio_volume.unwrap_or(defaults.audio_volume),
            gps_enabled: self.gps_enabled.unwrap_or(defaults.gps_enabled),
            resolution: self.resolution.unwrap_or(defaults.resolution),
            fps: self.fps.unwrap_or(defaults.fps),
            dpi: self.dpi.unwrap_or(defaults.dpi),
            driver_position: self.driver_position.unwrap_or(defaults.driver_position),
            head_unit_ui_elements: self
                .head_unit_ui_elements
                .unwrap_or(defaults.head_unit_ui_elements),
            night_source: self.night_source.unwrap_or(defaults.night_source),
            night_start: self.night_start.unwrap_or(defaults.night_start),
            night_end: self.night_end.unwrap_or(defaults.night_end),
            theme: self.theme.unwrap_or(defaults.theme),
            certificate: self.certificate.unwrap_or(defaults.certificate),
        };
        out.clamp();
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn defaults() -> Settings {
        Settings::from_config(&Config::default())
    }

    #[test]
    fn missing_file_yields_configuration_defaults() {
        let got = Settings::load(
            Path::new("/nonexistent/tesbridge-state.json"),
            &Config::default(),
        );
        assert_eq!(got.resolution, defaults().resolution);
        assert_eq!(got.dpi, defaults().dpi);
    }

    #[test]
    fn stored_values_override_only_what_they_name() {
        let stored: Stored =
            serde_json::from_str(r#"{"dpi": 240, "head_unit_ui_elements": ["clock"]}"#).unwrap();
        let got = stored.apply(defaults());
        assert_eq!(got.dpi, 240);
        assert_eq!(got.head_unit_ui_elements, vec!["clock".to_string()]);
        // Untouched fields keep the configured default.
        assert_eq!(got.resolution, defaults().resolution);
        assert_eq!(got.fps, defaults().fps);
    }

    #[test]
    fn unknown_head_unit_values_fall_back() {
        let stored: Stored = serde_json::from_str(
            r#"{"driver_position": "sideways", "theme": "neon",
                "head_unit_ui_elements": ["clock", "spoiler"]}"#,
        )
        .unwrap();
        let got = stored.apply(defaults());
        assert_eq!(got.driver_position, "left");
        assert_eq!(got.theme, "auto");
        assert_eq!(got.head_unit_ui_elements, vec!["clock".to_string()]);
    }

    #[test]
    fn the_american_spelling_of_centre_is_accepted() {
        let stored: Stored = serde_json::from_str(r#"{"driver_position": "center"}"#).unwrap();
        let got = stored.apply(defaults());
        assert_eq!(got.driver_position, "centre");
        assert_eq!(
            got.driver_position_enum(),
            Wifi::driver_position::Enum::CENTER
        );
    }

    #[test]
    fn unsupported_values_are_clamped() {
        let stored: Stored =
            serde_json::from_str(r#"{"resolution": "832p", "fps": 45, "dpi": 9000}"#).unwrap();
        let got = stored.apply(defaults());
        assert_eq!(got.resolution, "720p");
        assert_eq!(got.fps, 30);
        assert_eq!(got.dpi, 320);
    }

    #[test]
    fn a_round_trip_preserves_every_field() {
        let mut settings = defaults();
        settings.dpi = 200;
        settings.fps = 60;
        settings.resolution = "1080p".to_string();
        settings.driver_position = "right".to_string();
        settings.theme = "dark".to_string();
        settings.head_unit_ui_elements = vec!["clock".to_string(), "battery".to_string()];
        settings.audio_volume = 42;

        let json = serde_json::to_string(&settings).unwrap();
        let stored: Stored = serde_json::from_str(&json).unwrap();
        let got = stored.apply(defaults());

        assert_eq!(got.dpi, 200);
        assert_eq!(got.fps, 60);
        assert_eq!(got.resolution, "1080p");
        assert_eq!(got.driver_position, "right");
        assert_eq!(got.theme, "dark");
        assert_eq!(got.head_unit_ui_elements.len(), 2);
        assert_eq!(got.audio_volume, 42);
    }
}
