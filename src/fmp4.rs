//! A minimal fragmented MP4 muxer for a single live FLAC track.
//!
//! The frontend feeds `/sockets/audio` straight into a MediaSource buffer of
//! type `audio/mp4; codecs="flac"`, so it needs an initialisation segment
//! (`ftyp` + `moov`) followed by media segments (`moof` + `mdat`). FLAC in MP4
//! is defined by <https://github.com/xiph/flac/blob/master/doc/isoflac.txt>:
//! the sample entry is `fLaC`, a `dfLa` box carries the STREAMINFO metadata
//! block, and each MP4 sample is one native FLAC frame.
//!
//! Only what a live audio-only stream needs is implemented. There is no index,
//! no edit list and no duration, because the stream has no end.

use bytes::Bytes;

use crate::flac::STREAMINFO_LEN;
use crate::mixer::BLOCK_FRAMES;
use crate::state::{AUDIO_CHANNELS, AUDIO_SAMPLE_RATE};

/// The only track in the file.
const TRACK_ID: u32 = 1;

/// `sample_depends_on = 2`, i.e. every sample is a sync sample. Audio frames
/// are independently decodable and players expect to be told so.
const SYNC_SAMPLE_FLAGS: u32 = 0x0200_0000;

/// Wrap `payload` in a box of the given type.
fn mp4_box(kind: &[u8; 4], payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(8 + payload.len());
    out.extend_from_slice(&((8 + payload.len()) as u32).to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(payload);
    out
}

/// Wrap `payload` in a full box, which prefixes a version and 24 bit flags.
fn full_box(kind: &[u8; 4], version: u8, flags: u32, payload: &[u8]) -> Vec<u8> {
    let mut inner = Vec::with_capacity(4 + payload.len());
    inner.push(version);
    inner.extend_from_slice(&flags.to_be_bytes()[1..]);
    inner.extend_from_slice(payload);
    mp4_box(kind, &inner)
}

/// The 3x3 unity transformation matrix every sane file carries.
fn unity_matrix() -> Vec<u8> {
    let values: [u32; 9] = [0x0001_0000, 0, 0, 0, 0x0001_0000, 0, 0, 0, 0x4000_0000];
    values.iter().flat_map(|v| v.to_be_bytes()).collect()
}

fn ftyp() -> Vec<u8> {
    let mut payload = Vec::new();
    payload.extend_from_slice(b"iso5");
    payload.extend_from_slice(&0x200u32.to_be_bytes());
    payload.extend_from_slice(b"iso6");
    payload.extend_from_slice(b"mp41");
    mp4_box(b"ftyp", &payload)
}

fn mvhd() -> Vec<u8> {
    let mut payload = Vec::new();
    payload.extend_from_slice(&0u32.to_be_bytes()); // creation time
    payload.extend_from_slice(&0u32.to_be_bytes()); // modification time
    payload.extend_from_slice(&AUDIO_SAMPLE_RATE.to_be_bytes());
    payload.extend_from_slice(&0u32.to_be_bytes()); // duration: unknown
    payload.extend_from_slice(&0x0001_0000u32.to_be_bytes()); // rate 1.0
    payload.extend_from_slice(&0x0100u16.to_be_bytes()); // volume 1.0
    payload.extend_from_slice(&0u16.to_be_bytes()); // reserved
    payload.extend_from_slice(&[0u8; 8]); // reserved
    payload.extend_from_slice(&unity_matrix());
    payload.extend_from_slice(&[0u8; 24]); // pre_defined
    payload.extend_from_slice(&2u32.to_be_bytes()); // next track id
    full_box(b"mvhd", 0, 0, &payload)
}

fn tkhd() -> Vec<u8> {
    let mut payload = Vec::new();
    payload.extend_from_slice(&0u32.to_be_bytes()); // creation time
    payload.extend_from_slice(&0u32.to_be_bytes()); // modification time
    payload.extend_from_slice(&TRACK_ID.to_be_bytes());
    payload.extend_from_slice(&0u32.to_be_bytes()); // reserved
    payload.extend_from_slice(&0u32.to_be_bytes()); // duration: unknown
    payload.extend_from_slice(&[0u8; 8]); // reserved
    payload.extend_from_slice(&0u16.to_be_bytes()); // layer
    payload.extend_from_slice(&0u16.to_be_bytes()); // alternate group
    payload.extend_from_slice(&0x0100u16.to_be_bytes()); // volume 1.0
    payload.extend_from_slice(&0u16.to_be_bytes()); // reserved
    payload.extend_from_slice(&unity_matrix());
    payload.extend_from_slice(&0u32.to_be_bytes()); // width
    payload.extend_from_slice(&0u32.to_be_bytes()); // height
    // flags 0x7: track enabled, in movie, in preview
    full_box(b"tkhd", 0, 0x7, &payload)
}

fn mdhd() -> Vec<u8> {
    let mut payload = Vec::new();
    payload.extend_from_slice(&0u32.to_be_bytes()); // creation time
    payload.extend_from_slice(&0u32.to_be_bytes()); // modification time
    payload.extend_from_slice(&AUDIO_SAMPLE_RATE.to_be_bytes());
    payload.extend_from_slice(&0u32.to_be_bytes()); // duration: unknown
    payload.extend_from_slice(&0x55c4u16.to_be_bytes()); // language "und"
    payload.extend_from_slice(&0u16.to_be_bytes()); // pre_defined
    full_box(b"mdhd", 0, 0, &payload)
}

fn hdlr() -> Vec<u8> {
    let mut payload = Vec::new();
    payload.extend_from_slice(&0u32.to_be_bytes()); // pre_defined
    payload.extend_from_slice(b"soun");
    payload.extend_from_slice(&[0u8; 12]); // reserved
    payload.extend_from_slice(b"SoundHandler\0");
    full_box(b"hdlr", 0, 0, &payload)
}

fn dinf() -> Vec<u8> {
    // A single self-contained data entry: flags 1 means the media is in this
    // same file, so the url is empty.
    let url = full_box(b"url ", 0, 1, &[]);
    let mut dref_payload = Vec::new();
    dref_payload.extend_from_slice(&1u32.to_be_bytes()); // entry count
    dref_payload.extend_from_slice(&url);
    let dref = full_box(b"dref", 0, 0, &dref_payload);
    mp4_box(b"dinf", &dref)
}

/// The `fLaC` audio sample entry, carrying STREAMINFO in a `dfLa` box.
fn flac_sample_entry(streaminfo: &[u8]) -> Vec<u8> {
    // dfLa holds metadata blocks; the first must be STREAMINFO and here it is
    // also the last, so the top bit of the block type byte is set.
    let mut dfla_payload = Vec::new();
    dfla_payload.push(0x80); // last-metadata-block flag | type 0 (STREAMINFO)
    dfla_payload.extend_from_slice(&(STREAMINFO_LEN as u32).to_be_bytes()[1..]);
    dfla_payload.extend_from_slice(streaminfo);
    let dfla = full_box(b"dfLa", 0, 0, &dfla_payload);

    let mut payload = Vec::new();
    payload.extend_from_slice(&[0u8; 6]); // reserved
    payload.extend_from_slice(&1u16.to_be_bytes()); // data reference index
    payload.extend_from_slice(&0u16.to_be_bytes()); // version
    payload.extend_from_slice(&0u16.to_be_bytes()); // revision
    payload.extend_from_slice(&0u32.to_be_bytes()); // vendor
    // Channel count and sample size must match STREAMINFO.
    payload.extend_from_slice(&AUDIO_CHANNELS.to_be_bytes());
    payload.extend_from_slice(&16u16.to_be_bytes()); // bits per sample
    payload.extend_from_slice(&0u16.to_be_bytes()); // pre_defined
    payload.extend_from_slice(&0u16.to_be_bytes()); // reserved
    // 16.16 fixed point sample rate.
    payload.extend_from_slice(&(AUDIO_SAMPLE_RATE << 16).to_be_bytes());
    payload.extend_from_slice(&dfla);

    mp4_box(b"fLaC", &payload)
}

fn stbl(streaminfo: &[u8]) -> Vec<u8> {
    let mut stsd_payload = Vec::new();
    stsd_payload.extend_from_slice(&1u32.to_be_bytes()); // entry count
    stsd_payload.extend_from_slice(&flac_sample_entry(streaminfo));

    let mut payload = full_box(b"stsd", 0, 0, &stsd_payload);
    // Everything is carried in fragments, so the sample tables are empty.
    payload.extend_from_slice(&full_box(b"stts", 0, 0, &0u32.to_be_bytes()));
    payload.extend_from_slice(&full_box(b"stsc", 0, 0, &0u32.to_be_bytes()));
    let mut stsz_payload = Vec::new();
    stsz_payload.extend_from_slice(&0u32.to_be_bytes()); // uniform sample size
    stsz_payload.extend_from_slice(&0u32.to_be_bytes()); // sample count
    payload.extend_from_slice(&full_box(b"stsz", 0, 0, &stsz_payload));
    payload.extend_from_slice(&full_box(b"stco", 0, 0, &0u32.to_be_bytes()));

    mp4_box(b"stbl", &payload)
}

fn trex() -> Vec<u8> {
    let mut payload = Vec::new();
    payload.extend_from_slice(&TRACK_ID.to_be_bytes());
    payload.extend_from_slice(&1u32.to_be_bytes()); // sample description index
    payload.extend_from_slice(&(BLOCK_FRAMES as u32).to_be_bytes()); // duration
    payload.extend_from_slice(&0u32.to_be_bytes()); // size: per sample
    payload.extend_from_slice(&SYNC_SAMPLE_FLAGS.to_be_bytes());
    full_box(b"trex", 0, 0, &payload)
}

/// Build the initialisation segment for the stream described by `streaminfo`.
///
/// This is constant for the life of the process and is sent to every browser
/// before any media segment.
pub fn init_segment(streaminfo: &[u8]) -> Bytes {
    // smhd carries a stereo balance of zero and nothing else.
    let mut minf = full_box(b"smhd", 0, 0, &[0u8; 4]);
    minf.extend_from_slice(&dinf());
    minf.extend_from_slice(&stbl(streaminfo));
    let minf = mp4_box(b"minf", &minf);

    let mut mdia = mdhd();
    mdia.extend_from_slice(&hdlr());
    mdia.extend_from_slice(&minf);
    let mdia = mp4_box(b"mdia", &mdia);

    let mut trak = tkhd();
    trak.extend_from_slice(&mdia);
    let trak = mp4_box(b"trak", &trak);

    let mut moov = mvhd();
    moov.extend_from_slice(&trak);
    moov.extend_from_slice(&mp4_box(b"mvex", &trex()));
    let moov = mp4_box(b"moov", &moov);

    let mut out = ftyp();
    out.extend_from_slice(&moov);
    Bytes::from(out)
}

/// Build one media segment carrying `frames` as consecutive samples.
///
/// `base_decode_time` is in the track timescale, which is the sample rate.
pub fn media_segment(sequence: u32, base_decode_time: u64, frames: &[Bytes]) -> Bytes {
    let mfhd = full_box(b"mfhd", 0, 0, &sequence.to_be_bytes());

    // flags 0x020000 is default-base-is-moof: sample offsets are relative to
    // the start of this moof, which is what makes a fragment self-contained.
    let tfhd = full_box(b"tfhd", 0, 0x02_0000, &TRACK_ID.to_be_bytes());
    let tfdt = full_box(b"tfdt", 1, 0, &base_decode_time.to_be_bytes());

    // The box layout is fixed, so the offset from the start of the moof to the
    // first byte of sample data can be computed before anything is written.
    let moof_len = 8 + mfhd.len() + 8 + tfhd.len() + tfdt.len() + 20 + 4 * frames.len();
    let data_offset = (moof_len + 8) as u32;

    // flags 0x000201: data-offset-present and sample-size-present. Durations
    // and flags come from trex.
    let mut trun_payload = Vec::with_capacity(8 + 4 * frames.len());
    trun_payload.extend_from_slice(&(frames.len() as u32).to_be_bytes());
    trun_payload.extend_from_slice(&data_offset.to_be_bytes());
    for frame in frames {
        trun_payload.extend_from_slice(&(frame.len() as u32).to_be_bytes());
    }
    let trun = full_box(b"trun", 0, 0x00_0201, &trun_payload);

    let mut traf = tfhd;
    traf.extend_from_slice(&tfdt);
    traf.extend_from_slice(&trun);
    let traf = mp4_box(b"traf", &traf);

    let mut moof = mfhd;
    moof.extend_from_slice(&traf);
    let moof = mp4_box(b"moof", &moof);
    debug_assert_eq!(moof.len(), moof_len, "moof length prediction is wrong");

    let payload_len: usize = frames.iter().map(|f| f.len()).sum();
    let mut out = Vec::with_capacity(moof.len() + 8 + payload_len);
    out.extend_from_slice(&moof);
    out.extend_from_slice(&((8 + payload_len) as u32).to_be_bytes());
    out.extend_from_slice(b"mdat");
    for frame in frames {
        out.extend_from_slice(frame);
    }

    Bytes::from(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Walk the top level boxes of `data`, returning (type, length) pairs.
    fn top_level(data: &[u8]) -> Vec<(String, usize)> {
        let mut out = Vec::new();
        let mut at = 0;
        while at + 8 <= data.len() {
            let len = u32::from_be_bytes(data[at..at + 4].try_into().unwrap()) as usize;
            let kind = String::from_utf8_lossy(&data[at + 4..at + 8]).to_string();
            out.push((kind, len));
            assert!(len >= 8, "degenerate box length {len}");
            at += len;
        }
        assert_eq!(at, data.len(), "boxes do not tile the buffer exactly");
        out
    }

    /// Find the first box of the given type anywhere in `data`.
    fn find(data: &[u8], kind: &[u8; 4]) -> Option<usize> {
        data.windows(4).position(|w| w == kind)
    }

    fn streaminfo() -> Vec<u8> {
        let mut info = vec![0u8; STREAMINFO_LEN];
        info[0..2].copy_from_slice(&(BLOCK_FRAMES as u16).to_be_bytes());
        info[2..4].copy_from_slice(&(BLOCK_FRAMES as u16).to_be_bytes());
        info
    }

    #[test]
    fn init_segment_is_ftyp_then_moov() {
        let init = init_segment(&streaminfo());
        let boxes = top_level(&init);
        assert_eq!(boxes.len(), 2);
        assert_eq!(boxes[0].0, "ftyp");
        assert_eq!(boxes[1].0, "moov");
    }

    #[test]
    fn init_segment_declares_flac() {
        let init = init_segment(&streaminfo());
        let entry = find(&init, b"fLaC").expect("fLaC sample entry");
        let dfla = find(&init, b"dfLa").expect("dfLa box");
        assert!(dfla > entry, "dfLa must sit inside the sample entry");

        // dfLa: 4 byte length, type, version+flags, then the metadata block.
        let block_at = dfla + 4 + 4;
        assert_eq!(init[block_at], 0x80, "STREAMINFO must be the last block");
        let declared = u32::from_be_bytes([
            0,
            init[block_at + 1],
            init[block_at + 2],
            init[block_at + 3],
        ]);
        assert_eq!(declared as usize, STREAMINFO_LEN);

        // The sample entry's rate and channel count must match the stream.
        let rate_at = entry + 4 + 6 + 2 + 2 + 2 + 4 + 2 + 2 + 2 + 2;
        let rate = u32::from_be_bytes(init[rate_at..rate_at + 4].try_into().unwrap());
        assert_eq!(rate >> 16, AUDIO_SAMPLE_RATE);
    }

    #[test]
    fn media_segment_is_moof_then_mdat() {
        let frames = vec![Bytes::from_static(&[1, 2, 3]), Bytes::from_static(&[4, 5])];
        let segment = media_segment(1, 0, &frames);
        let boxes = top_level(&segment);
        assert_eq!(boxes.len(), 2);
        assert_eq!(boxes[0].0, "moof");
        assert_eq!(boxes[1].0, "mdat");
        assert_eq!(boxes[1].1, 8 + 5);
    }

    #[test]
    fn data_offset_points_at_the_first_sample() {
        let frames = vec![
            Bytes::from_static(&[0xaa, 0xbb]),
            Bytes::from_static(&[0xcc]),
            Bytes::from_static(&[0xdd, 0xee, 0xff]),
        ];
        let segment = media_segment(7, 48_000, &frames);

        let trun = find(&segment, b"trun").expect("trun");
        // trun: length, type, version+flags, sample_count, data_offset.
        let offset_at = trun + 4 + 4 + 4;
        let data_offset =
            u32::from_be_bytes(segment[offset_at..offset_at + 4].try_into().unwrap()) as usize;

        // Offsets are relative to the start of the moof, which is byte zero of
        // the segment here.
        assert_eq!(&segment[data_offset..data_offset + 2], &[0xaa, 0xbb]);

        // And the declared sizes must match the frames that follow it.
        let sizes_at = offset_at + 4;
        for (i, frame) in frames.iter().enumerate() {
            let at = sizes_at + i * 4;
            let size = u32::from_be_bytes(segment[at..at + 4].try_into().unwrap()) as usize;
            assert_eq!(size, frame.len());
        }
    }

    #[test]
    fn decode_time_and_sequence_are_carried() {
        let frames = vec![Bytes::from_static(&[0])];
        let segment = media_segment(42, 1_234_567, &frames);

        let mfhd = find(&segment, b"mfhd").expect("mfhd");
        let sequence_at = mfhd + 4 + 4;
        assert_eq!(
            u32::from_be_bytes(segment[sequence_at..sequence_at + 4].try_into().unwrap()),
            42
        );

        let tfdt = find(&segment, b"tfdt").expect("tfdt");
        let time_at = tfdt + 4 + 4;
        assert_eq!(
            u64::from_be_bytes(segment[time_at..time_at + 8].try_into().unwrap()),
            1_234_567
        );
    }
}
