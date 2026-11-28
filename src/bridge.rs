//! The Android Auto head unit implementation.
//!
//! Every trait the `android-auto` crate needs is implemented here, and each one
//! does the same kind of thing: move bytes between the phone's session and the
//! shared state the web server reads from.

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use android_auto::{
    AndroidAutoAudioInputTrait, AndroidAutoAudioOutputTrait, AndroidAutoBluetoothTrait,
    AndroidAutoInputChannelTrait, AndroidAutoMainTrait, AndroidAutoMessage, AndroidAutoSensorTrait,
    AndroidAutoVideoChannelTrait, AndroidAutoWiredTrait, AndroidAutoWirelessTrait,
    AudioChannelType, BluetoothInformation, DisplayInsets, InputConfiguration, NetworkInformation,
    SendableAndroidAutoMessage, SensorInformation, UiConfiguration, VideoConfiguration, Wifi,
    WindowCornerRadii,
};
use bluetooth_rust::BluetoothAdapterTrait;
use bytes::Bytes;
use tokio::sync::mpsc;

use crate::config::{self, Config};
use crate::settings::Settings;
use crate::state::AppState;

/// Map configured names onto protocol enums, dropping - with a warning - any
/// the protocol has no value for, so a typo costs one entry rather than the
/// session.
fn named<T>(names: &[String], lookup: fn(&str) -> Option<T>, what: &str) -> Vec<T> {
    names
        .iter()
        .filter_map(|name| match lookup(name) {
            Some(value) => Some(value),
            None => {
                log::warn!("ignoring unknown {what} {name}");
                None
            }
        })
        .collect()
}

/// How long video setup waits for a browser before giving up and telling the
/// phone we have focus anyway.
const FOCUS_WAIT: Duration = Duration::from_secs(15);

/// Head unit implementation shared between the protocol tasks.
#[derive(Clone)]
pub struct Bridge {
    inner: Arc<Inner>,
}

struct Inner {
    state: Arc<AppState>,
    video: VideoConfiguration,
    sensors: SensorInformation,
    input: InputConfiguration,
    network: NetworkInformation,
    bluetooth_info: BluetoothInformation,
    /// `None` when no adapter could be opened, which rules out wireless.
    bluetooth: Option<Arc<bluetooth_rust::BluetoothAdapter>>,
}

impl Bridge {
    /// Assemble the head unit from configuration and shared state.
    /// Build a bridge for one session.
    ///
    /// `settings` is a snapshot taken when the session starts: Android Auto
    /// reads the video configuration once, during service discovery, so these
    /// values are fixed for as long as the session lives.
    pub fn new(
        cfg: &Config,
        settings: &Settings,
        state: Arc<AppState>,
        bluetooth: Option<(Arc<bluetooth_rust::BluetoothAdapter>, String)>,
    ) -> Self {
        let (adapter, bluetooth_address) = match bluetooth {
            Some((adapter, address)) => (Some(adapter), address),
            None => (None, String::new()),
        };
        let (width, height) = settings.dimensions();

        // Only sensors we can actually answer for. Advertising more invites the
        // phone to ask for data we would never send.
        let mut sensors = HashSet::new();
        sensors.insert(Wifi::sensor_type::Enum::LOCATION);
        sensors.insert(Wifi::sensor_type::Enum::DRIVING_STATUS);
        // Without this the phone has no idea whether it is dark, and its
        // automatic theme - and every navigation app's night palette - stays
        // in daylight whatever the hour.
        sensors.insert(Wifi::sensor_type::Enum::NIGHT_DATA);

        Self {
            inner: Arc::new(Inner {
                state,
                video: VideoConfiguration {
                    resolution: settings.resolution_enum(),
                    fps: settings.fps_enum(),
                    dpi: settings.dpi,
                    margin_width: cfg.video.margin_width,
                    margin_height: cfg.video.margin_height,
                    ui: UiConfiguration {
                        margins: DisplayInsets::default(),
                        content_insets: cfg.video.content_insets.to_crate(),
                        head_unit_ui_elements: settings.ui_elements(),
                        theme: settings.theme_enum(),
                        // The browser gives us square corners, but saying so
                        // is what makes the phone believe the driver position
                        // we report rather than assuming right hand drive.
                        blended_ui: Some(WindowCornerRadii::default()),
                    },
                },
                sensors: SensorInformation {
                    sensors,
                    // Unknown names are dropped with a warning rather than
                    // failing the session over a typo in the config file.
                    fuel_types: named(&cfg.head_unit.fuel_types, config::fuel_type, "fuel type"),
                    ev_connector_types: named(
                        &cfg.head_unit.ev_connectors,
                        config::ev_connector,
                        "charging connector",
                    ),
                },
                input: InputConfiguration {
                    // No physical buttons on a browser, so no keycodes are
                    // claimed; touch is the whole input surface.
                    keycodes: Vec::new(),
                    touchscreen: Some((width, height)),
                },
                network: NetworkInformation {
                    ssid: cfg.wireless.ssid.clone(),
                    psk: cfg.wireless.psk.clone(),
                    mac_addr: cfg.wireless.mac_address(),
                    ip: cfg.wireless.ip.clone(),
                    port: cfg.wireless.port,
                    security_mode: android_auto::Bluetooth::SecurityMode::WPA2_PERSONAL,
                    ap_type: android_auto::Bluetooth::AccessPointType::STATIC,
                },
                bluetooth_info: BluetoothInformation {
                    address: bluetooth_address,
                },
                bluetooth: adapter,
            }),
        }
    }

    fn state(&self) -> &Arc<AppState> {
        &self.inner.state
    }
}

#[async_trait::async_trait]
impl AndroidAutoVideoChannelTrait for Bridge {
    async fn receive_video(&self, data: Vec<u8>, _timestamp: Option<u64>) {
        self.state().video.publish(Bytes::from(data)).await;
    }

    async fn setup_video(&self) -> Result<(), ()> {
        log::info!("phone opened the video channel");
        Ok(())
    }

    async fn teardown_video(&self) {
        log::info!("phone closed the video channel");
        self.state().video.reset().await;
    }

    async fn wait_for_focus(&self) {
        // Video setup blocks here, so this is the natural place to hold off
        // until something is actually looking at the stream.
        self.state().video.wait_for_viewer(FOCUS_WAIT).await;
    }

    async fn set_focus(&self, focus: bool) {
        log::info!("video focus is now {focus}");
    }

    fn retrieve_video_configuration(&self) -> &VideoConfiguration {
        &self.inner.video
    }
}

#[async_trait::async_trait]
impl AndroidAutoAudioOutputTrait for Bridge {
    async fn open_output_channel(&self, t: AudioChannelType) -> Result<(), ()> {
        log::debug!("opening {t:?} audio output");
        Ok(())
    }

    async fn close_output_channel(&self, t: AudioChannelType) -> Result<(), ()> {
        log::debug!("closing {t:?} audio output");
        Ok(())
    }

    async fn receive_output_audio(&self, t: AudioChannelType, data: Vec<u8>) {
        if !self.state().settings.read().await.audio_enabled {
            return;
        }
        self.state().mixer.push(&t, &data).await;
    }

    async fn start_output_audio(&self, t: AudioChannelType) {
        log::debug!("{t:?} audio started");
    }

    async fn stop_output_audio(&self, t: AudioChannelType) {
        log::debug!("{t:?} audio stopped");
    }
}

#[async_trait::async_trait]
impl AndroidAutoAudioInputTrait for Bridge {
    async fn open_input_channel(&self) -> Result<(), ()> {
        // Returning an error here fails the whole session, so the channel is
        // accepted and simply never fed. Voice input would need microphone
        // capture in the browser, which the frontend does not do yet.
        log::warn!("phone requested microphone input; tesbridge has no capture source");
        Ok(())
    }

    async fn close_input_channel(&self) -> Result<(), ()> {
        Ok(())
    }

    async fn start_input_audio(&self) {}

    async fn stop_input_audio(&self) {}

    async fn audio_input_ack(&self, _chan: u8, _ack: Wifi::AVMediaAckIndication) {}
}

#[async_trait::async_trait]
impl AndroidAutoSensorTrait for Bridge {
    fn get_supported_sensors(&self) -> &SensorInformation {
        &self.inner.sensors
    }

    async fn start_sensor(&self, stype: Wifi::sensor_type::Enum) -> Result<(), ()> {
        log::info!("phone subscribed to sensor {stype:?}");

        if stype == Wifi::sensor_type::Enum::NIGHT_DATA {
            // A phone that has just subscribed holds no value at all, so send
            // one whether or not it matches what the last session was told.
            self.state().forget_night().await;
            self.state().publish_night(true).await;
        }

        if stype == Wifi::sensor_type::Enum::DRIVING_STATUS {
            // Report unrestricted once on subscribe; without an initial value
            // the phone keeps its interface locked down.
            let mut status = Wifi::DrivingStatus::new();
            status.set_status(0);
            let mut event = Wifi::SensorEventIndication::new();
            event.driving_status.push(status);
            self.state()
                .send_to_phone(AndroidAutoMessage::Sensor(event))
                .await;
        }

        Ok(())
    }
}

#[async_trait::async_trait]
impl AndroidAutoInputChannelTrait for Bridge {
    async fn binding_request(&self, code: u32) -> Result<(), ()> {
        // No keycodes are advertised, so nothing should bind.
        log::debug!("rejecting key binding request for {code}");
        Err(())
    }

    fn retrieve_input_configuration(&self) -> &InputConfiguration {
        &self.inner.input
    }
}

#[async_trait::async_trait]
impl AndroidAutoBluetoothTrait for Bridge {
    async fn do_stuff(&self) {}

    fn get_config(&self) -> &BluetoothInformation {
        &self.inner.bluetooth_info
    }
}

#[async_trait::async_trait]
impl AndroidAutoWirelessTrait for Bridge {
    async fn setup_bluetooth_profile(
        &self,
        suggestions: &bluetooth_rust::BluetoothRfcommProfileSettings,
    ) -> Result<bluetooth_rust::BluetoothRfcommProfileAsync, String> {
        let adapter = self
            .inner
            .bluetooth
            .as_ref()
            .ok_or_else(|| "no bluetooth adapter".to_string())?;

        match adapter.supports_async() {
            Some(adapter) => adapter.register_rfcomm_profile(suggestions.clone()).await,
            None => Err("bluetooth adapter has no async support".to_string()),
        }
    }

    fn get_wifi_details(&self) -> NetworkInformation {
        self.inner.network.clone()
    }
}

impl AndroidAutoWiredTrait for Bridge {}

#[async_trait::async_trait]
impl AndroidAutoMainTrait for Bridge {
    async fn connect(&self) {
        log::info!("phone connected");
        // send_replace rather than send: nothing subscribes to this watch, it
        // is only ever read with borrow(), and send() would fail with no
        // receivers and leave the flag stale.
        self.state().phone_connected.send_replace(true);
    }

    async fn disconnect(&self) {
        log::info!("phone disconnected");
        self.state().phone_connected.send_replace(false);
        // Drop stale media so a reconnecting browser is not primed with a frame
        // or a burst of audio from the previous session.
        self.state().video.reset().await;
        self.state().mixer.clear().await;
    }

    async fn get_receiver(&self) -> Option<mpsc::Receiver<SendableAndroidAutoMessage>> {
        // Asked for once per session, so each session gets its own channel.
        Some(self.state().renew_phone_channel().await)
    }

    fn supports_bluetooth(&self) -> Option<&dyn AndroidAutoBluetoothTrait> {
        if self.inner.bluetooth.is_some() {
            Some(self)
        } else {
            None
        }
    }

    fn supports_wireless(&self) -> Option<Arc<dyn AndroidAutoWirelessTrait>> {
        if self.inner.state.cfg.wireless.enabled && self.inner.bluetooth.is_some() {
            Some(Arc::new(self.clone()))
        } else {
            None
        }
    }

    fn supports_wired(&self) -> Option<Arc<dyn AndroidAutoWiredTrait>> {
        if self.inner.state.cfg.usb {
            Some(Arc::new(self.clone()))
        } else {
            None
        }
    }
}
