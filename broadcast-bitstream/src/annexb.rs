//! Annex B ↔ length-prefixed NAL conversion — ITU-T H.264 Annex B / ISO/IEC 14496-15:2017 §4.3.3.
//!
//! MPEG-2 TS carries H.264/HEVC as an **Annex B** byte stream: NAL units are
//! separated by start-code prefixes (`00 00 01`, optionally preceded by extra
//! `00` zero bytes forming the 4-byte `00 00 00 01`). ISOBMFF/CMAF `mdat`
//! instead carries each NAL **length-prefixed** by a fixed-size (here 4-byte)
//! big-endian length (`AVCDecoderConfigurationRecord.lengthSizeMinusOne = 3`).
//!
//! The remux pipeline rewrites each incoming Annex B access unit into the
//! length-prefixed form for the `mdat`. Trailing `zero_byte`s that pad an Annex B
//! NAL (never part of the RBSP — the final RBSP byte always carries the
//! `rbsp_stop_one_bit`, so it is non-zero) are dropped, making the length form
//! canonical and the length→Annex B→length round-trip byte-identical.

use alloc::borrow::Cow;
use alloc::vec::Vec;
use broadcast_core::error::{BufferTooShort, InvalidValue};
use broadcast_core::len::need_in;

use crate::error::{Error, Result};

/// Bytes in the `00 00 01` Annex B start-code prefix (ITU-T H.264 Annex B).
pub const START_CODE_PREFIX_LEN: usize = 3;
/// Offset of the `01` marker inside the start-code prefix.
const START_CODE_MARKER_OFFSET: usize = 2;
/// Offset of the second byte of the prefix, counted from its first byte.
const START_CODE_SECOND_BYTE_OFFSET: usize = 1;
/// The `01` byte that ends a start-code prefix.
const START_CODE_MARKER: u8 = 1;

/// Length in bytes of the fixed NAL length prefix used in `mdat` (4 → `lengthSizeMinusOne = 3`).
pub const NAL_LENGTH_SIZE: usize = 4;

/// The NAL length-prefix sizes ISO/IEC 14496-15:2017 §4.3.3.1 and §5.3.3.1.3 define:
/// `lengthSizeMinusOne` 0/1/3 → 1/2/4-byte lengths. The value 2 (3-byte
/// lengths) is reserved, so 3 is absent.
pub const VALID_NAL_LENGTH_SIZES: [usize; 3] = [1, 2, NAL_LENGTH_SIZE];

/// The `lengthSizeMinusOne` an `avcC`/`hvcC` must declare for the length size
/// this crate's IR uses ([`NAL_LENGTH_SIZE`] = 4 → 3; ISO/IEC 14496-15:2017 §5.3.3.1.3).
/// A demuxer that normalises a sample's NAL prefixes with
/// [`normalise_nal_length_size`] must set this on the config record it emits,
/// or the init segment will describe lengths the samples do not have.
pub const NAL_LENGTH_SIZE_MINUS_ONE: u8 = (NAL_LENGTH_SIZE - 1) as u8;

/// Iterate the NAL units of an Annex B byte stream.
///
/// Each yielded slice is one NAL unit with its start-code prefix removed and any
/// trailing `zero_byte` padding stripped. Data before the first start code (if
/// any) is ignored.
pub fn iter_annexb_nals(annexb: &[u8]) -> AnnexBNalIter<'_> {
    AnnexBNalIter {
        data: annexb,
        next_from: 0,
    }
}

/// The VPS, SPS and PPS NAL units of one Annex B access unit, borrowed from it
/// in stream order.
///
/// A set that cannot be the base of a decoder configuration (damaged, empty,
/// too long for a configuration record's length field; see
/// [`parameter_set_is_valid`](crate::nal::parameter_set_is_valid)) is left out and
/// counted by [`ParameterSets::invalid_count`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct ParameterSets<'a> {
    vps: Vec<&'a [u8]>,
    sps: Vec<&'a [u8]>,
    pps: Vec<&'a [u8]>,
    invalid: usize,
}

impl<'a> ParameterSets<'a> {
    /// The video parameter sets (HEVC and VVC; always empty for AVC).
    #[must_use]
    pub fn vps(&self) -> &[&'a [u8]] {
        &self.vps
    }

    /// The sequence parameter sets.
    #[must_use]
    pub fn sps(&self) -> &[&'a [u8]] {
        &self.sps
    }

    /// The picture parameter sets.
    #[must_use]
    pub fn pps(&self) -> &[&'a [u8]] {
        &self.pps
    }

    /// How many NAL units had a parameter-set `nal_unit_type` but were left
    /// out as invalid.
    #[must_use]
    pub fn invalid_count(&self) -> usize {
        self.invalid
    }

    /// Whether the access unit carried no parameter set.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.vps.is_empty() && self.sps.is_empty() && self.pps.is_empty()
    }
}

/// The parameter sets of one Annex B access unit for `codec`: empty when it
/// carries none.
///
/// Best effort: a NAL unit that is not a valid parameter set is skipped, never
/// an error, so a damaged set costs only itself.
pub fn parameter_sets(codec: crate::nal::NalCodec, au: &[u8]) -> ParameterSets<'_> {
    let mut found = ParameterSets::default();
    for nal in iter_annexb_nals(au) {
        let Some(kind) = crate::nal::parameter_set_kind(codec, nal) else {
            continue;
        };
        if !crate::nal::parameter_set_is_valid(codec, nal) {
            found.invalid += 1;
            continue;
        }
        match kind {
            crate::nal::ParameterSetKind::Vps => found.vps.push(nal),
            crate::nal::ParameterSetKind::Sps => found.sps.push(nal),
            crate::nal::ParameterSetKind::Pps => found.pps.push(nal),
        }
    }
    found
}

/// Offset of the first `00 00 01` start-code prefix at or after `from`, or
/// `None`. The single scan primitive for the crate: `start_code_positions`,
/// `au::first_nal_start`, the streaming splitter's resumable scan,
/// `au::start_code_len` and `mpeg_legacy::find_start_code` all go through it
/// (audit r04-O1 / #1141), so a fix here reaches every scanner.
///
/// A prefix at `q` has its `01` at `q + 2`, so this looks for each `01` byte
/// with `memchr` and checks the two bytes before it, rather than testing every
/// offset: coded video carries few `01` bytes, and every H.264/HEVC access unit
/// is scanned more than once on the TS → CMAF path. When the two bytes before
/// a `01` are not `00 00`, no prefix can start at or before that `01`, so the
/// next search begins just past it. The result is the same as the
/// byte-by-byte scan's (`find_start_code_prefix_matches_byte_by_byte_scan`).
pub fn find_start_code_prefix(data: &[u8], from: usize) -> Option<usize> {
    let n = data.len();
    let mut p = from;
    while p + START_CODE_PREFIX_LEN <= n {
        let i = p
            + START_CODE_MARKER_OFFSET
            + memchr::memchr(START_CODE_MARKER, &data[p + START_CODE_MARKER_OFFSET..])?;
        if data[i - START_CODE_MARKER_OFFSET] == 0
            && data[i - START_CODE_MARKER_OFFSET + START_CODE_SECOND_BYTE_OFFSET] == 0
        {
            return Some(i - START_CODE_MARKER_OFFSET);
        }
        p = i - 1;
    }
    None
}

/// Positions of every start code's first `00` (of the trailing `00 00 01`).
///
/// The eager scan the lazy [`iter_annexb_nals`] replaced, kept as its test-only
/// oracle. Built on [`find_start_code_prefix`], as are the other scanners in
/// this crate (they differ only in what they do with a hit: `au` pulls back
/// over `zero_byte`s / resumes incrementally, `mpeg_legacy` also matches the
/// byte after the prefix).
#[cfg(test)]
pub(crate) fn start_code_positions(data: &[u8]) -> Vec<usize> {
    let mut positions = Vec::new();
    let mut p = 0usize;
    while let Some(at) = find_start_code_prefix(data, p) {
        positions.push(at);
        p = at + START_CODE_PREFIX_LEN;
    }
    positions
}

/// Iterator over Annex B NAL units (see [`iter_annexb_nals`]).
#[non_exhaustive]
pub struct AnnexBNalIter<'a> {
    data: &'a [u8],
    /// First offset at or after which the next prefix may begin: just past
    /// the prefix that opened the NAL last yielded (or 0 at construction).
    next_from: usize,
}

impl<'a> Iterator for AnnexBNalIter<'a> {
    type Item = &'a [u8];

    fn next(&mut self) -> Option<&'a [u8]> {
        // A loop, not recursion: a run of consecutive start codes (all empty
        // NALs) would otherwise recurse once per start code and overflow the
        // stack — e.g. a hostile H.264 PES with `PES_packet_length = 0` fed
        // through `annexb_to_length_prefixed` (r04-W4).
        loop {
            let at = find_start_code_prefix(self.data, self.next_from)?;
            let start = at + START_CODE_PREFIX_LEN;
            let end = find_start_code_prefix(self.data, start).unwrap_or(self.data.len());
            // The prefix at `end` opens the next NAL (or the buffer ends), so
            // the next scan starts exactly there, never past an empty NAL.
            self.next_from = end;
            let mut slice = &self.data[start..end];
            // Strip trailing zero_byte padding (never part of the RBSP).
            while let Some((&0, rest)) = slice.split_last() {
                slice = rest;
            }
            if slice.is_empty() {
                continue;
            }
            return Some(slice);
        }
    }
}

/// Convert an Annex B access unit into length-prefixed form (4-byte big-endian
/// length before each NAL), suitable for a CMAF `mdat`.
///
/// Recorded exception to the no-raw-byte rule: a stream-format converter
/// produces bytes.
pub fn annexb_to_length_prefixed(annexb: &[u8]) -> Vec<u8> {
    length_prefix(annexb.len(), iter_annexb_nals(annexb))
}

/// [`annexb_to_length_prefixed`] with one visit per NAL unit during the same
/// scan, so a caller that also needs a per-access-unit fact (a key-frame flag)
/// does not scan and allocate a second NAL list.
///
/// Recorded exception to the no-raw-byte rule: a stream-format converter
/// produces bytes.
pub fn annexb_to_length_prefixed_with<'a>(
    annexb: &'a [u8],
    mut visit: impl FnMut(&'a [u8]),
) -> Vec<u8> {
    let mut out = Vec::with_capacity(annexb.len());
    for nal in iter_annexb_nals(annexb) {
        visit(nal);
        out.extend_from_slice(&(nal.len() as u32).to_be_bytes());
        out.extend_from_slice(nal);
    }
    out
}

/// Write each NAL unit behind a 4-byte big-endian length (ISO/IEC 14496-15:2017
/// §5.3.3.1.3, `lengthSizeMinusOne = 3`), the one length-prefix writer the
/// Annex B, RTP and TS paths share. `capacity` is the caller's size bound, so
/// the output is allocated once.
pub fn length_prefix<'a>(capacity: usize, nals: impl IntoIterator<Item = &'a [u8]>) -> Vec<u8> {
    let mut out = Vec::with_capacity(capacity);
    for nal in nals {
        out.extend_from_slice(&(nal.len() as u32).to_be_bytes());
        out.extend_from_slice(nal);
    }
    out
}

/// Iterate the NAL units of a length-prefixed (4-byte) buffer.
///
/// Returns an error if a declared length runs past the end of the buffer.
pub fn iter_length_prefixed_nals(lp: &[u8]) -> Result<Vec<&[u8]>> {
    iter_length_prefixed_nals_with(lp, NAL_LENGTH_SIZE)
}

/// Iterate the NAL units of a length-prefixed buffer whose prefix size is
/// `length_size` bytes (ISO/IEC 14496-15:2017 §4.3.3.1, §5.3.3.1.3: `lengthSizeMinusOne + 1`).
///
/// `lengthSizeMinusOne` is a 2-bit field, but only 0, 1 and 3 are defined —
/// 1-, 2- and 4-byte lengths; the value 2 (a 3-byte length) is reserved, so a
/// `length_size` of 3 is rejected rather than interpreted (the transcription at
/// `private/specs-verified/mpeg/isobmff/iso-iec-14496-15-2017-avc-hevc-config.md` §5.3.3.1.3 states `0/1/3 → 1/2/4-byte
/// NALUnitLength`).
///
/// Returns an error if `length_size` is not 1, 2 or 4, or if a declared length
/// runs past the end of the buffer.
pub fn iter_length_prefixed_nals_with(lp: &[u8], length_size: usize) -> Result<Vec<&[u8]>> {
    if !VALID_NAL_LENGTH_SIZES.contains(&length_size) {
        return Err(Error::InvalidValue(InvalidValue::new(
            "NAL length size",
            length_size as u64,
            "must be 1, 2 or 4 (lengthSizeMinusOne 0/1/3; 2 is reserved)",
        )));
    }
    let mut nals = Vec::with_capacity(count_length_prefixed(lp, length_size));
    let mut off = 0usize;
    while off < lp.len() {
        let prefix_end =
            off.checked_add(length_size)
                .ok_or(Error::BufferTooShort(BufferTooShort::new(
                    usize::MAX,
                    lp.len(),
                    "NAL length prefix",
                )))?;
        need_in(lp, prefix_end, "NAL length prefix")?;
        let mut len: usize = 0;
        for &byte in &lp[off..prefix_end] {
            len = (len << u8::BITS as usize) | usize::from(byte);
        }
        let start = prefix_end;
        // As in [`iter_length_prefixed_nals`]: the length is attacker-controlled,
        // so check the addition rather than assuming 64-bit `usize`.
        let end = start
            .checked_add(len)
            .ok_or(Error::BufferTooShort(BufferTooShort::new(
                usize::MAX,
                lp.len(),
                "NAL length prefix overflows the buffer offset",
            )))?;
        need_in(lp, end, "NAL payload")?;
        nals.push(&lp[start..end]);
        off = end;
    }
    Ok(nals)
}

/// Allocation-free iterator over a length-prefixed buffer, for callers that
/// only walk the NAL units once. The whole buffer is validated up front with
/// the same rules as [`iter_length_prefixed_nals_with`], so every yielded NAL
/// is well-formed and the iterator cannot fail mid-walk.
///
/// # Errors
/// The same invalid length size, truncated prefix or overrun as
/// [`iter_length_prefixed_nals_with`].
pub fn iter_length_prefixed_nals_iter(
    lp: &[u8],
    length_size: usize,
) -> Result<LengthPrefixedNalIter<'_>> {
    if !VALID_NAL_LENGTH_SIZES.contains(&length_size) {
        return Err(Error::InvalidValue(InvalidValue::new(
            "NAL length size",
            length_size as u64,
            "must be 1, 2 or 4 (lengthSizeMinusOne 0/1/3; 2 is reserved)",
        )));
    }
    let mut off = 0usize;
    while off < lp.len() {
        let prefix_end =
            off.checked_add(length_size)
                .ok_or(Error::BufferTooShort(BufferTooShort::new(
                    usize::MAX,
                    lp.len(),
                    "NAL length prefix",
                )))?;
        need_in(lp, prefix_end, "NAL length prefix")?;
        let mut len = 0usize;
        for &byte in &lp[off..prefix_end] {
            len = (len << u8::BITS as usize) | usize::from(byte);
        }
        let end = prefix_end
            .checked_add(len)
            .ok_or(Error::BufferTooShort(BufferTooShort::new(
                usize::MAX,
                lp.len(),
                "NAL length prefix overflows the buffer offset",
            )))?;
        need_in(lp, end, "NAL payload")?;
        off = end;
    }
    Ok(LengthPrefixedNalIter {
        lp,
        length_size,
        off: 0,
    })
}

/// Iterator returned by [`iter_length_prefixed_nals_iter`].
#[non_exhaustive]
pub struct LengthPrefixedNalIter<'a> {
    lp: &'a [u8],
    length_size: usize,
    off: usize,
}

impl<'a> Iterator for LengthPrefixedNalIter<'a> {
    type Item = &'a [u8];

    fn next(&mut self) -> Option<&'a [u8]> {
        if self.off >= self.lp.len() {
            return None;
        }
        let start = self.off + self.length_size;
        let mut len = 0usize;
        for &byte in &self.lp[self.off..start] {
            len = (len << u8::BITS as usize) | usize::from(byte);
        }
        let end = start + len;
        self.off = end;
        Some(&self.lp[start..end])
    }
}

/// How many NAL units the well-formed head of a length-prefixed buffer holds:
/// the walk stops at the first prefix that does not fit, so the count sizes a
/// list without a reallocation and never decides what is an error.
fn count_length_prefixed(lp: &[u8], length_size: usize) -> usize {
    let mut count = 0usize;
    let mut off = 0usize;
    while let Some(prefix) = off
        .checked_add(length_size)
        .and_then(|end| lp.get(off..end))
    {
        let len = prefix.iter().fold(0usize, |len, byte| {
            (len << u8::BITS as usize) | usize::from(*byte)
        });
        match off
            .checked_add(length_size)
            .and_then(|start| start.checked_add(len))
        {
            Some(end) if end <= lp.len() => {
                count += 1;
                off = end;
            }
            _ => break,
        }
    }
    count
}

/// Rewrite a length-prefixed access unit whose NAL length prefixes are
/// `length_size` bytes into the crate's canonical 4-byte-prefixed form
/// ([`NAL_LENGTH_SIZE`]).
///
/// A pass-through demuxer (WebM `CodecPrivate`, FLV AVC sequence header) reads
/// the `lengthSizeMinusOne` its source `avcC`/`hvcC` declares, which is 1-, 2-
/// or 4-byte (§5.3.3) — but the rest of the pipeline
/// ([`iter_length_prefixed_nals`], `nal::access_unit_is_keyframe`, `rtp`) is
/// fixed at 4 bytes, so a 2-byte-length source parses every sample as garbage.
///
/// The size-4 case is not a blind pass-through: the framing is still walked
/// ([`iter_length_prefixed_nals_with`]), so a sample whose declared lengths
/// overrun the buffer is an error for every length size — the caller can then
/// trust that a `Ok` result is a well-formed access unit. A 4-byte input is
/// already canonical and is returned borrowed; only a 1- or 2-byte input is
/// rewritten into a new buffer.
///
/// `length_size` must be 1, 2 or 4 — 3 (a 3-byte length) is reserved by
/// §5.3.3 and is rejected.
///
/// Recorded exception to the no-raw-byte rule: a stream-format converter
/// produces bytes.
pub fn normalise_nal_length_size(au: &[u8], length_size: usize) -> Result<Cow<'_, [u8]>> {
    let nals = iter_length_prefixed_nals_with(au, length_size)?;
    if length_size == NAL_LENGTH_SIZE {
        return Ok(Cow::Borrowed(au));
    }
    let total: usize = nals.iter().map(|n| NAL_LENGTH_SIZE + n.len()).sum();
    let mut out = Vec::with_capacity(total);
    for nal in nals {
        let len = u32::try_from(nal.len())
            .map_err(|_| Error::InvalidInput("NAL unit longer than u32::MAX"))?;
        out.extend_from_slice(&len.to_be_bytes());
        out.extend_from_slice(nal);
    }
    Ok(Cow::Owned(out))
}

/// Convert a length-prefixed (4-byte) buffer back into an Annex B byte stream,
/// emitting a 4-byte start code (`00 00 00 01`) before each NAL.
///
/// Recorded exception to the no-raw-byte rule: a stream-format converter
/// produces bytes.
pub fn length_prefixed_to_annexb(lp: &[u8]) -> Result<Vec<u8>> {
    let nals = iter_length_prefixed_nals(lp)?;
    let mut out = Vec::with_capacity(lp.len());
    for nal in nals {
        out.extend_from_slice(&[0, 0, 0, 1]);
        out.extend_from_slice(nal);
    }
    Ok(out)
}

/// The Annex B byte stream for a video codec's parameter-set NAL units: a
/// 4-byte start code (`00 00 00 01`) before each, in the order given
/// (ITU-T H.264 Annex B / ISO/IEC 14496-15:2017 §5.3.3 `avcC`/`hvcC`, whose
/// parameter-set arrays this is the wire form of).
///
/// Recorded exception to the no-raw-byte rule: a stream-format converter
/// produces bytes.
#[cfg(feature = "h264")]
pub fn annexb_from_nals<'a>(nals: impl IntoIterator<Item = &'a [u8]>) -> Vec<u8> {
    let mut out = Vec::new();
    for nal in nals {
        out.extend_from_slice(&ANNEXB_START_CODE);
        out.extend_from_slice(nal);
    }
    out
}

/// The 4-byte start code [`annexb_from_nals`] emits: `00 00 00 01`.
#[cfg(feature = "h264")]
const ANNEXB_START_CODE: [u8; NAL_LENGTH_SIZE] = [0, 0, 0, 1];

#[cfg(test)]
mod tests {
    use alloc::vec;
    use broadcast_core::error::InvalidValue;

    use super::*;

    #[cfg(feature = "h264")]
    #[test]
    fn annexb_from_nals_prefixes_every_nal_and_round_trips() {
        let sps = [0x67u8, 0x42, 0x00, 0x1E];
        let pps = [0x68u8, 0xCE];
        let joined = annexb_from_nals([&sps[..], &pps[..]]);
        assert_eq!(
            joined,
            vec![0, 0, 0, 1, 0x67, 0x42, 0x00, 0x1E, 0, 0, 0, 1, 0x68, 0xCE]
        );
        let back: Vec<&[u8]> = iter_annexb_nals(&joined).collect();
        assert_eq!(back, vec![&sps[..], &pps[..]]);
        assert!(annexb_from_nals(core::iter::empty()).is_empty());
    }

    #[test]
    fn find_start_code_prefix_resumes_and_is_exhaustive() {
        let d = [9, 0, 0, 1, 7, 0, 0, 0, 1, 8, 0, 0];
        assert_eq!(find_start_code_prefix(&d, 0), Some(1));
        assert_eq!(find_start_code_prefix(&d, 2), Some(6));
        assert_eq!(find_start_code_prefix(&d, 7), None);
        assert_eq!(find_start_code_prefix(&d, 99), None);
        assert_eq!(start_code_positions(&d), vec![1, 6]);
    }

    /// The scan `find_start_code_prefix` replaced: test every offset.
    fn find_start_code_prefix_byte_by_byte(data: &[u8], from: usize) -> Option<usize> {
        let mut p = from;
        while p + 3 <= data.len() {
            if data[p] == 0 && data[p + 1] == 0 && data[p + 2] == 1 {
                return Some(p);
            }
            p += 1;
        }
        None
    }

    fn assert_same_as_byte_by_byte(d: &[u8]) {
        for from in 0..=d.len() + 1 {
            assert_eq!(
                find_start_code_prefix(d, from),
                find_start_code_prefix_byte_by_byte(d, from),
                "from {from} in {d:02x?}"
            );
        }
    }

    #[test]
    fn find_start_code_prefix_matches_byte_by_byte_scan() {
        let fixed: [&[u8]; 13] = [
            b"",
            b"\x01",
            b"\x00\x00\x01",
            b"\x00\x00\x01\x09",
            b"\x00\x00\x00\x01\x67\x42\x00\x00\x01\x68",
            b"\x01\x00\x00\x01\x41",
            b"\x00\x01\x00\x00\x01\x00\x00\x01\x65",
            b"\x00\x00\x01\x00\x00\x01",
            b"\x00\x00\x00\x00\x00\x01\x06\x00\x00",
            b"\x00\x00\x01\x01\x01\x00\x00\x01\x01",
            b"\x00\x00\x02\x00\x00\x01\x09\x10\x00\x00\x00",
            b"\x01\x01\x01\x00\x01\x00\x00",
            b"\x09\x00\x00\x01\x00\x00\x00\x01\x00\x00\x01",
        ];
        for d in fixed {
            assert_same_as_byte_by_byte(d);
        }
        // xorshift64 runs weighted towards the bytes a prefix is made of, so
        // prefixes, near misses and overlapping runs are common.
        let mut seed = 0x9e37_79b9_7f4a_7c15u64;
        let mut rnd = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        for _ in 0..5_000 {
            let len = (rnd() % 96) as usize;
            let d: Vec<u8> = (0..len)
                .map(|_| match rnd() % 8 {
                    0..=3 => 0,
                    4 | 5 => 1,
                    _ => rnd() as u8,
                })
                .collect();
            assert_same_as_byte_by_byte(&d);
        }
    }

    /// A 4 MiB buffer of non-zero bytes with one start code at its very end:
    /// the scan must walk the whole buffer and return that position. The
    /// per-byte search this replaced and the `memchr` search must agree here,
    /// so correctness at size does not depend on which one is compiled.
    #[test]
    fn finds_start_code_at_end_of_four_mib_buffer() {
        let size = 4 * 1024 * 1024;
        let mut data = vec![0xFFu8; size];
        data[size - 3..].copy_from_slice(&[0, 0, 1]);
        assert_eq!(find_start_code_prefix(&data, 0), Some(size - 3));
        assert_eq!(start_code_positions(&data), vec![size - 3]);
        assert_eq!(
            find_start_code_prefix_byte_by_byte(&data, 0),
            Some(size - 3)
        );
    }

    #[test]
    fn splits_mixed_start_codes_and_strips_trailing_zeros() {
        // 4-byte SC, NAL "A" (0x67 SPS-ish), 3-byte SC, NAL "B" with an embedded
        // emulation triplet 00 00 03 that must be preserved, plus trailing zeros.
        let annexb = [
            0x00, 0x00, 0x00, 0x01, 0x67, 0x42,
            0x00, // NAL A = [67 42] (trailing 00 stripped)
            0x00, 0x00, 0x01, 0x65, 0x00, 0x00, 0x03, 0x88, 0x00,
            0x00, // NAL B = [65 00 00 03 88] (trailing 00 00 stripped)
        ];
        let nals: Vec<&[u8]> = iter_annexb_nals(&annexb).collect();
        assert_eq!(nals.len(), 2);
        assert_eq!(nals[0], &[0x67, 0x42]);
        assert_eq!(nals[1], &[0x65, 0x00, 0x00, 0x03, 0x88]);
    }

    #[test]
    fn annexb_to_length_prefixed_bijection() {
        let annexb = [
            0x00, 0x00, 0x00, 0x01, 0x67, 0x42, 0x00, 0x00, 0x00, 0x01, 0x65, 0x88, 0x99,
        ];
        let lp = annexb_to_length_prefixed(&annexb);
        // [0,0,0,2, 67,42, 0,0,0,2, 65,88,99]? second NAL is 65 88 99 = len 3
        assert_eq!(&lp[0..4], &2u32.to_be_bytes());
        assert_eq!(&lp[4..6], &[0x67, 0x42]);
        assert_eq!(&lp[6..10], &3u32.to_be_bytes());
        assert_eq!(&lp[10..13], &[0x65, 0x88, 0x99]);

        // length → annexb → length is byte-identical (canonical form).
        let back = length_prefixed_to_annexb(&lp).unwrap();
        let lp2 = annexb_to_length_prefixed(&back);
        assert_eq!(lp, lp2, "length↔annexb round-trip must be canonical");
    }

    #[test]
    fn length_prefixed_rejects_overrun() {
        // Declares a 99-byte NAL in a 6-byte buffer.
        let lp = [0x00, 0x00, 0x00, 0x63, 0xAA, 0xBB];
        assert!(matches!(
            iter_length_prefixed_nals(&lp),
            Err(crate::error::Error::BufferTooShort(..))
        ));
    }

    /// A maximal (`0xFFFFFFFF`) declared NAL length must be rejected cleanly,
    /// never panic. This is the input that wraps `start + len` on a 32-bit
    /// `usize` — where the wrapped `end` slips under the `end > lp.len()` guard
    /// and panics on `&lp[start..end]` — hence the `checked_add` in
    /// [`iter_length_prefixed_nals`]. Reached from
    /// `cenc_encrypt::nal_subsamples` on caller-supplied sample data, so the
    /// input is untrusted. On a 64-bit target the addition cannot wrap and this
    /// exercises the plain overrun guard; the behaviour asserted (an error, no
    /// panic) is the same on both.
    #[test]
    fn length_prefixed_rejects_maximal_declared_length() {
        let lp = [0xFF, 0xFF, 0xFF, 0xFF, 0xAA, 0xBB];
        let err = iter_length_prefixed_nals(&lp).expect_err("must not be accepted");
        assert!(matches!(err, Error::BufferTooShort(..)), "{err:?}");
    }

    /// The same maximal length at a nonzero offset (after one well-formed NAL),
    /// so `start` is not 0 when the addition is checked.
    #[test]
    fn length_prefixed_rejects_maximal_declared_length_mid_buffer() {
        let lp = [
            0x00, 0x00, 0x00, 0x01, 0x67, // one 1-byte NAL
            0xFF, 0xFF, 0xFF, 0xFF, 0xAA, // then a maximal length prefix
        ];
        assert!(matches!(
            iter_length_prefixed_nals(&lp),
            Err(crate::error::Error::BufferTooShort(..))
        ));
    }

    /// r04-W4: a long run of back-to-back start codes (all empty NALs) must be
    /// skipped iteratively. Unfixed, `next()` recursed once per empty NAL, so a
    /// hostile Annex B PES drained via `annexb_to_length_prefixed` could
    /// overflow the stack (uncatchable) rather than return.
    #[test]
    fn run_of_empty_nals_does_not_recurse() {
        let mut data = Vec::new();
        for _ in 0..200_000 {
            data.extend_from_slice(&[0x00, 0x00, 0x01]);
        }
        data.extend_from_slice(&[0x00, 0x00, 0x01, 0x65, 0x88]);
        assert_eq!(iter_annexb_nals(&data).count(), 1);
        assert_eq!(annexb_to_length_prefixed(&data).len(), 4 + 2);
    }

    /// r04-W43: a 2-byte-length access unit is rewritten to 4-byte prefixes;
    /// the NAL bodies and their order are preserved exactly. A 2-byte-length
    /// prefix of `0x0003` followed by `AA BB CC`, then `0x0002` + `DD EE`.
    #[test]
    fn normalise_two_byte_lengths_to_four() {
        let au = [0x00, 0x03, 0xAA, 0xBB, 0xCC, 0x00, 0x02, 0xDD, 0xEE];
        let out = normalise_nal_length_size(&au, 2).expect("2-byte AU normalises");
        assert_eq!(
            &*out,
            [
                0x00, 0x00, 0x00, 0x03, 0xAA, 0xBB, 0xCC, // NAL 1
                0x00, 0x00, 0x00, 0x02, 0xDD, 0xEE, // NAL 2
            ]
        );
        // And the result is what the fixed-4-byte reader sees.
        assert_eq!(iter_length_prefixed_nals(&out).unwrap().len(), 2);
    }

    /// A 3-byte length-prefix source is rejected: ISO/IEC 14496-15:2017 §5.3.3.1.3
    /// defines `lengthSizeMinusOne` 0/1/3 (1/2/4-byte) and reserves the value 2,
    /// so a 3-byte length has no defined meaning and must not be guessed at.
    #[test]
    fn normalise_three_byte_lengths_is_rejected() {
        let au = [0x00, 0x00, 0x04, 0xAA, 0xBB, 0xCC, 0xDD];
        assert!(matches!(
            normalise_nal_length_size(&au, 3),
            Err(Error::InvalidValue(InvalidValue {
                field: "NAL length size",
                value: 3,
                ..
            }))
        ));
    }

    /// A 1-byte length-prefix source (`lengthSizeMinusOne = 0`).
    #[test]
    fn normalise_one_byte_lengths_to_four() {
        let au = [0x02, 0xAA, 0xBB];
        let out = normalise_nal_length_size(&au, 1).expect("1-byte AU normalises");
        assert_eq!(&*out, [0x00, 0x00, 0x00, 0x02, 0xAA, 0xBB]);
    }

    /// A 4-byte source is returned byte-identical, but its framing is still
    /// validated: a declared length past the buffer is an error even at the
    /// canonical size, so an `Ok` always means a well-formed access unit.
    #[test]
    fn normalise_four_byte_validates_framing() {
        let well_formed = [0x00, 0x00, 0x00, 0x02, 0xAA, 0xBB];
        let out = normalise_nal_length_size(&well_formed, 4).unwrap();
        assert_eq!(&*out, well_formed);
        assert!(
            matches!(&out, Cow::Borrowed(borrowed) if core::ptr::eq(*borrowed, &well_formed[..])),
            "a canonical access unit is borrowed, not copied"
        );
        // Declared length 0xFFFF with only 3 bytes present.
        assert!(matches!(
            normalise_nal_length_size(&[0x00, 0x00, 0xFF, 0xFF, 0xAA], 4),
            Err(Error::BufferTooShort(..))
        ));
        // A truncated prefix (fewer than 4 bytes at the tail).
        assert!(matches!(
            normalise_nal_length_size(&[0x00, 0x00, 0x00, 0x01, 0xAA, 0x00, 0x00], 4),
            Err(Error::BufferTooShort(..))
        ));
    }

    /// Hostile input: an out-of-range length size, a truncated prefix, and a
    /// declared length past the buffer are each `Err`, never a panic.
    #[test]
    fn normalise_rejects_hostile_input() {
        assert!(matches!(
            normalise_nal_length_size(&[0x00], 0),
            Err(crate::error::Error::InvalidValue(..))
        ));
        assert!(matches!(
            normalise_nal_length_size(&[0x00], 5),
            Err(crate::error::Error::InvalidValue(..))
        ));
        // Truncated 2-byte prefix (a lone byte).
        assert!(matches!(
            normalise_nal_length_size(&[0x00], 2),
            Err(crate::error::Error::BufferTooShort(..))
        ));
        // Declared length 0xFFFF far past the buffer.
        assert!(matches!(
            normalise_nal_length_size(&[0xFF, 0xFF, 0xAA], 2),
            Err(crate::error::Error::BufferTooShort(..))
        ));
        // A zero-length NAL is legal framing (an empty NAL), not an error.
        let out = normalise_nal_length_size(&[0x00, 0x00], 2).unwrap();
        assert_eq!(&*out, [0x00, 0x00, 0x00, 0x00]);
    }

    /// `iter_length_prefixed_nals_with` accepts only 1, 2 and 4 (3 is reserved
    /// by §5.3.3).
    #[test]
    fn iter_length_prefixed_with_rejects_bad_size() {
        assert!(matches!(
            iter_length_prefixed_nals_with(&[0x00], 0),
            Err(crate::error::Error::InvalidValue(..))
        ));
        assert!(matches!(
            iter_length_prefixed_nals_with(&[0x00], 3),
            Err(crate::error::Error::InvalidValue(..))
        ));
        assert!(matches!(
            iter_length_prefixed_nals_with(&[0x00], 5),
            Err(crate::error::Error::InvalidValue(..))
        ));
        // The three defined sizes are all accepted.
        for size in VALID_NAL_LENGTH_SIZES {
            assert!(iter_length_prefixed_nals_with(&[], size).is_ok());
        }
    }

    /// The eager Vec-of-positions iterator the lazy walker replaced, kept as
    /// an executable oracle for the NAL slices it yielded.
    fn oracle_nals(data: &[u8]) -> Vec<&[u8]> {
        let positions = start_code_positions(data);
        let mut nals = Vec::new();
        for (idx, &position) in positions.iter().enumerate() {
            let start = position + START_CODE_PREFIX_LEN;
            let end = positions.get(idx + 1).copied().unwrap_or(data.len());
            let mut slice = &data[start..end];
            while let Some((&0, rest)) = slice.split_last() {
                slice = rest;
            }
            if !slice.is_empty() {
                nals.push(slice);
            }
        }
        nals
    }

    #[test]
    fn lazy_annexb_iter_matches_eager_oracle_and_converter_visits_once() {
        let mut state = 0xD1B5_4A32_D192_ED03u64;
        let mut next = || {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            state
        };
        let mut inputs: Vec<Vec<u8>> = vec![
            Vec::new(),
            vec![0x00, 0x00, 0x01],
            vec![0x00, 0x00, 0x01, 0x65, 0x00, 0x00],
            vec![0x00, 0x00, 0x01, 0x00, 0x00, 0x01, 0x41],
            vec![0x00, 0x00, 0x00, 0x01, 0x65, 0x01, 0x00, 0x00, 0x01, 0x41],
        ];
        for _ in 0..256 {
            let len = (next() % 64) as usize;
            let mut data = Vec::with_capacity(len + 12);
            for _ in 0..(len + 12) {
                let byte = (next() & 0xFF) as u8;
                data.push(byte);
            }
            // Plant start codes, including adjacent and overlapping ones.
            for _ in 0..4 {
                let at = (next() as usize) % data.len();
                if at + 3 <= data.len() {
                    data[at..at + 3].copy_from_slice(&[0, 0, 1]);
                }
            }
            inputs.push(data);
        }
        let ts = test_fixtures::read("ts/h264-aac.ts");
        let media = test_harness::collect::media_from_ts(&ts).expect("fixture demuxes");
        for track in &media.tracks {
            if !track.spec.config.is_video() {
                continue;
            }
            for sample in &track.samples {
                let au = length_prefixed_to_annexb(&sample.data).expect("length-prefixed sample");
                inputs.push(au);
            }
        }
        for data in &inputs {
            let expected = oracle_nals(data);
            let actual: Vec<&[u8]> = iter_annexb_nals(data).collect();
            assert_eq!(
                actual,
                expected,
                "NAL slices drifted for {:?}",
                &data[..data.len().min(16)]
            );
            let mut visited = Vec::new();
            let converted = annexb_to_length_prefixed_with(data, |nal| visited.push(nal));
            assert_eq!(visited, expected, "one-pass visitor drifted");
            assert_eq!(converted, annexb_to_length_prefixed(data));
            let lp = annexb_to_length_prefixed(data);
            assert_eq!(
                iter_length_prefixed_nals_iter(&lp, NAL_LENGTH_SIZE)
                    .expect("well-formed")
                    .collect::<Vec<_>>(),
                iter_length_prefixed_nals(&lp).expect("well-formed")
            );
        }
    }
}
