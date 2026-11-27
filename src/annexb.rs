//! Just enough H.264 Annex-B parsing to classify NAL units.
//!
//! Video is forwarded to the browser untouched; the frontend's WebCodecs worker
//! does its own start code splitting. We only look inside the stream so we can
//! cache the parameter sets and the most recent keyframe, which is what lets a
//! browser that connects mid-session get a picture without waiting for the
//! phone's next IDR.

/// Sequence parameter set.
pub const NAL_SPS: u8 = 7;
/// Picture parameter set.
pub const NAL_PPS: u8 = 8;
/// Coded slice of an IDR picture, i.e. a keyframe.
pub const NAL_IDR: u8 = 5;

/// `profile_idc` for Baseline, which is what Android's encoder gives us.
const PROFILE_BASELINE: u8 = 66;
/// `constraint_set0_flag` and `constraint_set1_flag`, the pair that declares a
/// Baseline stream to also conform to Constrained Baseline.
const CONSTRAINED_BASELINE_FLAGS: u8 = 0xc0;

/// Locate the next Annex-B start code at or after `from`.
///
/// Returns the offset of the start code and its length (3 or 4 bytes).
fn next_start_code(buf: &[u8], from: usize) -> Option<(usize, usize)> {
    let mut i = from;
    while i + 3 <= buf.len() {
        if buf[i] == 0 && buf[i + 1] == 0 {
            if buf[i + 2] == 1 {
                return Some((i, 3));
            }
            if i + 4 <= buf.len() && buf[i + 2] == 0 && buf[i + 3] == 1 {
                return Some((i, 4));
            }
        }
        i += 1;
    }
    None
}

/// Call `f` once per NAL unit in `buf` with the NAL type and the byte range of
/// the unit *including* its start code, so slices can be re-emitted verbatim.
pub fn for_each_nal<F: FnMut(u8, std::ops::Range<usize>)>(buf: &[u8], mut f: F) {
    let Some((mut start, mut sc_len)) = next_start_code(buf, 0) else {
        return;
    };

    loop {
        let header = start + sc_len;
        let (next_start, next_sc_len) = match next_start_code(buf, header.max(start + 1)) {
            Some(v) => v,
            None => {
                if header < buf.len() {
                    f(buf[header] & 0x1f, start..buf.len());
                }
                return;
            }
        };

        if header < buf.len() {
            f(buf[header] & 0x1f, start..next_start);
        }

        start = next_start;
        sc_len = next_sc_len;
    }
}

/// Declare a plain Baseline stream to be Constrained Baseline, returning a
/// patched copy only if the stream needs it.
///
/// The phone sends `profile_idc = 66` with no constraint flags set, which means
/// unconstrained Baseline: a profile that permits FMO, ASO and redundant
/// slices. No hardware decoder implements those, so there is no such VA-API
/// profile - only `VAProfileH264ConstrainedBaseline` - and Firefox refuses the
/// whole stream rather than falling back to software, giving a black screen.
/// Chromium-based browsers accept it, because an encoder emitting bare 66 in
/// practice never uses those tools; Android's MediaCodec certainly does not.
/// Setting the flags says so explicitly and lets the hardware path take it.
///
/// `profile_idc`, the constraint flags and `level_idc` are the first three bytes
/// of the SPS payload and precede any entropy coding, so this is a byte poke
/// rather than a re-encode. Writing a non-zero byte also cannot introduce a
/// start code emulation that would need an escape byte.
pub fn constrain_baseline_sps(buf: &[u8]) -> Option<Vec<u8>> {
    let mut offsets = Vec::new();
    for_each_nal(buf, |t, r| {
        if t != NAL_SPS {
            return;
        }
        // The range starts at the start code, whose length tells us where the
        // NAL header - and so the profile byte after it - begins.
        let sc_len = if buf[r.start + 2] == 1 { 3 } else { 4 };
        let profile = r.start + sc_len + 1;
        if profile + 2 < buf.len() && buf[profile] == PROFILE_BASELINE && buf[profile + 1] == 0 {
            offsets.push(profile + 1);
        }
    });

    if offsets.is_empty() {
        return None;
    }

    let mut out = buf.to_vec();
    for o in offsets {
        out[o] = CONSTRAINED_BASELINE_FLAGS;
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn types(buf: &[u8]) -> Vec<(u8, Vec<u8>)> {
        let mut out = Vec::new();
        for_each_nal(buf, |t, r| out.push((t, buf[r].to_vec())));
        out
    }

    #[test]
    fn splits_four_byte_start_codes() {
        // SPS then PPS, both with 4 byte start codes.
        let buf = [0, 0, 0, 1, 0x67, 0xaa, 0, 0, 0, 1, 0x68, 0xbb];
        let got = types(&buf);
        assert_eq!(got.len(), 2);
        assert_eq!(got[0].0, NAL_SPS);
        assert_eq!(got[0].1, vec![0, 0, 0, 1, 0x67, 0xaa]);
        assert_eq!(got[1].0, NAL_PPS);
        assert_eq!(got[1].1, vec![0, 0, 0, 1, 0x68, 0xbb]);
    }

    #[test]
    fn splits_mixed_start_code_lengths() {
        let buf = [0, 0, 1, 0x65, 0x01, 0, 0, 0, 1, 0x41, 0x02];
        let got = types(&buf);
        assert_eq!(got.iter().map(|(t, _)| *t).collect::<Vec<_>>(), vec![5, 1]);
    }

    #[test]
    fn classifies_keyframe_and_delta_slices() {
        assert_eq!(types(&[0, 0, 0, 1, 0x65, 0x11])[0].0, NAL_IDR);
        assert_eq!(types(&[0, 0, 0, 1, 0x41, 0x11])[0].0, 1);
    }

    #[test]
    fn baseline_sps_gains_constraint_flags() {
        // SPS: profile 66, no constraint flags, level 3.2.
        let buf = [0, 0, 0, 1, 0x67, 66, 0, 0x20, 0xaa];
        let got = constrain_baseline_sps(&buf).expect("should be patched");
        assert_eq!(got, vec![0, 0, 0, 1, 0x67, 66, 0xc0, 0x20, 0xaa]);
        // Already constrained, or a profile we must not touch.
        assert!(constrain_baseline_sps(&got).is_none());
        assert!(constrain_baseline_sps(&[0, 0, 0, 1, 0x67, 100, 0, 0x28]).is_none());
        // Slices carry no parameter sets to patch.
        assert!(constrain_baseline_sps(&[0, 0, 0, 1, 0x65, 66, 0, 0x20]).is_none());
    }

    #[test]
    fn ignores_leading_garbage_and_truncation() {
        assert!(types(&[0xde, 0xad]).is_empty());
        // Start code with no payload byte following.
        assert!(types(&[0, 0, 0, 1]).is_empty());
    }
}
