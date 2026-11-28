//! The four WebSocket endpoints the frontend expects.
//!
//! `/sockets/display` and `/sockets/audio` push media out; `/sockets/touchscreen`
//! and `/sockets/gps` take input in.

use std::sync::Arc;

use android_auto::AndroidAutoMessage;
use axum::extract::ws::{Message, WebSocket};
use axum::extract::{State, WebSocketUpgrade};
use axum::response::Response;
use futures_util::{SinkExt, StreamExt};
use tokio::sync::broadcast::error::RecvError;

use crate::gps::LocationUpdate;
use crate::state::AppState;
use crate::touch::TouchTranslator;

/// Upgrade handler for the h264 video stream.
pub async fn display(State(state): State<Arc<AppState>>, ws: WebSocketUpgrade) -> Response {
    ws.on_upgrade(move |socket| display_stream(state, socket))
}

/// Upgrade handler for the fragmented MP4 audio stream.
pub async fn audio(State(state): State<Arc<AppState>>, ws: WebSocketUpgrade) -> Response {
    ws.on_upgrade(move |socket| audio_stream(state, socket))
}

/// Upgrade handler for touch input.
pub async fn touchscreen(State(state): State<Arc<AppState>>, ws: WebSocketUpgrade) -> Response {
    ws.on_upgrade(move |socket| touch_stream(state, socket))
}

/// Upgrade handler for browser geolocation.
pub async fn gps(State(state): State<Arc<AppState>>, ws: WebSocketUpgrade) -> Response {
    ws.on_upgrade(move |socket| gps_stream(state, socket))
}

/// Drain and discard whatever a push-only socket sends us.
///
/// Nothing is expected on these sockets, but the stream still has to be polled
/// for close frames to be noticed and pings to be answered.
/// Read and discard whatever the browser sends, and say when it stops.
///
/// The two halves of a split socket are watched by different tasks, and the
/// writing half only discovers that the browser has gone when it next tries
/// to send. With no phone connected there is nothing to send, so it never
/// finds out: the task waits on the broadcast forever and the socket sits in
/// CLOSE-WAIT holding a descriptor. A page opened and closed a thousand times
/// is a thousand descriptors, and at that point the process stops accepting
/// anything at all - including the phone.
fn spawn_drain(
    mut receiver: futures_util::stream::SplitStream<WebSocket>,
) -> tokio::sync::oneshot::Receiver<()> {
    let (gone, closed) = tokio::sync::oneshot::channel();
    tokio::spawn(async move {
        while receiver.next().await.is_some() {}
        let _ = gone.send(());
    });
    closed
}

async fn display_stream(state: Arc<AppState>, socket: WebSocket) {
    // Counted as a viewer for as long as this task lives, which is what
    // releases the phone's video setup.
    let _viewer = state.video.add_viewer();

    let mut frames = state.video.subscribe();
    let (mut sender, receiver) = socket.split();
    let mut closed = spawn_drain(receiver);

    // Parameter sets and the last keyframe first, so the decoder can configure
    // itself and paint something before the next keyframe arrives.
    match state.video.primer_bytes().await {
        Some(primer) => {
            if sender.send(Message::Binary(primer)).await.is_err() {
                return;
            }
        }
        // Nothing cached yet, which is the case for the first browser of a
        // session: the primer is cleared when a session starts, and until the
        // phone sends an IDR there is nothing to prime with. Asking for one
        // beats waiting for it.
        None => state.request_keyframe().await,
    }

    loop {
        let received = tokio::select! {
            _ = &mut closed => break,
            received = frames.recv() => received,
        };

        match received {
            Ok(frame) => {
                if sender.send(Message::Binary(frame)).await.is_err() {
                    break;
                }
            }
            Err(RecvError::Lagged(skipped)) => {
                // The browser fell behind and lost frames, so its decoder needs
                // a keyframe again before anything will decode.
                log::warn!("display socket lagged, dropped {skipped} access units");
                match state.video.primer_bytes().await {
                    Some(primer) => {
                        if sender.send(Message::Binary(primer)).await.is_err() {
                            break;
                        }
                    }
                    None => state.request_keyframe().await,
                }
            }
            Err(RecvError::Closed) => break,
        }
    }

    log::debug!("display socket closed");
}

async fn audio_stream(state: Arc<AppState>, socket: WebSocket) {
    // Subscribe before sending the init segment so no media segment slips
    // through the gap between the two.
    let mut segments = state.audio_tx.subscribe();
    let (mut sender, receiver) = socket.split();
    let mut closed = spawn_drain(receiver);

    if sender
        .send(Message::Binary(state.audio_init.clone()))
        .await
        .is_err()
    {
        return;
    }

    loop {
        let received = tokio::select! {
            _ = &mut closed => break,
            received = segments.recv() => received,
        };

        match received {
            Ok(segment) => {
                if sender.send(Message::Binary(segment)).await.is_err() {
                    break;
                }
            }
            Err(RecvError::Lagged(skipped)) => {
                // Each segment is independently decodable, so a gap just sounds
                // like a dropout; there is nothing to resend.
                log::warn!("audio socket lagged, dropped {skipped} segments");
            }
            Err(RecvError::Closed) => break,
        }
    }

    log::debug!("audio socket closed");
}

async fn touch_stream(state: Arc<AppState>, mut socket: WebSocket) {
    let display = *state.display.read().await;
    let mut translator = TouchTranslator::new(display.width, display.height);

    while let Some(Ok(message)) = socket.recv().await {
        let payload = match message {
            Message::Text(text) => text.as_str().to_string(),
            Message::Binary(bytes) => match std::str::from_utf8(&bytes) {
                Ok(text) => text.to_string(),
                Err(_) => {
                    log::debug!("ignoring non-utf8 touch payload");
                    continue;
                }
            },
            Message::Close(_) => break,
            _ => continue,
        };

        for event in translator.feed(&payload) {
            state.send_to_phone(AndroidAutoMessage::Input(event)).await;
        }
    }

    // A browser that goes away mid-gesture would otherwise leave the phone
    // believing a finger is still on the screen.
    for event in translator.reset() {
        state.send_to_phone(AndroidAutoMessage::Input(event)).await;
    }

    log::debug!("touchscreen socket closed");
}

async fn gps_stream(state: Arc<AppState>, mut socket: WebSocket) {
    while let Some(Ok(message)) = socket.recv().await {
        let Message::Text(text) = message else {
            continue;
        };

        if !state.settings.read().await.gps_enabled {
            continue;
        }

        match serde_json::from_str::<LocationUpdate>(text.as_str()) {
            Ok(update) => {
                // The car's clock, arriving for free with every fix. On a Pi
                // with no battery on its real time clock it is the only
                // source there is.
                if let Some(taken_at) = update.taken_at() {
                    crate::clock::accept(taken_at);
                }
                if let Some((latitude, longitude)) = update.position() {
                    state.record_fix(latitude, longitude).await;
                    // Cheap, and it means driving into the evening flips the
                    // theme without waiting for the next sweep of the clock.
                    state.publish_night(false).await;
                }
                if let Some(event) = update.to_sensor_event() {
                    state.send_to_phone(AndroidAutoMessage::Sensor(event)).await;
                }
            }
            Err(e) => log::debug!("ignoring malformed location update: {e}"),
        }
    }

    log::debug!("gps socket closed");
}
