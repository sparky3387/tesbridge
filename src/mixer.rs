//! Mixes Android Auto's three audio streams into one PCM block stream.
//!
//! Android Auto delivers media as 48 kHz stereo and the system and speech
//! channels as 16 kHz mono, each starting and stopping independently. They are
//! resampled to a single 48 kHz stereo stream here, cut into blocks of exactly
//! one FLAC block size, which is what the encoder downstream wants.
//!
//! Mixing is driven by arriving audio rather than by the clock: a block is
//! produced once a channel has enough samples for one. Pulling on a fixed
//! cadence would drift against the phone's own 48 kHz clock and inject a gap
//! of silence every time the two disagreed.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use android_auto::AudioChannelType;
use tokio::sync::Mutex;

use crate::config::AudioConfig;
use crate::state::{AUDIO_CHANNELS, AUDIO_SAMPLE_RATE};

/// Samples per channel in one FLAC block, and so in one mixed block.
///
/// 1024 is ~21 ms at 48 kHz: short enough to keep the end-to-end latency low,
/// and one of the block sizes FLAC can encode in a single header nibble.
pub const BLOCK_FRAMES: usize = 1024;

/// Interleaved samples in one mixed block.
pub const BLOCK_SAMPLES: usize = BLOCK_FRAMES * AUDIO_CHANNELS as usize;

/// How long a partial block waits for more audio before being flushed with
/// padding. Without this the tail of a short navigation prompt would sit in the
/// buffer until the next one arrived.
const FLUSH_AFTER: Duration = Duration::from_millis(100);

/// Rate and layout of audio as Android Auto delivers it for a given channel.
fn source_format(t: &AudioChannelType) -> (u32, u16) {
    match t {
        AudioChannelType::Media => (48_000, 2),
        AudioChannelType::System | AudioChannelType::Speech => (16_000, 1),
    }
}

/// Per-channel buffer of 48 kHz stereo samples, ready to mix.
#[derive(Default)]
struct Track {
    samples: VecDeque<i16>,
    /// Last source sample, so resampling stays continuous across packets.
    tail: i16,
}

impl Track {
    /// Append `pcm` (signed 16 bit little endian) converted to 48 kHz stereo.
    fn push(&mut self, pcm: &[u8], src_rate: u32, src_channels: u16, max_samples: usize) {
        let mono_to_stereo = src_channels == 1;
        let upsample = (AUDIO_SAMPLE_RATE / src_rate) as usize;

        // as_chunks over chunks_exact: the fixed-size array skips the per
        // chunk bounds check, and any trailing odd byte is simply ignored.
        for chunk in pcm.as_chunks::<2>().0 {
            let sample = i16::from_le_bytes(*chunk);

            if upsample <= 1 {
                self.push_frame(sample, mono_to_stereo);
            } else {
                // Linear interpolation from the previous source sample, which
                // beats sample-and-hold for the 16 kHz voice channels.
                let prev = self.tail as i32;
                let delta = sample as i32 - prev;
                for step in 1..=upsample {
                    let interpolated = prev + delta * step as i32 / upsample as i32;
                    self.push_frame(interpolated as i16, mono_to_stereo);
                }
            }

            self.tail = sample;
        }

        // Bound latency: if the pipeline fell behind, throw away the oldest
        // audio rather than play further and further behind.
        while self.samples.len() > max_samples {
            self.samples.pop_front();
        }
    }

    fn push_frame(&mut self, sample: i16, duplicate: bool) {
        self.samples.push_back(sample);
        if duplicate {
            self.samples.push_back(sample);
        }
    }

    /// Remove one block's worth of samples, zero padded if short. Returns
    /// `false` when the track was empty and contributed nothing.
    fn take_block(&mut self, out: &mut Vec<i32>) -> bool {
        if self.samples.is_empty() {
            return false;
        }
        out.clear();
        out.reserve(BLOCK_SAMPLES);
        for _ in 0..BLOCK_SAMPLES {
            out.push(self.samples.pop_front().unwrap_or(0) as i32);
        }
        true
    }

    fn clear(&mut self) {
        self.samples.clear();
        self.tail = 0;
    }
}

/// The three Android Auto audio channels, mixed down.
pub struct Mixer {
    cfg: AudioConfig,
    tracks: Mutex<Tracks>,
}

struct Tracks {
    media: Track,
    system: Track,
    speech: Track,
    last_push: Instant,
}

impl Default for Tracks {
    fn default() -> Self {
        Self {
            media: Track::default(),
            system: Track::default(),
            speech: Track::default(),
            last_push: Instant::now(),
        }
    }
}

impl Mixer {
    /// Create an idle mixer.
    pub fn new(cfg: AudioConfig) -> Self {
        Self {
            cfg,
            tracks: Mutex::new(Tracks::default()),
        }
    }

    /// Maximum buffered samples per channel, from the configured latency bound.
    fn max_samples(&self) -> usize {
        (AUDIO_SAMPLE_RATE / 1000 * self.cfg.max_buffer_ms) as usize * AUDIO_CHANNELS as usize
    }

    /// Accept a PCM packet from the phone.
    pub async fn push(&self, t: &AudioChannelType, pcm: &[u8]) {
        let (rate, channels) = source_format(t);
        let max = self.max_samples();
        let mut tracks = self.tracks.lock().await;
        tracks.last_push = Instant::now();
        let track = match t {
            AudioChannelType::Media => &mut tracks.media,
            AudioChannelType::System => &mut tracks.system,
            AudioChannelType::Speech => &mut tracks.speech,
        };
        track.push(pcm, rate, channels, max);
    }

    /// Drop all buffered audio, e.g. when the phone disconnects.
    pub async fn clear(&self) {
        let mut tracks = self.tracks.lock().await;
        tracks.media.clear();
        tracks.system.clear();
        tracks.speech.clear();
    }

    /// Mix one block if enough audio has arrived, otherwise `None`.
    ///
    /// Call repeatedly until it returns `None` to drain a burst.
    pub async fn take_block(&self) -> Option<Vec<i16>> {
        let mut tracks = self.tracks.lock().await;

        let buffered = tracks
            .media
            .samples
            .len()
            .max(tracks.system.samples.len())
            .max(tracks.speech.samples.len());

        if buffered == 0 {
            return None;
        }
        if buffered < BLOCK_SAMPLES && tracks.last_push.elapsed() < FLUSH_AFTER {
            return None;
        }

        let mut media = Vec::new();
        let mut system = Vec::new();
        let mut speech = Vec::new();

        let has_media = tracks.media.take_block(&mut media);
        let has_system = tracks.system.take_block(&mut system);
        let has_speech = tracks.speech.take_block(&mut speech);
        drop(tracks);

        // Duck music under navigation prompts and system sounds, the way a
        // factory head unit does.
        let media_gain = if has_system || has_speech {
            self.cfg.duck_gain.clamp(0.0, 1.0)
        } else {
            1.0
        };

        let mut out = Vec::with_capacity(BLOCK_SAMPLES);
        for i in 0..BLOCK_SAMPLES {
            let mut acc = 0i32;
            if has_media {
                acc += (media[i] as f32 * media_gain) as i32;
            }
            if has_system {
                acc += system[i];
            }
            if has_speech {
                acc += speech[i];
            }
            out.push(acc.clamp(i16::MIN as i32, i16::MAX as i32) as i16);
        }

        Some(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pcm(samples: &[i16]) -> Vec<u8> {
        samples.iter().flat_map(|s| s.to_le_bytes()).collect()
    }

    #[test]
    fn media_passes_through_unchanged() {
        let mut track = Track::default();
        track.push(&pcm(&[100, -100, 200, -200]), 48_000, 2, 10_000);
        assert_eq!(track.samples, VecDeque::from(vec![100, -100, 200, -200]));
    }

    #[test]
    fn mono_16k_becomes_stereo_48k() {
        let mut track = Track::default();
        track.push(&pcm(&[300]), 16_000, 1, 10_000);
        // One source sample becomes three stereo frames, interpolated from the
        // starting tail of zero: 100, 200, 300.
        assert_eq!(
            track.samples,
            VecDeque::from(vec![100, 100, 200, 200, 300, 300])
        );
    }

    #[test]
    fn resampling_is_continuous_across_packets() {
        let mut track = Track::default();
        track.push(&pcm(&[300]), 16_000, 1, 10_000);
        track.samples.clear();
        track.push(&pcm(&[600]), 16_000, 1, 10_000);
        // Second packet interpolates from 300, not from zero.
        assert_eq!(
            track.samples,
            VecDeque::from(vec![400, 400, 500, 500, 600, 600])
        );
    }

    #[test]
    fn buffer_is_bounded() {
        let mut track = Track::default();
        let big: Vec<i16> = (0..1000).collect();
        track.push(&pcm(&big), 48_000, 2, 100);
        assert_eq!(track.samples.len(), 100);
        // The newest audio survives, the oldest is discarded.
        assert_eq!(*track.samples.back().unwrap(), 999);
    }

    #[tokio::test]
    async fn silence_produces_no_block() {
        let mixer = Mixer::new(AudioConfig::default());
        assert!(mixer.take_block().await.is_none());
    }

    #[tokio::test]
    async fn partial_block_waits_for_more_audio() {
        let mixer = Mixer::new(AudioConfig::default());
        mixer
            .push(&AudioChannelType::Media, &pcm(&[1000; 64]))
            .await;
        assert!(mixer.take_block().await.is_none());
    }

    #[tokio::test]
    async fn full_block_is_emitted() {
        let mixer = Mixer::new(AudioConfig::default());
        mixer
            .push(&AudioChannelType::Media, &pcm(&[1000; BLOCK_SAMPLES]))
            .await;
        let block = mixer.take_block().await.expect("block");
        assert_eq!(block.len(), BLOCK_SAMPLES);
        assert!(block.iter().all(|s| *s == 1000));
        assert!(mixer.take_block().await.is_none());
    }

    #[tokio::test]
    async fn bursts_drain_block_by_block() {
        let mixer = Mixer::new(AudioConfig::default());
        mixer
            .push(&AudioChannelType::Media, &pcm(&[7; BLOCK_SAMPLES * 3]))
            .await;
        let mut blocks = 0;
        while mixer.take_block().await.is_some() {
            blocks += 1;
        }
        assert_eq!(blocks, 3);
    }

    #[tokio::test]
    async fn speech_ducks_media() {
        let cfg = AudioConfig {
            duck_gain: 0.5,
            ..AudioConfig::default()
        };
        let mixer = Mixer::new(cfg);
        mixer
            .push(&AudioChannelType::Media, &pcm(&[1000; BLOCK_SAMPLES]))
            .await;
        // Mono 16 kHz samples tripled to stereo cover a whole block.
        mixer
            .push(&AudioChannelType::Speech, &pcm(&[0; BLOCK_FRAMES / 3 + 1]))
            .await;
        let block = mixer.take_block().await.expect("block");
        assert_eq!(block[0], 500);
    }
}
