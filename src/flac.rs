//! FLAC encoding of mixed PCM blocks.
//!
//! The frontend plays audio through MediaSource with
//! `audio/mp4; codecs="flac"`, so each mixed block becomes one native FLAC
//! frame, which [`crate::fmp4`] then carries as a single MP4 sample. FLAC is
//! lossless, so nothing is given up by re-encoding the PCM the phone sent.

use bytes::Bytes;
use flacenc::bitsink::ByteSink;
use flacenc::component::{BitRepr, StreamInfo};
use flacenc::config;
use flacenc::error::{Verified, Verify};
use flacenc::source::{Fill, FrameBuf};

use crate::mixer::{BLOCK_FRAMES, BLOCK_SAMPLES};
use crate::state::{AUDIO_CHANNELS, AUDIO_SAMPLE_RATE};

/// Bit depth of the PCM Android Auto delivers.
const BITS_PER_SAMPLE: usize = 16;

/// Length of a METADATA_BLOCK_STREAMINFO payload, which the MP4 `dfLa` box
/// carries verbatim.
pub const STREAMINFO_LEN: usize = 34;

/// Fixed block size FLAC encoder for a live stream.
pub struct FlacEncoder {
    config: Verified<config::Encoder>,
    stream_info: StreamInfo,
    frame_buf: FrameBuf,
    sink: ByteSink,
    frame_number: usize,
    scratch: Vec<i32>,
}

impl FlacEncoder {
    /// Create an encoder for the mixer's output format.
    pub fn new() -> Result<Self, String> {
        let mut stream_info = StreamInfo::new(
            AUDIO_SAMPLE_RATE as usize,
            AUDIO_CHANNELS as usize,
            BITS_PER_SAMPLE,
        )
        .map_err(|e| format!("invalid FLAC stream parameters: {e:?}"))?;

        // Every frame is exactly one block, so the bounds are equal. Total
        // sample count stays zero: the stream has no end.
        stream_info
            .set_block_sizes(BLOCK_FRAMES, BLOCK_FRAMES)
            .map_err(|e| format!("invalid FLAC block size: {e:?}"))?;
        stream_info.set_total_samples(0);

        let config = config::Encoder::default()
            .into_verified()
            .map_err(|e| format!("invalid FLAC encoder config: {e:?}"))?;

        let frame_buf = FrameBuf::with_size(AUDIO_CHANNELS as usize, BLOCK_FRAMES)
            .map_err(|e| format!("cannot allocate FLAC frame buffer: {e:?}"))?;

        Ok(Self {
            config,
            stream_info,
            frame_buf,
            sink: ByteSink::new(),
            frame_number: 0,
            scratch: Vec::with_capacity(BLOCK_SAMPLES),
        })
    }

    /// The STREAMINFO metadata block payload, for the MP4 `dfLa` box.
    ///
    /// Taken once when the init segment is built; it describes the whole stream
    /// and never changes afterwards.
    pub fn streaminfo_bytes(&self) -> Result<Vec<u8>, String> {
        let mut sink = ByteSink::new();
        self.stream_info
            .write(&mut sink)
            .map_err(|e| format!("cannot serialise STREAMINFO: {e:?}"))?;

        let bytes = sink.as_slice().to_vec();
        if bytes.len() != STREAMINFO_LEN {
            return Err(format!(
                "expected a {STREAMINFO_LEN} byte STREAMINFO, got {}",
                bytes.len()
            ));
        }
        Ok(bytes)
    }

    /// Encode one interleaved stereo block into a native FLAC frame.
    pub fn encode(&mut self, block: &[i16]) -> Result<Bytes, String> {
        if block.len() != BLOCK_SAMPLES {
            return Err(format!(
                "expected {BLOCK_SAMPLES} samples per block, got {}",
                block.len()
            ));
        }

        self.scratch.clear();
        self.scratch.extend(block.iter().map(|s| *s as i32));

        self.frame_buf
            .fill_interleaved(&self.scratch)
            .map_err(|e| format!("cannot fill FLAC frame buffer: {e:?}"))?;

        // The buffer is reused across blocks, so guard the assumption that
        // filling replaces its contents rather than appending to them.
        if self.frame_buf.filled_size() != BLOCK_FRAMES {
            return Err(format!(
                "frame buffer holds {} samples per channel, expected {BLOCK_FRAMES}",
                self.frame_buf.filled_size()
            ));
        }

        let frame = flacenc::encode_fixed_size_frame(
            &self.config,
            &self.frame_buf,
            self.frame_number,
            &self.stream_info,
        )
        .map_err(|e| format!("FLAC encode failed: {e:?}"))?;

        // Frame numbers are coded in at most 31 bits. At one block per 21 ms
        // wrapping is 47 years away, but wrap rather than start erroring.
        self.frame_number = (self.frame_number + 1) & 0x7fff_ffff;

        self.sink.clear();
        frame
            .write(&mut self.sink)
            .map_err(|e| format!("cannot serialise FLAC frame: {e:?}"))?;

        Ok(Bytes::copy_from_slice(self.sink.as_slice()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn streaminfo_is_the_expected_size_and_shape() {
        let encoder = FlacEncoder::new().expect("encoder");
        let info = encoder.streaminfo_bytes().expect("streaminfo");
        assert_eq!(info.len(), STREAMINFO_LEN);

        // min and max block size are the first two big endian u16 fields.
        assert_eq!(u16::from_be_bytes([info[0], info[1]]), BLOCK_FRAMES as u16);
        assert_eq!(u16::from_be_bytes([info[2], info[3]]), BLOCK_FRAMES as u16);
    }

    #[test]
    fn encodes_successive_blocks() {
        let mut encoder = FlacEncoder::new().expect("encoder");

        // A tone rather than silence, so the encoder has something to code.
        let block: Vec<i16> = (0..BLOCK_SAMPLES)
            .map(|i| ((i as f32 / 16.0).sin() * 8000.0) as i16)
            .collect();

        let first = encoder.encode(&block).expect("first frame");
        let second = encoder.encode(&block).expect("second frame");

        // FLAC frames start with the 14 bit sync code 0b11111111111110.
        assert_eq!(first[0], 0xff);
        assert_eq!(first[1] & 0xfc, 0xf8);
        assert!(!first.is_empty() && !second.is_empty());
        // Identical audio in consecutive frames still differs, because the
        // frame number is part of the header.
        assert_ne!(first, second);
    }

    #[test]
    fn rejects_a_wrong_sized_block() {
        let mut encoder = FlacEncoder::new().expect("encoder");
        assert!(encoder.encode(&[0i16; 32]).is_err());
    }

    #[test]
    fn silence_encodes_compactly() {
        let mut encoder = FlacEncoder::new().expect("encoder");
        let frame = encoder.encode(&[0i16; BLOCK_SAMPLES]).expect("frame");
        // Constant subframes make silence tiny; mostly a check that the
        // encoder is really compressing rather than storing verbatim.
        assert!(frame.len() < 64, "silent frame was {} bytes", frame.len());
    }
}
