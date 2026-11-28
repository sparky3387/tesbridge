//! tesbridge - serves an Android Auto head unit session to the Tesla Android
//! web frontend.
//!
//! The phone connects over wireless Android Auto (Bluetooth handshake, then
//! Wi-Fi) or USB, and the browser connects over HTTP and WebSockets. In
//! between, h264 video is passed through untouched, audio is mixed and
//! re-encoded as FLAC in fragmented MP4, and touch and GPS travel the other
//! way as protocol messages.

mod acme;
mod annexb;
mod audio;
mod bridge;
mod clock;
mod config;
mod flac;
mod fmp4;
mod gps;
mod http;
mod mixer;
mod night;
mod settings;
mod sockets;
mod state;
mod touch;

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;

use android_auto::{AndroidAutoConfiguration, AndroidAutoMainTrait, HeadUnitInfo};
use bluetooth_rust::{BluetoothAdapterTrait, MessageToBluetoothHost};
use clap::Parser;

use crate::config::Config;
use crate::flac::FlacEncoder;
use crate::settings::Settings;
use crate::state::{AppState, DisplayState};

#[derive(Parser)]
#[command(
    name = "tesbridge",
    version,
    about = "Android Auto head unit for the Tesla Android web frontend"
)]
struct Args {
    /// Path to the TOML configuration file.
    #[arg(short, long, default_value = "tesbridge.toml")]
    config: PathBuf,

    /// Override the configured listen address.
    #[arg(long)]
    listen: Option<SocketAddr>,

    /// Override the configured web root.
    #[arg(long)]
    web_root: Option<PathBuf>,

    /// Log level: error, warn, info, debug or trace.
    #[arg(long, default_value = "info")]
    log_level: String,
}

/// Say so when the overlay filesystem is on and the settings are not on a
/// filesystem of their own.
///
/// The overlay is how a Pi in a car survives losing power mid-write: nothing
/// reaches the card, so nothing on it can be half written. It also means
/// every write is thrown away at the next boot - so a certificate renewed
/// overnight, and every setting the pages changed, would quietly be gone in
/// the morning. `pi/setup-overlay.sh` is what arranges the exception.
fn warn_if_writes_are_discarded(cfg: &Config) {
    use std::os::unix::fs::MetadataExt;

    let overlay = std::fs::read_to_string("/proc/cmdline")
        .map(|line| line.contains("overlayroot=tmpfs"))
        .unwrap_or(false);
    if !overlay {
        return;
    }

    let directory = match cfg.state_file.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.to_path_buf(),
        _ => std::path::PathBuf::from("."),
    };

    let same_filesystem = match (std::fs::metadata(&directory), std::fs::metadata("/")) {
        (Ok(theirs), Ok(root)) => theirs.dev() == root.dev(),
        _ => return,
    };

    if same_filesystem {
        log::error!(
            "the root filesystem is an overlay and {} is on it, so settings and certificates will be lost at the next boot; see pi/setup-overlay.sh",
            cfg.state_file.display()
        );
    }
}

#[tokio::main]
async fn main() -> Result<(), String> {
    let args = Args::parse();

    // The patched rustls-webpki logs certificate parsing at error level, seven
    // lines every time it inspects one - which is every TLS handshake, both
    // the phone's and the browser's. Left alone it is most of the journal and
    // it buries anything that matters. Only a default: naming webpki in
    // --log-level overrides this.
    let mut filters = args.log_level.clone();
    if !filters.contains("webpki") {
        filters.push_str(",webpki=off");
    }

    env_logger::Builder::new()
        .parse_filters(&filters)
        .format_timestamp_millis()
        .init();

    let mut cfg = if args.config.exists() {
        Config::load(&args.config)?
    } else {
        log::warn!(
            "{} not found, using defaults; wireless Android Auto will not work until the access point details are configured",
            args.config.display()
        );
        Config::default()
    };

    if let Some(listen) = args.listen {
        cfg.listen = listen;
    }
    if let Some(web_root) = args.web_root {
        cfg.web_root = web_root;
    }

    if !cfg.web_root.join("index.html").is_file() {
        return Err(format!(
            "no index.html under {}; point --web-root at the vendored frontend",
            cfg.web_root.display()
        ));
    }

    // Installs the TLS provider the Android Auto handshake needs, and must
    // happen before anything touches rustls.
    let setup = android_auto::setup();

    let cfg = Arc::new(cfg);

    // Built up front so the audio init segment, which describes the stream and
    // never changes, exists before any browser can ask for it.
    let encoder = FlacEncoder::new()?;
    let streaminfo = encoder.streaminfo_bytes()?;
    let audio_init = fmp4::init_segment(&streaminfo);

    warn_if_writes_are_discarded(&cfg);

    // The settings pages write here, so the file is the source of truth for
    // anything they can change; the TOML only supplies the defaults.
    let settings = Settings::load(&cfg.state_file, &cfg);
    let state = AppState::new(cfg.clone(), settings.clone(), audio_init);

    let display = DisplayState::from_settings(&settings);
    log::info!(
        "serving a {}x{} h264 display at {} dpi, {} Hz",
        display.width,
        display.height,
        display.density,
        display.refresh_rate,
    );

    tokio::spawn(audio::run(state.clone(), encoder));

    // Dusk arrives without anyone touching anything, so the answer is worked
    // out again every minute. A parked car reports no new position for hours,
    // and the sun sets regardless.
    tokio::spawn({
        let state = state.clone();
        async move {
            let mut sweep = tokio::time::interval(std::time::Duration::from_secs(60));
            loop {
                sweep.tick().await;
                state.publish_night(false).await;
            }
        }
    });

    let app = http::router(state.clone());

    let listener = tokio::net::TcpListener::bind(cfg.listen)
        .await
        .map_err(|e| format!("cannot bind {}: {e}", cfg.listen))?;
    log::info!("frontend available on http://{}/", cfg.listen);

    tokio::spawn({
        let app = app.clone();
        async move {
            if let Err(e) = axum::serve(listener, app).await {
                log::error!("web server stopped: {e}");
            }
        }
    });

    tokio::spawn(serve_https(cfg.clone(), state.clone(), app));

    let bluetooth = if cfg.wireless.enabled {
        match open_bluetooth().await {
            Some(bluetooth) => {
                log::info!(
                    "wireless Android Auto ready: adapter {}, access point {} on {}:{}",
                    bluetooth.1,
                    cfg.wireless.ssid,
                    cfg.wireless.ip,
                    cfg.wireless.port,
                );
                Some(bluetooth)
            }
            None => {
                log::error!("no usable bluetooth adapter; wireless Android Auto is unavailable");
                None
            }
        }
    } else {
        None
    };

    let mut restart = state.restart_session.subscribe();

    // One pass of `run` serves one phone session. Settings that the protocol
    // only reads during service discovery are snapshotted here, so changing one
    // takes effect on the session after next rather than never.
    loop {
        // Marked seen before the settings are read, so a change that lands
        // while this session is being built still triggers another restart
        // rather than being swallowed.
        restart.mark_unchanged();

        let settings = state.settings.read().await.clone();
        let bridge = bridge::Bridge::new(&cfg, &settings, state.clone(), bluetooth.clone());

        let aa_config = AndroidAutoConfiguration {
            unit: HeadUnitInfo {
                name: cfg.head_unit.name.clone(),
                car_model: cfg.head_unit.car_model.clone(),
                car_year: cfg.head_unit.car_year.clone(),
                car_serial: cfg.head_unit.car_serial.clone(),
                driver_position: settings.driver_position_enum(),
                head_manufacturer: cfg.head_unit.manufacturer.clone(),
                head_model: cfg.head_unit.model.clone(),
                sw_build: cfg.head_unit.sw_build.clone(),
                sw_version: cfg.head_unit.sw_version.clone(),
                native_media: cfg.head_unit.native_media,
            },
            custom_certificate: None,
        };

        log::debug!(
            "session starting: {} at {} dpi, {} Hz, driver {}, {} theme, \
             head unit draws {}",
            settings.resolution,
            settings.dpi,
            settings.fps,
            settings.driver_position,
            settings.theme,
            if settings.head_unit_ui_elements.is_empty() {
                "nothing".to_string()
            } else {
                settings.head_unit_ui_elements.join(", ")
            },
        );

        let mut tasks = tokio::task::JoinSet::new();
        let session = Box::new(bridge.clone());

        tokio::select! {
            result = session.run(aa_config, &mut tasks, &setup) => {
                if let Err(e) = result {
                    log::error!("android auto session failed: {e}");
                }
            }
            _ = restart.changed() => {
                log::info!("dropping the session so the new settings take effect");
            }
        }

        // Shut the session's tasks down rather than joining them: several run
        // forever by design and would otherwise block the next connection.
        tasks.shutdown().await;

        log::info!("waiting for the next phone");
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
    }
}

/// Serve https for as long as there is a certificate to serve it with.
///
/// Plain http is always up, because that is where a certificate gets
/// configured in the first place and a head unit with no certificate yet still
/// has to be usable. This waits for one to appear instead, which means the
/// settings page can turn https on without the bridge being restarted, and a
/// renewal three months later swaps the certificate under a running listener.
async fn serve_https(cfg: Arc<Config>, state: Arc<AppState>, app: axum::Router) {
    let mut updated = state.cert_updated.subscribe();
    let mut serving: Option<axum_server::tls_rustls::RustlsConfig> = None;

    if cfg.tls.pair().is_none() {
        log::warn!(
            "no certificate, so the browser will refuse to share its location and the \
             phone will have no gps; set one up on the settings page"
        );
    }

    loop {
        if let Some((cert, key)) = cfg.tls.pair() {
            match &serving {
                // Already listening, so this is a renewal: swap the keys under
                // the running listener, which existing connections survive.
                Some(tls) => match tls.reload_from_pem_file(&cert, &key).await {
                    Ok(()) => log::info!("reloaded the certificate from {}", cert.display()),
                    Err(e) => log::error!("cannot reload {}: {e}", cert.display()),
                },
                None => {
                    match axum_server::tls_rustls::RustlsConfig::from_pem_file(&cert, &key).await {
                        Ok(tls) => {
                            log::info!("frontend available on https://{}/", cfg.tls.listen);
                            serving = Some(tls.clone());
                            let listen = cfg.tls.listen;
                            let app = app.clone();
                            tokio::spawn(async move {
                                if let Err(e) = axum_server::bind_rustls(listen, tls)
                                    .serve(app.into_make_service())
                                    .await
                                {
                                    log::error!("https server stopped: {e}");
                                }
                            });
                        }
                        Err(e) => log::error!(
                            "cannot load the certificate {} and key {}: {e}",
                            cert.display(),
                            key.display()
                        ),
                    }
                }
            }
        }

        if updated.changed().await.is_err() {
            return;
        }
    }
}

/// Open the Bluetooth adapter, make it discoverable, and return it with its
/// address.
///
/// Pairing requests are accepted automatically, which is how a head unit
/// behaves: there is no keyboard to type a passkey on. The passkey is logged so
/// it can be compared against the phone's screen.
async fn open_bluetooth() -> Option<(Arc<bluetooth_rust::BluetoothAdapter>, String)> {
    let (host_tx, mut host_rx) = tokio::sync::mpsc::channel(5);

    let mut builder = bluetooth_rust::BluetoothAdapterBuilder::new();
    builder.with_sender(host_tx);
    let adapter = match builder.async_build().await {
        Ok(adapter) => Arc::new(adapter),
        Err(e) => {
            log::error!("cannot open bluetooth adapter: {e:?}");
            return None;
        }
    };

    let async_adapter = adapter.supports_async()?;
    if let Err(e) = async_adapter.set_discoverable(true).await {
        log::error!("cannot make bluetooth discoverable: {e:?}");
        return None;
    }

    tokio::spawn(async move {
        while let Some(message) = host_rx.recv().await {
            match message {
                MessageToBluetoothHost::DisplayPasskey(passkey, reply) => {
                    log::info!("bluetooth passkey is {passkey}");
                    let _ = reply.send(bluetooth_rust::ResponseToPasskey::Yes).await;
                }
                MessageToBluetoothHost::ConfirmPasskey(passkey, reply) => {
                    log::info!("confirming bluetooth passkey {passkey}");
                    let _ = reply.send(bluetooth_rust::ResponseToPasskey::Yes).await;
                }
                MessageToBluetoothHost::CancelDisplayPasskey => {
                    log::debug!("bluetooth passkey display cancelled");
                }
            }
        }
    });

    let address =
        adapter
            .supports_async()?
            .addresses()
            .await
            .first()
            .map(|address| match address {
                bluetooth_rust::BluetoothAdapterAddress::String(s) => s.to_owned(),
                bluetooth_rust::BluetoothAdapterAddress::Byte(b) => format!(
                    "{:02X}:{:02X}:{:02X}:{:02X}:{:02X}:{:02X}",
                    b[0], b[1], b[2], b[3], b[4], b[5]
                ),
            })?;

    Some((adapter, address))
}
