//! The HTTP side of the bridge: the frontend's REST API, plus static hosting.
//!
//! The endpoints here are the ones `js/core/api-client.js` calls. Settings that
//! belong to a full Tesla Android install - the soft AP, offline mode, firmware
//! downloads - have no meaning for tesbridge and are accepted and ignored so
//! the settings pages still render instead of erroring out.
//!
//! Settings that do mean something are stored through `AppState::settings` and
//! persisted. The display ones - resolution, frame rate, density - and the head
//! unit ones are read by the protocol only when a session starts, so changing
//! any of them asks the session loop to bring a new session up.

use std::sync::Arc;

use axum::Router;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::routing::{get, post};
use serde_json::{Value, json};
use tower_http::services::ServeDir;
use tower_http::set_header::SetResponseHeaderLayer;

use crate::sockets;
use crate::state::{AppState, DisplayState};

/// Build the application router.
pub fn router(state: Arc<AppState>) -> Router {
    let web_root = state.cfg.web_root.clone();

    Router::new()
        .route("/api/configuration", get(configuration))
        .route(
            "/api/displayState",
            get(display_state).post(post_display_state),
        )
        .route("/api/deviceInfo", get(device_info))
        .route("/api/health", get(health))
        .route("/api/openUpdater", get(open_updater))
        .route("/api/browserAudioState", post(browser_audio_state))
        .route("/api/browserAudioVolume", post(browser_audio_volume))
        .route("/api/gpsState", post(gps_state))
        .route("/api/headUnit", post(head_unit))
        .route("/api/certificate", get(certificate).post(post_certificate))
        .route("/api/certificate/issue", post(issue_certificate))
        .route("/api/certificate/reload", post(reload_certificate))
        // Accepted so the settings UI works, but nothing here manages the
        // access point or any offline mode.
        .route("/api/softApBand", post(ignored))
        .route("/api/softApChannel", post(ignored))
        .route("/api/softApChannelWidth", post(ignored))
        .route("/api/softApState", post(ignored))
        .route("/api/offlineModeState", post(ignored))
        .route("/api/offlineModeTelemetryState", post(ignored))
        .route("/api/offlineModeTeslaFirmwareDownloads", post(ignored))
        .route("/sockets/display", get(sockets::display))
        .route("/sockets/audio", get(sockets::audio))
        .route("/sockets/touchscreen", get(sockets::touchscreen))
        .route("/sockets/gps", get(sockets::gps))
        .fallback_service(static_files(web_root))
        .with_state(state)
}

/// The frontend itself, served so that a browser always notices when it has
/// changed.
///
/// `ServeDir` dates every file but says nothing about how long it may be
/// reused, which leaves a browser free to guess - and the guess is a share of
/// the file's age, so pages that had sat still for a while were kept for days.
/// A page from before a settings section was added simply has no entry for it,
/// which looks like the menu losing items at random. Asking for revalidation
/// costs one small conditional request per file, answered with a 304 for
/// everything that really is unchanged.
fn static_files(web_root: std::path::PathBuf) -> Router {
    Router::new()
        .fallback_service(ServeDir::new(web_root).append_index_html_on_directories(true))
        .layer(SetResponseHeaderLayer::overriding(
            axum::http::header::CACHE_CONTROL,
            axum::http::HeaderValue::from_static("no-cache"),
        ))
}

/// The `persist.*` properties the frontend's settings pages read.
async fn configuration(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    let settings = state.settings.read().await;
    let cfg = &state.cfg;

    axum::Json(json!({
        "persist.tesla-android.browser_audio.is_enabled": bool_prop(settings.audio_enabled),
        // A whole percentage: the frontend divides this by 100 itself.
        "persist.tesla-android.browser_audio.volume": settings.audio_volume.to_string(),
        "persist.tesla-android.gps.is_active": bool_prop(settings.gps_enabled),
        "persist.tesla-android.softap.is_enabled": bool_prop(cfg.wireless.enabled),
        "persist.tesla-android.softap.ssid": cfg.wireless.ssid.clone(),
        "persist.tesla-android.softap.band_type": "1",
        "persist.tesla-android.softap.channel": "6",
        "persist.tesla-android.softap.channel_width": "2",
        "persist.tesla-android.offline-mode.is_enabled": "0",
        "persist.tesla-android.offline-mode.telemetry.is_enabled": "0",
        "persist.tesla-android.offline-mode.tesla-firmware-downloads": "0",
        // tesbridge additions, read by the patched head unit settings page.
        "tesbridge.head_unit.driver_position": settings.driver_position.clone(),
        "tesbridge.head_unit.theme": settings.theme.clone(),
        "tesbridge.head_unit.ui_elements": settings.head_unit_ui_elements.join(","),
        "tesbridge.head_unit.night_source": settings.night_source.clone(),
        "tesbridge.head_unit.night_start": settings.night_start.clone(),
        "tesbridge.head_unit.night_end": settings.night_end.clone(),
    }))
}

/// The frontend parses these as integers, so booleans go over as "1" or "0".
fn bool_prop(value: bool) -> &'static str {
    if value { "1" } else { "0" }
}

async fn display_state(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    axum::Json(*state.display.read().await)
}

/// Apply the display settings the frontend sends.
///
/// Only resolution, frame rate and density are taken: the renderer is pinned to
/// h264 WebCodecs because that is the only thing Android Auto gives us, and
/// responsive resizing stays off because the phone fixes the resolution for the
/// whole session. The geometry in the request is the frontend's own idea of a
/// good size and is ignored for the same reason - it follows from the preset.
///
/// All three are session-fixed, so a change restarts the session rather than
/// pretending to apply mid-stream. The reply is the state that will be in force
/// once it comes back up, which is what the settings page then displays.
async fn post_display_state(State(state): State<Arc<AppState>>, body: String) -> impl IntoResponse {
    let Ok(requested) = serde_json::from_str::<Value>(&body) else {
        return (StatusCode::BAD_REQUEST, axum::Json(Value::Null));
    };

    let mut settings = state.settings.write().await;
    let before = settings.clone();

    if let Some(preset) = requested.get("resolutionPreset").and_then(Value::as_u64) {
        settings.resolution = match preset {
            0 => "480p",
            2 => "1080p",
            _ => "720p",
        }
        .to_string();
    }
    if let Some(fps) = requested.get("refreshRate").and_then(Value::as_u64) {
        settings.fps = fps as u32;
    }
    if let Some(dpi) = requested.get("density").and_then(Value::as_u64) {
        settings.dpi = dpi.min(u16::MAX as u64) as u16;
    }
    settings.clamp();

    let changed = settings.resolution != before.resolution
        || settings.fps != before.fps
        || settings.dpi != before.dpi;

    let display = DisplayState::from_settings(&settings);
    if changed {
        settings.save(&state.cfg.state_file);
        log::info!(
            "display is now {}x{} at {} dpi, {} Hz; restarting the session to apply it",
            display.width,
            display.height,
            display.density,
            display.refresh_rate,
        );
    }
    drop(settings);

    *state.display.write().await = display;
    if changed {
        state.request_session_restart();
    }

    (StatusCode::OK, axum::Json(json!(display)))
}

/// Head unit settings that change how Android Auto draws itself.
///
/// All of these are session-fixed, like the display ones.
async fn head_unit(State(state): State<Arc<AppState>>, body: String) -> impl IntoResponse {
    let Ok(requested) = serde_json::from_str::<Value>(&body) else {
        return StatusCode::BAD_REQUEST;
    };

    let mut settings = state.settings.write().await;
    let before = settings.clone();

    if let Some(position) = requested.get("driverPosition").and_then(Value::as_str) {
        settings.driver_position = position.to_string();
    }
    if let Some(theme) = requested.get("theme").and_then(Value::as_str) {
        settings.theme = theme.to_string();
    }
    // A comma separated list rather than an array, because that is what the
    // frontend's property store can hold.
    if let Some(elements) = requested.get("uiElements").and_then(Value::as_str) {
        settings.head_unit_ui_elements = elements
            .split(',')
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .map(str::to_string)
            .collect();
    }
    if let Some(value) = requested.get("nightSource").and_then(Value::as_str) {
        settings.night_source = value.to_string();
    }
    if let Some(value) = requested.get("nightStart").and_then(Value::as_str) {
        settings.night_start = value.to_string();
    }
    if let Some(value) = requested.get("nightEnd").and_then(Value::as_str) {
        settings.night_end = value.to_string();
    }
    settings.clamp();

    // The night sensor is read continuously rather than at session start, so
    // these take effect without the phone being reconnected.
    let night_changed = settings.night_source != before.night_source
        || settings.night_start != before.night_start
        || settings.night_end != before.night_end;

    let changed = settings.driver_position != before.driver_position
        || settings.theme != before.theme
        || settings.head_unit_ui_elements != before.head_unit_ui_elements;
    if changed {
        settings.save(&state.cfg.state_file);
        log::info!(
            "head unit is now driver {}, {} theme, drawing {}; restarting the session to apply it",
            settings.driver_position,
            settings.theme,
            if settings.head_unit_ui_elements.is_empty() {
                "nothing".to_string()
            } else {
                settings.head_unit_ui_elements.join(", ")
            },
        );
    }
    if night_changed {
        settings.save(&state.cfg.state_file);
    }
    drop(settings);

    if night_changed {
        state.publish_night(true).await;
    }
    if changed {
        state.request_session_restart();
    }

    StatusCode::OK
}

/// What the certificate panel shows.
///
/// The DNS token is reported as present or absent and never returned: there is
/// no reason for a browser to be able to read a credential back out, and the
/// settings page only ever needs to know whether one has been set.
async fn certificate(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    let settings = state.settings.read().await;
    let cert = &settings.certificate;
    let (issued_cert, _) = state.cfg.tls.issued();

    axum::Json(json!({
        "hostname": cert.hostname,
        "email": cert.email,
        "dnsProvider": cert.dns_provider,
        "staging": cert.staging,
        "hasToken": !cert.dns_token.trim().is_empty(),
        "ready": cert.complete().is_ok(),
        "problem": cert.complete().err(),
        // Whether a certificate is actually in place, which is a different
        // question from whether one has been configured.
        "serving": state.cfg.tls.pair().is_some(),
        "issuedAt": issued_at(&issued_cert),
    }))
}

/// Last-modified time of the issued certificate, as a unix timestamp.
///
/// Not the expiry date, which would mean parsing the certificate; a renewal
/// moves this forward, which is the thing worth seeing on a settings page.
fn issued_at(path: &std::path::Path) -> Option<u64> {
    let modified = std::fs::metadata(path).and_then(|m| m.modified()).ok()?;
    modified
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .map(|d| d.as_secs())
}

/// Store the certificate settings. Issuance is a separate, explicit step.
async fn post_certificate(State(state): State<Arc<AppState>>, body: String) -> impl IntoResponse {
    let Ok(requested) = serde_json::from_str::<Value>(&body) else {
        return (StatusCode::BAD_REQUEST, "not json");
    };

    let mut settings = state.settings.write().await;
    let cert = &mut settings.certificate;

    if let Some(hostname) = requested.get("hostname").and_then(Value::as_str) {
        cert.hostname = hostname.trim().to_lowercase();
    }
    if let Some(email) = requested.get("email").and_then(Value::as_str) {
        cert.email = email.trim().to_string();
    }
    if let Some(provider) = requested.get("dnsProvider").and_then(Value::as_str) {
        cert.dns_provider = provider.trim().to_lowercase();
    }
    if let Some(staging) = requested.get("staging").and_then(Value::as_bool) {
        cert.staging = staging;
    }
    // An absent or empty token leaves the stored one alone, so the page can be
    // saved again without having to retype a credential it cannot read.
    if let Some(token) = requested.get("dnsToken").and_then(Value::as_str) {
        if !token.trim().is_empty() {
            cert.dns_token = token.trim().to_string();
        }
    }

    let hostname = cert.hostname.clone();
    settings.save(&state.cfg.state_file);
    drop(settings);

    // The name has to resolve on the access point, where there is no public
    // DNS to fall back on. Takes effect when the access point next starts,
    // since that is when NetworkManager spawns the dnsmasq that reads it.
    match crate::acme::publish_hostname(&hostname, &state.cfg.wireless.ip) {
        Ok(true) => log::info!("the access point will answer for {hostname} after it restarts"),
        Ok(false) => {}
        Err(e) => log::warn!("{e}"),
    }

    log::info!("certificate settings saved for {hostname:?}");
    (StatusCode::OK, "saved")
}

/// Ask Let's Encrypt for a certificate, now.
///
/// Deliberately synchronous from the browser's point of view: issuance takes
/// the better part of a minute, almost all of it waiting for DNS, and a
/// settings page that reports the outcome is far more useful than one that
/// reports that something has been started.
async fn issue_certificate(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    let certificate = state.settings.read().await.certificate.clone();

    if let Err(problem) = certificate.complete() {
        return (StatusCode::BAD_REQUEST, problem);
    }

    let dir = state.cfg.tls.dir.clone();
    // Where acme.sh should knock after every future renewal. Taken from the
    // configured http address rather than assumed, and aimed at the loopback
    // because the renewal runs on this machine.
    let reload_url = format!(
        "http://127.0.0.1:{}/api/certificate/reload",
        state.cfg.listen.port()
    );
    log::info!(
        "requesting a {} certificate for {}",
        if certificate.staging {
            "staging"
        } else {
            "live"
        },
        certificate.hostname,
    );

    match crate::acme::issue(&certificate, &dir, &reload_url).await {
        Ok(_) => {
            // Tells the listener to pick it up. Starting or reloading TLS is
            // not this handler's job - it is still answering over http, quite
            // possibly on the connection that asked.
            state.cert_updated.send_modify(|n| *n += 1);
            log::info!("certificate issued for {}", certificate.hostname);
            (
                StatusCode::OK,
                format!(
                    "issued for {}; https is live on this address",
                    certificate.hostname
                ),
            )
        }
        Err(e) => {
            log::error!("certificate issuance failed: {e}");
            (StatusCode::BAD_GATEWAY, e)
        }
    }
}

/// Re-read the certificate from disk.
///
/// This is what acme.sh is told to call when it renews, instead of restarting
/// the service: the listener swaps the keys without dropping connections, so a
/// renewal cannot interrupt a phone session. It takes no arguments and reveals
/// nothing - the worst a caller can do is make the bridge read two files it
/// already trusts.
async fn reload_certificate(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    state.cert_updated.send_modify(|n| *n += 1);
    log::info!("asked to reload the certificate");
    (StatusCode::OK, "reloading")
}

async fn device_info(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    let connected = *state.phone_connected.borrow();

    axum::Json(json!({
        "device_model": device_model(),
        "cpu_temperature": cpu_temperature().unwrap_or(0),
        "serial_number": serial_number().unwrap_or_else(|| "unknown".to_string()),
        // Repurposed: the frontend labels this "Connected"/"Not connected",
        // which is exactly what we want to show for the phone session.
        "is_carplay_detected": if connected { 1 } else { 0 },
        "is_modem_detected": 0,
        "release_type": "tesbridge",
        // The frontend compares this against the latest GitHub release to
        // decide whether to offer an update, so it comes from the crate
        // version rather than being repeated in the JavaScript.
        "app_version": env!("CARGO_PKG_VERSION"),
    }))
}

async fn health() -> impl IntoResponse {
    StatusCode::OK
}

/// Tesla Android's over-the-air updater is not part of this bridge.
async fn open_updater() -> impl IntoResponse {
    (StatusCode::NOT_IMPLEMENTED, "tesbridge has no updater")
}

async fn browser_audio_state(
    State(state): State<Arc<AppState>>,
    body: String,
) -> impl IntoResponse {
    let enabled = matches!(body.trim(), "1" | "true");
    let mut settings = state.settings.write().await;
    settings.audio_enabled = enabled;
    settings.save(&state.cfg.state_file);
    drop(settings);
    if !enabled {
        state.mixer.clear().await;
    }
    log::info!(
        "browser audio {}",
        if enabled { "enabled" } else { "disabled" }
    );
    StatusCode::OK
}

/// Volume arrives as a whole percentage from the settings slider.
///
/// Nothing is applied here: the browser owns playback gain, and this value is
/// only stored so it survives a reload via `/api/configuration`.
async fn browser_audio_volume(
    State(state): State<Arc<AppState>>,
    body: String,
) -> impl IntoResponse {
    match body.trim().parse::<i64>() {
        Ok(percent) => {
            let mut settings = state.settings.write().await;
            settings.audio_volume = percent.clamp(0, 100) as u8;
            settings.save(&state.cfg.state_file);
            StatusCode::OK
        }
        Err(_) => StatusCode::BAD_REQUEST,
    }
}

async fn gps_state(State(state): State<Arc<AppState>>, body: String) -> impl IntoResponse {
    let enabled = matches!(body.trim(), "1" | "true");
    let mut settings = state.settings.write().await;
    settings.gps_enabled = enabled;
    settings.save(&state.cfg.state_file);
    drop(settings);
    log::info!(
        "gps forwarding {}",
        if enabled { "enabled" } else { "disabled" }
    );
    StatusCode::OK
}

async fn ignored(body: String) -> impl IntoResponse {
    log::debug!("ignoring unsupported setting: {}", body.trim());
    StatusCode::OK
}

/// Model string for the device info page.
///
/// The frontend only knows `rpi4` and `cm4`; the vendored copy adds `rpi5`.
fn device_model() -> String {
    let model = std::fs::read_to_string("/proc/device-tree/model").unwrap_or_default();
    let model = model.trim_end_matches('\0');

    if model.contains("Raspberry Pi 5") {
        "rpi5".to_string()
    } else if model.contains("Compute Module 4") {
        "cm4".to_string()
    } else if model.contains("Raspberry Pi 4") {
        "rpi4".to_string()
    } else if model.is_empty() {
        "unknown".to_string()
    } else {
        model.to_string()
    }
}

/// CPU temperature in whole degrees celsius.
fn cpu_temperature() -> Option<i64> {
    let raw = std::fs::read_to_string("/sys/class/thermal/thermal_zone0/temp").ok()?;
    let millidegrees: i64 = raw.trim().parse().ok()?;
    Some(millidegrees / 1000)
}

fn serial_number() -> Option<String> {
    let cpuinfo = std::fs::read_to_string("/proc/cpuinfo").ok()?;
    cpuinfo
        .lines()
        .find_map(|line| line.strip_prefix("Serial"))
        .and_then(|rest| rest.split(':').nth(1))
        .map(|serial| serial.trim().to_string())
}
