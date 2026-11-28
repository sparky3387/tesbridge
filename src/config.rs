//! Runtime configuration, loaded from a TOML file with CLI overrides.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};

use serde::Deserialize;

/// Top level configuration.
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    /// Address the HTTP + WebSocket server binds to.
    pub listen: SocketAddr,
    /// Directory holding the vendored web frontend.
    pub web_root: PathBuf,
    /// Where settings changed from the frontend are stored. This file is
    /// written by the bridge; the TOML is not.
    pub state_file: PathBuf,
    /// Video stream parameters requested from the phone.
    pub video: VideoConfig,
    /// Audio mixing parameters.
    pub audio: AudioConfig,
    /// Identity reported to the phone.
    pub head_unit: HeadUnitConfig,
    /// Wireless (Bluetooth handshake + Wi-Fi AP) settings.
    pub wireless: WirelessConfig,
    /// TLS for the frontend, which the browser needs before it will hand over
    /// geolocation.
    pub tls: TlsConfig,
    /// Accept wired USB connections as well as wireless ones.
    pub usb: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            listen: "0.0.0.0:8080".parse().expect("valid default listen addr"),
            web_root: PathBuf::from("web"),
            state_file: PathBuf::from("tesbridge-state.json"),
            video: VideoConfig::default(),
            audio: AudioConfig::default(),
            head_unit: HeadUnitConfig::default(),
            wireless: WirelessConfig::default(),
            tls: TlsConfig::default(),
            usb: true,
        }
    }
}

/// Video stream parameters.
///
/// Android Auto negotiates one fixed resolution for the life of the session, so
/// this is what the browser is told to render at as well; the frontend's own
/// responsive resizing is reported as disabled.
///
/// These are defaults only: the settings pages can change all three, and the
/// stored overlay in `state_file` wins from then on. See `settings`.
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct VideoConfig {
    /// One of `480p`, `720p` or `1080p`.
    pub resolution: String,
    /// 30 or 60.
    pub fps: u32,
    /// Display density reported to the phone. Drives Android Auto's UI scaling.
    pub dpi: u16,
    /// Total horizontal letterboxing within the negotiated resolution, split
    /// evenly between the two sides. Zero unless the panel is narrower than
    /// the resolution Android Auto is rendering at.
    pub margin_width: u32,
    /// Total vertical letterboxing, split evenly between top and bottom.
    pub margin_height: u32,
    /// Edges Android Auto may draw in but should keep important content out
    /// of, for chrome the surrounding page overlays on the stream.
    pub content_insets: Insets,
}

impl Default for VideoConfig {
    fn default() -> Self {
        Self {
            resolution: "720p".to_string(),
            fps: 30,
            dpi: 160,
            margin_width: 0,
            margin_height: 0,
            content_insets: Insets::default(),
        }
    }
}

/// Edge insets in pixels, all zero by default.
#[derive(Debug, Clone, Copy, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Insets {
    pub top: u32,
    pub bottom: u32,
    pub left: u32,
    pub right: u32,
}

/// The protocol enum for a fuel type name, if it names one.
pub fn fuel_type(name: &str) -> Option<android_auto::Wifi::fuel_type::Enum> {
    use android_auto::Wifi::fuel_type::Enum;
    Some(match name {
        "unleaded" => Enum::UNLEADED,
        "leaded" => Enum::LEADED,
        "diesel" => Enum::DIESEL_1,
        "biodiesel" => Enum::BIODIESEL,
        "e85" => Enum::E85,
        "lpg" => Enum::LPG,
        "cng" => Enum::CNG,
        "lng" => Enum::LNG,
        "electric" => Enum::ELECTRIC,
        "hydrogen" => Enum::HYDROGEN,
        _ => return None,
    })
}

/// The protocol enum for a charging connector name, if it names one.
pub fn ev_connector(name: &str) -> Option<android_auto::Wifi::ev_connector_type::Enum> {
    use android_auto::Wifi::ev_connector_type::Enum;
    Some(match name {
        "j1772" => Enum::J1772,
        "mennekes" => Enum::MENNEKES,
        "chademo" => Enum::CHADEMO,
        "combo1" => Enum::COMBO_1,
        "combo2" => Enum::COMBO_2,
        "gbt" => Enum::GBT,
        "nacs" => Enum::NACS,
        "supercharger" => Enum::TESLA_SUPERCHARGER,
        "hpwc" => Enum::TESLA_HPWC,
        "roadster" => Enum::TESLA_ROADSTER,
        _ => return None,
    })
}

impl Insets {
    /// The protocol form of these insets.
    pub fn to_crate(self) -> android_auto::DisplayInsets {
        android_auto::DisplayInsets {
            top: self.top,
            bottom: self.bottom,
            left: self.left,
            right: self.right,
        }
    }
}

/// Audio mixing parameters.
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AudioConfig {
    /// Gain applied to the media channel while a navigation prompt or system
    /// sound is playing, matching how a real head unit ducks music.
    pub duck_gain: f32,
    /// Upper bound on buffered audio per channel. Older audio is dropped past
    /// this, trading a glitch for bounded latency.
    pub max_buffer_ms: u32,
}

impl Default for AudioConfig {
    fn default() -> Self {
        Self {
            duck_gain: 0.35,
            max_buffer_ms: 400,
        }
    }
}

/// Head unit identity sent to the phone during the service handshake.
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct HeadUnitConfig {
    pub name: String,
    pub car_model: String,
    pub car_year: String,
    pub car_serial: String,
    /// Where the driver sits: `left`, `right` or `centre`.
    pub driver_position: String,
    pub manufacturer: String,
    pub model: String,
    pub sw_build: String,
    pub sw_version: String,
    pub native_media: bool,
    /// Status bar elements the surrounding page already draws, so Android Auto
    /// should leave them out of its own. Any of `clock`, `battery`, `signal`.
    pub head_unit_ui_elements: Vec<String>,
    /// `auto`, `light` or `dark`.
    pub theme: String,
    /// Where the night sensor's answer comes from, which is what Android
    /// Auto's automatic theme and every navigation app's night palette
    /// follow: `dusk` for civil twilight where the car is, or `clock` for
    /// fixed hours.
    pub night_source: String,
    /// When night starts and ends under `clock`, as `HH:MM` local times.
    pub night_start: String,
    pub night_end: String,
    /// What the car runs on, which navigation apps use to decide whether to
    /// route via fuel or charging stops. Any of `unleaded`, `leaded`,
    /// `diesel`, `biodiesel`, `e85`, `lpg`, `cng`, `lng`, `electric`,
    /// `hydrogen`.
    pub fuel_types: Vec<String>,
    /// Charging connectors the car accepts, for an electric one. Any of
    /// `j1772`, `mennekes`, `chademo`, `combo1`, `combo2`, `gbt`, `nacs`,
    /// `supercharger`, `hpwc`, `roadster`.
    pub ev_connectors: Vec<String>,
}

impl Default for HeadUnitConfig {
    fn default() -> Self {
        Self {
            name: "tesbridge".to_string(),
            car_model: "Tesla".to_string(),
            car_year: "2020".to_string(),
            car_serial: "tesbridge".to_string(),
            driver_position: "left".to_string(),
            manufacturer: "tesbridge".to_string(),
            model: "Raspberry Pi".to_string(),
            sw_build: "1".to_string(),
            sw_version: "1.0".to_string(),
            native_media: false,
            head_unit_ui_elements: Vec::new(),
            theme: "auto".to_string(),
            night_source: "dusk".to_string(),
            night_start: "18:00".to_string(),
            night_end: "06:00".to_string(),
            // A Tesla on the NACS plug, since that is what this is built to
            // sit in. Superchargers are listed alongside because Android Auto
            // treats them as a separate connector.
            fuel_types: vec!["electric".to_string()],
            ev_connectors: vec!["nacs".to_string(), "supercharger".to_string()],
        }
    }
}

/// TLS for the frontend.
///
/// Serving over https is not about privacy here - the only network involved is
/// the one the bridge handed the phone. It is that browsers refuse
/// `navigator.geolocation` outside a secure context, and that is where the GPS
/// the phone navigates by comes from. Over plain http the position is simply
/// never offered, with no error the user would notice.
///
/// Both files have to be named for TLS to be used, and the certificate has to
/// be one the browser already trusts, which in a car means a real certificate
/// for a real name rather than something self signed.
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct TlsConfig {
    /// PEM certificate chain, leaf first. Overrides the issued one.
    pub cert: Option<PathBuf>,
    /// PEM private key, PKCS#8 or RSA. Overrides the issued one.
    pub key: Option<PathBuf>,
    /// Where a certificate issued through the settings page is written, and
    /// where one is looked for when the two above are not set. So a deployment
    /// that gets its certificate from Let's Encrypt never has to edit this
    /// file at all.
    pub dir: PathBuf,
    /// Where https is served. Plain http stays on `listen` regardless, because
    /// that is where the certificate gets configured in the first place.
    pub listen: SocketAddr,
}

impl Default for TlsConfig {
    fn default() -> Self {
        Self {
            cert: None,
            key: None,
            dir: PathBuf::from("/etc/tesbridge"),
            listen: "0.0.0.0:443"
                .parse()
                .expect("valid default tls listen addr"),
        }
    }
}

impl TlsConfig {
    /// The certificate and key to serve with, if there are any.
    ///
    /// An explicitly configured pair wins. Otherwise an issued one is used,
    /// but only once both halves are actually on disk - during issuance they
    /// appear one at a time, and half a pair is not worth restarting for.
    pub fn pair(&self) -> Option<(PathBuf, PathBuf)> {
        match (&self.cert, &self.key) {
            (Some(cert), Some(key)) => return Some((cert.clone(), key.clone())),
            (Some(_), None) => {
                log::error!("[tls] names a cert but no key, so http is served instead");
                return None;
            }
            (None, Some(_)) => {
                log::error!("[tls] names a key but no cert, so http is served instead");
                return None;
            }
            (None, None) => {}
        }

        let (cert, key) = self.issued();
        (cert.is_file() && key.is_file()).then_some((cert, key))
    }

    /// Where an issued certificate lives, whether or not it exists yet.
    pub fn issued(&self) -> (PathBuf, PathBuf) {
        (self.dir.join("fullchain.pem"), self.dir.join("privkey.pem"))
    }
}

/// Wireless Android Auto settings.
///
/// The phone is handed these over Bluetooth RFCOMM and then joins the access
/// point and dials the TCP port. tesbridge does not create the access point:
/// bring it up with NetworkManager or hostapd and describe it here.
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct WirelessConfig {
    /// Offer wireless Android Auto over Bluetooth.
    pub enabled: bool,
    /// Interface running the access point. Its MAC address is read from the
    /// kernel rather than configured, because that is the one value here the
    /// hardware decides: the SSID, the key and the address are all ours to
    /// choose, but a wrong MAC is the phone being told to look for a network
    /// that does not exist.
    pub interface: String,
    /// SSID of the access point the phone should join.
    pub ssid: String,
    /// Pre-shared key for that access point.
    pub psk: String,
    /// Overrides the MAC read from `interface`. Only needed when the access
    /// point runs somewhere other than this machine.
    pub wifi_mac: String,
    /// Address the phone connects back to, on the access point subnet.
    pub ip: String,
    /// TCP port the Android Auto session is accepted on.
    pub port: u16,
}

impl WirelessConfig {
    /// MAC address to hand the phone as the access point's BSSID.
    ///
    /// Read from the interface unless the config names one explicitly, so that
    /// moving to different hardware - or NetworkManager handing the AP a
    /// randomised address - does not quietly break the handshake. A mismatch
    /// here fails in a way that looks like nothing at all: Bluetooth pairing
    /// completes, the phone is told to join, and it never associates.
    pub fn mac_address(&self) -> String {
        if !self.wifi_mac.trim().is_empty() && !is_placeholder_mac(&self.wifi_mac) {
            return self.wifi_mac.trim().to_uppercase();
        }

        let path = format!("/sys/class/net/{}/address", self.interface);
        match std::fs::read_to_string(&path) {
            Ok(mac) => {
                let mac = mac.trim().to_uppercase();
                log::info!("access point mac {mac} read from {}", self.interface);
                mac
            }
            Err(e) => {
                log::error!(
                    "cannot read the mac address of {} ({e}); wireless Android Auto will not                      connect until [wireless] names an interface that exists, or sets wifi_mac",
                    self.interface,
                );
                self.wifi_mac.trim().to_uppercase()
            }
        }
    }
}

/// Whether a MAC is one of the stand-ins for "not filled in".
fn is_placeholder_mac(mac: &str) -> bool {
    mac.split(':').all(|octet| octet.chars().all(|c| c == '0'))
}

impl Default for WirelessConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            interface: "wlan0".to_string(),
            ssid: "tesbridge".to_string(),
            psk: "tesbridge1234".to_string(),
            wifi_mac: String::new(),
            ip: "10.42.0.1".to_string(),
            port: 5277,
        }
    }
}

impl Config {
    /// Read configuration from a TOML file.
    pub fn load(path: &Path) -> Result<Self, String> {
        let text = std::fs::read_to_string(path)
            .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
        toml::from_str(&text).map_err(|e| format!("cannot parse {}: {e}", path.display()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_configured_mac_wins_over_the_interface() {
        let cfg = WirelessConfig {
            interface: "does-not-exist".to_string(),
            wifi_mac: "d8:3a:dd:1b:2c:3d".to_string(),
            ..WirelessConfig::default()
        };
        assert_eq!(cfg.mac_address(), "D8:3A:DD:1B:2C:3D");
    }

    #[test]
    fn the_all_zero_mac_is_not_treated_as_configured() {
        // It was the default before the MAC was read from the kernel, so an
        // older config file still carries it and must not be sent as a BSSID.
        assert!(is_placeholder_mac("00:00:00:00:00:00"));
        assert!(!is_placeholder_mac("d8:3a:dd:1b:2c:3d"));
    }

    #[test]
    fn the_mac_comes_from_the_interface_when_one_is_not_configured() {
        // lo is the one interface every machine has, so this exercises the
        // sysfs read itself rather than any particular address.
        let cfg = WirelessConfig {
            interface: "lo".to_string(),
            wifi_mac: String::new(),
            ..WirelessConfig::default()
        };
        assert_eq!(cfg.mac_address(), "00:00:00:00:00:00");
    }
}
