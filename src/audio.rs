//! The audio pipeline: mixed PCM blocks in, fragmented MP4 segments out.

use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;

use crate::flac::FlacEncoder;
use crate::fmp4;
use crate::mixer::BLOCK_FRAMES;
use crate::state::AppState;

/// How often the mixer is checked for ready blocks. Blocks are ~21 ms, so this
/// adds little latency while keeping the loop cheap when there is no audio.
const POLL_INTERVAL: Duration = Duration::from_millis(10);

/// Encode and publish audio for the life of the process.
pub async fn run(state: Arc<AppState>, mut encoder: FlacEncoder) {
    let mut sequence: u32 = 1;
    let mut decode_time: u64 = 0;

    let mut ticker = tokio::time::interval(POLL_INTERVAL);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

    loop {
        ticker.tick().await;

        let listening = state.audio_tx.receiver_count() > 0;
        let mut frames: Vec<Bytes> = Vec::new();

        // Drain everything the phone has delivered since the last tick. With
        // nobody listening the blocks are still drained, just not encoded, so
        // audio does not pile up waiting for a browser that may never arrive.
        while let Some(block) = state.mixer.take_block().await {
            if !listening {
                continue;
            }
            match encoder.encode(&block) {
                Ok(frame) => frames.push(frame),
                Err(e) => log::error!("dropping audio block: {e}"),
            }
        }

        if frames.is_empty() {
            continue;
        }

        // One segment per tick rather than per block: fewer WebSocket messages
        // for the same audio, and the durations still come out right.
        let samples = frames.len() as u64 * BLOCK_FRAMES as u64;
        let segment = fmp4::media_segment(sequence, decode_time, &frames);
        sequence = sequence.wrapping_add(1);
        decode_time = decode_time.wrapping_add(samples);

        let _ = state.audio_tx.send(segment);
    }
}
