//! State shared between the Android Auto session and the HTTP/WebSocket server.

use std::sync::Arc;

use android_auto::SendableAndroidAutoMessage;
use bytes::Bytes;
use serde::Serialize;
use tokio::sync::{RwLock, broadcast, mpsc, watch};

use crate::annexb;
use crate::config::Config;
use crate::mixer::Mixer;
use crate::night;
use crate::settings::Settings;

/// Depth of the queue of messages waiting to go to the phone. Input events are
/// only useful while fresh, so this is deliberately shallow.
const PHONE_QUEUE: usize = 64;

/// Sample rate everything is mixed to before being encoded.
pub const AUDIO_SAMPLE_RATE: u32 = 48_000;
/// Channel count everything is mixed to before being encoded.
pub const AUDIO_CHANNELS: u16 = 2;

/// What the frontend's `/api/displayState` reports.
///
/// Only `renderer` and the geometry really matter to us: the frontend has an
/// MJPEG path and an h264 path, and Android Auto only ever gives us h264, so
/// the h264 WebCodecs renderer is pinned. `is_responsive` is reported off
/// because the phone fixes the resolution for the whole session - letting the
/// frontend negotiate its own size would just make it ask for sizes we cannot
/// honour.
#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DisplayState {
    pub width: u16,
    pub height: u16,
    pub density: u16,
    pub resolution_preset: u8,
    pub renderer: u8,
    pub is_headless: u8,
    pub is_responsive: u8,
    pub is_h264: u8,
    pub refresh_rate: u32,
    pub quality: u8,
    pub is_rear_display_enabled: u8,
    pub is_rear_display_prioritised: u8,
}

impl DisplayState {
    /// Derive the state from the current settings.
    pub fn from_settings(settings: &Settings) -> Self {
        let (width, height) = settings.dimensions();
        Self {
            width,
            height,
            density: settings.dpi,
            // The vendored frontend's preset list is replaced with Android
            // Auto's three, in this order. See `web/PATCHES.md`.
            resolution_preset: match settings.resolution.as_str() {
                "480p" => 0,
                "1080p" => 2,
                _ => 1,
            },
            renderer: 1,
            is_headless: 1,
            is_responsive: 0,
            is_h264: 1,
            refresh_rate: settings.fps,
            quality: 90,
            is_rear_display_enabled: 0,
            is_rear_display_prioritised: 0,
        }
    }
}

/// Fan-out point for the h264 stream, plus the cached bytes a late joiner needs.
pub struct VideoHub {
    /// Live stream to every connected browser.
    tx: broadcast::Sender<Bytes>,
    /// Parameter sets and last keyframe, replayed to new subscribers.
    primer: RwLock<Primer>,
    /// Number of browsers currently watching.
    viewers: watch::Sender<usize>,
}

#[derive(Default)]
struct Primer {
    sps: Option<Bytes>,
    pps: Option<Bytes>,
    keyframe: Option<Bytes>,
    /// Every access unit published since that keyframe, in order.
    ///
    /// The keyframe on its own is not enough. The live frames a late joiner
    /// receives next reference pictures built from the frames in between, so
    /// priming with the keyframe alone decodes as a dark, ghosted version of
    /// the screen until Android Auto happens to send another one - which it
    /// does on its own schedule, sometimes tens of seconds later. Replaying
    /// the tail closes that gap exactly.
    since: Vec<Bytes>,
    since_bytes: usize,
    /// Set when the tail outgrew `MAX_TAIL` and was abandoned. The frames kept
    /// are then no longer contiguous, so they cannot be replayed at all.
    truncated: bool,
}

impl Primer {
    /// Android Auto is miserly with keyframes - measured here, one at the start
    /// of a session and then nothing for over a minute - and there is no way to
    /// ask it for another, so this has to cover a long gap. Around seven
    /// minutes at the rate it actually sends, and a hard ceiling on what one
    /// session can hold.
    const MAX_TAIL: usize = 32 * 1024 * 1024;
}

impl VideoHub {
    /// Create a hub. `capacity` bounds how far a slow browser may lag before it
    /// is dropped from the broadcast and has to be re-primed.
    pub fn new(capacity: usize) -> Self {
        let (tx, _) = broadcast::channel(capacity);
        let (viewers, _) = watch::channel(0);
        Self {
            tx,
            primer: RwLock::new(Primer::default()),
            viewers,
        }
    }

    /// Publish one access unit as received from the phone.
    pub async fn publish(&self, data: Bytes) {
        // Done before caching or fanning out so every browser, and the primer a
        // late joiner gets, sees the same corrected parameter sets.
        let data = match annexb::constrain_baseline_sps(&data) {
            Some(fixed) => Bytes::from(fixed),
            None => data,
        };

        let mut sps = None;
        let mut pps = None;
        let mut keyframe = false;

        annexb::for_each_nal(&data, |t, range| match t {
            annexb::NAL_SPS => sps = Some(data.slice(range)),
            annexb::NAL_PPS => pps = Some(data.slice(range)),
            annexb::NAL_IDR => keyframe = true,
            _ => {}
        });

        {
            let mut primer = self.primer.write().await;
            if let Some(sps) = sps {
                primer.sps = Some(sps);
            }
            if let Some(pps) = pps {
                primer.pps = Some(pps);
            }
            if keyframe {
                primer.keyframe = Some(data.clone());
                primer.since.clear();
                primer.since_bytes = 0;
                primer.truncated = false;
            } else if primer.keyframe.is_some() && !primer.truncated {
                if primer.since_bytes + data.len() <= Primer::MAX_TAIL {
                    primer.since_bytes += data.len();
                    primer.since.push(data.clone());
                } else {
                    log::warn!(
                        "no keyframe from the phone in {} bytes of video; \
                         a browser joining now will see a smeared picture \
                         until the next one",
                        primer.since_bytes,
                    );
                    primer.since.clear();
                    primer.truncated = true;
                }
            }
        }

        // No subscribers is the normal idle case, not an error.
        let _ = self.tx.send(data);
    }

    /// Subscribe to the live stream.
    pub fn subscribe(&self) -> broadcast::Receiver<Bytes> {
        self.tx.subscribe()
    }

    /// Bytes to send a newly connected browser before the live stream, so its
    /// decoder can configure itself and show a frame right away.
    pub async fn primer_bytes(&self) -> Option<Bytes> {
        let primer = self.primer.read().await;
        let keyframe = primer.keyframe.as_ref()?;

        let mut out = Vec::with_capacity(
            keyframe.len()
                + primer.sps.as_ref().map_or(0, |b| b.len())
                + primer.pps.as_ref().map_or(0, |b| b.len())
                + primer.since_bytes,
        );
        // Harmless if the keyframe access unit repeats them: the decoder just
        // reconfigures with identical parameters.
        if let Some(sps) = &primer.sps {
            out.extend_from_slice(sps);
        }
        if let Some(pps) = &primer.pps {
            out.extend_from_slice(pps);
        }
        out.extend_from_slice(keyframe);
        for frame in &primer.since {
            out.extend_from_slice(frame);
        }
        Some(Bytes::from(out))
    }

    /// Forget the cached stream, so a browser reconnecting after the phone went
    /// away is not primed with a stale frame from the previous session.
    pub async fn reset(&self) {
        *self.primer.write().await = Primer::default();
    }

    /// Register a viewer, returning a guard that deregisters on drop.
    pub fn add_viewer(self: &Arc<Self>) -> ViewerGuard {
        self.viewers.send_modify(|n| *n += 1);
        ViewerGuard { hub: self.clone() }
    }

    /// Wait until at least one browser is watching, or `timeout` elapses.
    ///
    /// Android Auto blocks video setup on this, which is exactly the gate we
    /// want: no point telling the phone we have focus with nothing to draw on.
    /// The timeout keeps a headless boot from stalling the session forever.
    pub async fn wait_for_viewer(&self, timeout: std::time::Duration) {
        let mut rx = self.viewers.subscribe();
        if *rx.borrow_and_update() > 0 {
            return;
        }
        let _ = tokio::time::timeout(timeout, async {
            while rx.changed().await.is_ok() {
                if *rx.borrow_and_update() > 0 {
                    return;
                }
            }
        })
        .await;
    }
}

/// Decrements the viewer count when a display socket goes away.
pub struct ViewerGuard {
    hub: Arc<VideoHub>,
}

impl Drop for ViewerGuard {
    fn drop(&mut self) {
        self.hub.viewers.send_modify(|n| *n = n.saturating_sub(1));
    }
}

/// Everything the HTTP handlers and the Android Auto traits both need.
pub struct AppState {
    pub cfg: Arc<Config>,
    pub video: Arc<VideoHub>,
    pub mixer: Arc<Mixer>,
    /// Fragmented MP4 media segments of FLAC audio, fanned out to browsers.
    pub audio_tx: broadcast::Sender<Bytes>,
    /// The MP4 initialisation segment, sent to each browser before any media
    /// segment. Constant for the life of the process.
    pub audio_init: Bytes,
    /// Messages headed for the phone: touch events and sensor updates.
    ///
    /// Replaced on every new session, because the protocol crate takes a fresh
    /// receiver each time a phone connects. Holding one sender forever would
    /// leave input going nowhere after the first reconnect.
    to_phone: RwLock<mpsc::Sender<SendableAndroidAutoMessage>>,
    pub display: RwLock<DisplayState>,
    /// Bumped whenever a setting the protocol only reads at session start
    /// changes, which makes the session loop drop the current session and
    /// bring a new one up carrying the new values.
    pub restart_session: watch::Sender<u64>,
    /// Whether a phone is currently connected, for the frontend's banner.
    pub phone_connected: watch::Sender<bool>,
    /// Bumped when a certificate has been issued or renewed, so the TLS
    /// listener starts or reloads without the bridge being restarted.
    pub cert_updated: watch::Sender<u64>,
    /// When a key frame was last asked for, so a page that opens several
    /// sockets at once asks the phone to restart its stream once rather than
    /// several times.
    last_keyframe_request: std::sync::Mutex<Option<std::time::Instant>>,
    /// The last position the browser reported, which is what dusk is worked
    /// out from. Absent until the page has a fix to give.
    last_fix: RwLock<Option<(f64, f64)>>,
    /// What the phone was last told about the darkness, so it is only told
    /// again when the answer changes.
    night_told: RwLock<Option<bool>>,
    pub settings: RwLock<Settings>,
}

impl AppState {
    /// Build the shared state.
    pub fn new(cfg: Arc<Config>, settings: Settings, audio_init: Bytes) -> Arc<Self> {
        // Discarded immediately: the first real receiver is handed out when a
        // phone connects, via `renew_phone_channel`.
        let (to_phone, _) = mpsc::channel(PHONE_QUEUE);
        // Deliberately dropping the initial receiver: browsers subscribe on
        // connect, and with no listeners the mixer's sends are simply discarded
        // instead of queueing up stale audio.
        let (audio_tx, _) = broadcast::channel(64);
        let display = DisplayState::from_settings(&settings);

        Arc::new(Self {
            mixer: Arc::new(Mixer::new(cfg.audio.clone())),
            video: Arc::new(VideoHub::new(64)),
            audio_tx,
            audio_init,
            to_phone: RwLock::new(to_phone),
            display: RwLock::new(display),
            phone_connected: watch::channel(false).0,
            restart_session: watch::channel(0).0,
            cert_updated: watch::channel(0).0,
            last_keyframe_request: std::sync::Mutex::new(None),
            last_fix: RwLock::new(None),
            night_told: RwLock::new(None),
            settings: RwLock::new(settings),
            cfg,
        })
    }

    /// Ask the session loop to restart, so settings the protocol only reads at
    /// session start take effect without waiting for the phone to disconnect.
    pub fn request_session_restart(&self) {
        self.restart_session.send_modify(|n| *n += 1);
    }

    /// Ask the phone to send a key frame, by telling it video focus changed.
    ///
    /// There is no "send me a key frame" message in the protocol. What there
    /// is, is a focus indication the phone answers by restarting its stream -
    /// and a restarted stream opens with parameter sets and an IDR, which is
    /// exactly what a decoder that just attached needs. Without this a browser
    /// that connects while nothing is cached shows black until the phone emits
    /// a key frame of its own accord, which on a screen that is not changing
    /// can be a long time.
    ///
    /// Throttled, because one page opens several sockets within a few
    /// milliseconds and there is no point asking more than once.
    pub async fn request_keyframe(&self) {
        const THROTTLE: std::time::Duration = std::time::Duration::from_secs(1);

        if !*self.phone_connected.borrow() {
            return;
        }

        {
            let mut last = self
                .last_keyframe_request
                .lock()
                .expect("keyframe request time is never poisoned");
            let now = std::time::Instant::now();
            if last.is_some_and(|at| now.duration_since(at) < THROTTLE) {
                return;
            }
            *last = Some(now);
        }

        let mut indication = android_auto::Wifi::VideoFocusIndication::new();
        indication.set_focus_mode(android_auto::Wifi::video_focus_mode::Enum::FOCUSED);
        // Unrequested: the phone did not ask, we are telling it.
        indication.set_unrequested(true);

        log::debug!("asking the phone for a key frame");
        self.send_to_phone(android_auto::AndroidAutoMessage::VideoFocus(indication))
            .await;
    }

    /// Replace the outbound channel and return the receiver for a new session.
    pub async fn renew_phone_channel(&self) -> mpsc::Receiver<SendableAndroidAutoMessage> {
        let (tx, rx) = mpsc::channel(PHONE_QUEUE);
        *self.to_phone.write().await = tx;
        rx
    }

    /// Remember where the car is, so dusk can be worked out for the place it
    /// is actually in rather than the place it set off from.
    pub async fn record_fix(&self, latitude: f64, longitude: f64) {
        *self.last_fix.write().await = Some((latitude, longitude));
    }

    /// Whether it is dark, by whichever means the operator chose.
    ///
    /// Dusk needs a position, and there is none until the browser has shared
    /// one, so until then this falls back to the nominated hours rather than
    /// insisting it is daylight.
    pub async fn is_night(&self) -> bool {
        let settings = self.settings.read().await;
        let source = night::Source::parse(&settings.night_source);
        let fix = *self.last_fix.read().await;

        let now = crate::clock::now_seconds();

        if source == night::Source::Dusk
            && let Some((latitude, longitude)) = fix
        {
            return night::is_dark_at(latitude, longitude, now);
        }

        let start = night::parse_time(&settings.night_start).unwrap_or(18 * 60);
        let end = night::parse_time(&settings.night_end).unwrap_or(6 * 60);
        night::in_clock_night(night::local_minutes(now), start, end)
    }

    /// Tell the phone whether it is dark, if that has changed since the last
    /// time it was told.
    ///
    /// `force` sends the answer whatever it is, which is what a phone that
    /// has just subscribed to the sensor needs: it starts with no value at
    /// all and will sit in daylight until given one.
    pub async fn publish_night(&self, force: bool) {
        let night = self.is_night().await;

        {
            let mut told = self.night_told.write().await;
            if !force && *told == Some(night) {
                return;
            }
            *told = Some(night);
        }

        log::info!(
            "telling the phone it is {} at {}",
            if night { "night" } else { "daylight" },
            night::describe(crate::clock::now_seconds()),
        );

        let mut mode = android_auto::Wifi::NightMode::new();
        mode.set_is_night(night);
        let mut event = android_auto::Wifi::SensorEventIndication::new();
        event.night_mode.push(mode);
        self.send_to_phone(android_auto::AndroidAutoMessage::Sensor(event))
            .await;
    }

    /// Forget what the phone was told, so the next publish says it again.
    /// A new session starts a phone with no value at all.
    pub async fn forget_night(&self) {
        *self.night_told.write().await = None;
    }

    /// Queue a message for the phone, logging rather than failing if the
    /// session is not up - input arriving while disconnected is expected.
    pub async fn send_to_phone(&self, msg: android_auto::AndroidAutoMessage) {
        let sender = self.to_phone.read().await;
        if let Err(e) = sender.try_send(msg.sendable()) {
            log::debug!("dropping message for phone: {e}");
        }
    }
}
