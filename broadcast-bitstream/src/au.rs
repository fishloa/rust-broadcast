//! Streaming Annex B byte stream → access-unit splitter — ITU-T H.264 §7.4.1.2
//! (access unit detection), ITU-T H.265 §7.4.2.4.4, ITU-T H.266 §7.4.2.4.3.
//!
//! An IP-camera SoC encoder emits a **continuous Annex B byte stream** (NAL
//! units separated by `00 00 01` start codes) with no TS/PES framing. To feed it
//! into the neutral IR one access unit (one coded picture, with its leading
//! parameter-set / SEI / AUD NALs) at a time, the byte stream has to be split at
//! access-unit boundaries incrementally, as bytes arrive.
//!
//! [`AccessUnitSplitter`] buffers pushed bytes and emits each complete access
//! unit as soon as the *next* AU's first NAL is seen (a NAL is only complete once
//! the following start code arrives, so emission always lags by one AU until
//! [`AccessUnitSplitter::finish`]). Unlike the one-shot AUD-only splitter in
//! `ps_demux`, this is public, streaming, codec-aware, and does not require the
//! stream to carry access-unit delimiters.
//!
//! ## Boundary rule
//!
//! A new access unit begins at the first of these NAL units, once the current
//! access unit already contains a VCL (coded-slice) NAL (H.264 §7.4.1.2.4):
//!
//! - an **access unit delimiter** (AVC type 9 / HEVC `AUD_NUT` 35 / VVC
//!   `AUD_NUT` 20) — by definition the first NAL of an AU;
//! - a **VCL** NAL that is the **first slice of a new picture** (AVC
//!   `first_mb_in_slice` == 0 / HEVC `first_slice_segment_in_pic_flag` == 1);
//! - any **non-VCL** NAL (SPS/PPS/VPS/SEI …) — the leading NALs of the next AU.
//!
//! The emitted AU bytes are the verbatim Annex B slice (start codes included), so
//! concatenating every emitted AU reproduces the input byte stream from its first
//! start code onward (leading bytes before the first start code are dropped, as
//! they carry no NAL). VVC first-slice detection is not implemented (its slice
//! header layout differs); VVC streams split on AUD / non-VCL boundaries only.

use alloc::collections::VecDeque;
use alloc::vec::Vec;
use broadcast_core::error::InvalidValue;

use crate::annexb::{START_CODE_PREFIX_LEN, find_start_code_prefix};
use crate::error::{Error, Result as AuResult};
use crate::findings::{Findings, ParseFinding};
use crate::nal::{NalCodec, nal_unit_type};

// ── NAL-type classification (VCL ranges + AUD), per each codec's Table 7-1 / 5 ──

/// AVC lowest VCL `nal_unit_type` (coded slice) — ITU-T H.264 Table 7-1.
const AVC_VCL_MIN: u8 = 1;
/// AVC highest VCL `nal_unit_type` (IDR slice) — ITU-T H.264 Table 7-1.
const AVC_VCL_MAX: u8 = 5;
/// AVC access-unit-delimiter `nal_unit_type` — ITU-T H.264 Table 7-1.
const AVC_AUD: u8 = 9;
/// AVC `end_of_sequence` — ITU-T H.264 Table 7-1. May trail the last VCL of an
/// access unit (H.264 §7.4.1.2.3).
const AVC_END_OF_SEQ: u8 = 10;
/// AVC `end_of_stream` — ITU-T H.264 Table 7-1; likewise a trailing NAL.
const AVC_END_OF_STREAM: u8 = 11;
/// AVC `filler_data` — ITU-T H.264 Table 7-1; likewise a trailing NAL.
const AVC_FILLER_DATA: u8 = 12;

/// HEVC highest VCL `nal_unit_type` (`RSV_VCL31`) — ITU-T H.265 Table 7-1
/// (VCL types are 0..=31).
const HEVC_VCL_MAX: u8 = 31;
/// HEVC access-unit-delimiter `nal_unit_type` (`AUD_NUT`) — ITU-T H.265 Table 7-1.
const HEVC_AUD: u8 = 35;
/// HEVC `EOS_NUT` — ITU-T H.265 Table 7-1; may trail the last VCL (H.265
/// §7.4.2.4.4).
const HEVC_EOS: u8 = 36;
/// HEVC `EOB_NUT` — ITU-T H.265 Table 7-1; likewise trailing.
const HEVC_EOB: u8 = 37;
/// HEVC `FD_NUT` (filler data) — ITU-T H.265 Table 7-1; likewise trailing.
const HEVC_FD: u8 = 38;
/// HEVC `SUFFIX_SEI_NUT` — ITU-T H.265 Table 7-1; belongs to the picture that
/// precedes it.
const HEVC_SUFFIX_SEI: u8 = 40;
/// HEVC lowest reserved non-VCL `nal_unit_type` (`RSV_NVCL45`); 45..=47 are
/// suffix-classified (H.265 §7.4.2.4.4).
const HEVC_RSV_NVCL_SUFFIX_MIN: u8 = 45;
/// HEVC highest reserved non-VCL `nal_unit_type` (`RSV_NVCL47`).
const HEVC_RSV_NVCL_SUFFIX_MAX: u8 = 47;
/// HEVC lowest unspecified `nal_unit_type` (`UNSPEC56`); 56..=63 are
/// suffix-classified when they follow a VCL (H.265 §7.4.2.4.4).
const HEVC_UNSPEC_SUFFIX_MIN: u8 = 56;

/// VVC highest VCL `nal_unit_type` (`RSV_VCL_11`) — ITU-T H.266 Table 5
/// (VCL types are 0..=11).
const VVC_VCL_MAX: u8 = 11;
/// VVC `SUFFIX_APS_NUT` — ITU-T H.266 Table 5; belongs to the preceding picture.
/// (`PREFIX_APS_NUT` 17 is deliberately absent: a prefix APS starts an AU.)
const VVC_SUFFIX_APS: u8 = 18;
/// VVC `PH_NUT` (picture header) — ITU-T H.266 Table 5.
const VVC_PH: u8 = 19;
/// VVC access-unit-delimiter `nal_unit_type` (`AUD_NUT`) — ITU-T H.266 Table 5.
const VVC_AUD: u8 = 20;
/// VVC `EOS_NUT` — ITU-T H.266 Table 5; may trail the last VCL (H.266
/// §7.4.2.4.3).
const VVC_EOS: u8 = 21;
/// VVC `EOB_NUT` — ITU-T H.266 Table 5; likewise trailing.
const VVC_EOB: u8 = 22;
/// VVC `SUFFIX_SEI_NUT` — ITU-T H.266 Table 5; belongs to the preceding picture.
/// (`PREFIX_SEI_NUT` 23 is deliberately absent: a prefix SEI starts an AU.)
const VVC_SUFFIX_SEI: u8 = 24;
/// VVC `FD_NUT` (filler data) — ITU-T H.266 Table 5; likewise trailing.
const VVC_FD: u8 = 25;
/// Top bit of the first RBSP byte, carrying the first-slice-of-picture flag.
const RBSP_TOP_BIT_MASK: u8 = 0x80;

/// NAL-header length in bytes: AVC 1, HEVC/VVC 2.
fn header_len(codec: NalCodec) -> usize {
    match codec {
        NalCodec::Avc => 1,
        NalCodec::Hevc | NalCodec::Vvc => 2,
    }
}

/// Whether `t` is a VCL (coded-slice) `nal_unit_type` for `codec`.
fn is_vcl(codec: NalCodec, t: u8) -> bool {
    match codec {
        NalCodec::Avc => (AVC_VCL_MIN..=AVC_VCL_MAX).contains(&t),
        NalCodec::Hevc => t <= HEVC_VCL_MAX,
        NalCodec::Vvc => t <= VVC_VCL_MAX,
    }
}

/// Whether `t` is the access-unit-delimiter `nal_unit_type` for `codec`.
fn is_aud(codec: NalCodec, t: u8) -> bool {
    match codec {
        NalCodec::Avc => t == AVC_AUD,
        NalCodec::Hevc => t == HEVC_AUD,
        NalCodec::Vvc => t == VVC_AUD,
    }
}

/// Whether a non-VCL `t` may **trail** the last VCL of the access unit it
/// follows, i.e. belongs to that same picture rather than starting the next one.
///
/// Without this, a trailing NAL after the last slice opens a new access unit
/// that the next AUD closes immediately, so a CBR AVC stream with filler emits
/// an alternating AU-per-picture / AU-of-filler sequence, and every HEVC suffix
/// SEI (decoded-picture-hash, …) is attributed to the *next* picture.
///
/// - H.264 §7.4.1.2.3: `end_of_sequence` (10), `end_of_stream` (11) and
///   `filler_data` (12) are the trailing non-VCL NALs.
/// - H.265 §7.4.2.4.4: `EOS_NUT` (36), `EOB_NUT` (37), `FD_NUT` (38),
///   `SUFFIX_SEI_NUT` (40), `RSV_NVCL45..47` and `UNSPEC56..63`.
/// - H.266 §7.4.2.4.3: `EOS_NUT` (21), `EOB_NUT` (22), `SUFFIX_APS_NUT` (18),
///   `SUFFIX_SEI_NUT` (24) and `FD_NUT` (25). VVC's prefix/suffix APS and SEI
///   are *both* explicitly allowed after a VCL, so the two prefix types
///   (`PREFIX_APS_NUT` 17, `PREFIX_SEI_NUT` 23) are excluded here — they always
///   begin an access unit.
fn is_suffix(codec: NalCodec, t: u8) -> bool {
    match codec {
        NalCodec::Avc => matches!(t, AVC_END_OF_SEQ | AVC_END_OF_STREAM | AVC_FILLER_DATA),
        NalCodec::Hevc => {
            matches!(t, HEVC_EOS | HEVC_EOB | HEVC_FD | HEVC_SUFFIX_SEI)
                || (HEVC_RSV_NVCL_SUFFIX_MIN..=HEVC_RSV_NVCL_SUFFIX_MAX).contains(&t)
                || t >= HEVC_UNSPEC_SUFFIX_MIN
        }
        NalCodec::Vvc => matches!(
            t,
            VVC_EOS | VVC_EOB | VVC_SUFFIX_APS | VVC_SUFFIX_SEI | VVC_FD
        ),
    }
}

/// Whether a VCL NAL is the first slice of a new coded picture.
///
/// AVC `first_mb_in_slice` is the leading `ue(v)` of the slice header; value 0
/// (a new picture's first slice) encodes as a single `1` bit, so it is the top
/// bit of the first RBSP byte. HEVC `first_slice_segment_in_pic_flag` is the
/// leading `u(1)` of the slice-segment header — likewise the top bit of the
/// first RBSP byte. VVC has no first-slice flag: a VCL NAL is the first VCL
/// NAL unit of a picture when `sh_picture_header_in_slice_header_flag` is 1
/// (the leading `u(1)` of the slice header, the top bit of the first RBSP
/// byte) or when it is the first VCL NAL unit that follows a picture header
/// NAL unit, ITU-T H.266 §7.4.2.4.4 (`picture_header_since_vcl` says a
/// `PH_NUT` was seen since the last VCL NAL unit of the stream).
fn first_slice_of_picture(
    codec: NalCodec,
    nal_body: &[u8],
    picture_header_since_vcl: bool,
) -> bool {
    let hl = header_len(codec);
    match codec {
        NalCodec::Avc | NalCodec::Hevc => {
            nal_body.get(hl).is_some_and(|b| b & RBSP_TOP_BIT_MASK != 0)
        }
        NalCodec::Vvc => {
            nal_body.get(hl).is_some_and(|b| b & RBSP_TOP_BIT_MASK != 0) || picture_header_since_vcl
        }
    }
}

// ── start-code scanning ────────────────────────────────────────────────────────

/// First-byte offset of the first NAL in `data`: the position of a `00 00 01`
/// code pulled back over any immediately-preceding `zero_byte`s (which belong to
/// that NAL). `None` when `data` holds no start code.
pub fn first_nal_start(data: &[u8]) -> Option<usize> {
    let p = find_start_code_prefix(data, 0)?;
    let mut s = p;
    while s > 0 && data[s - 1] == 0 {
        s -= 1;
    }
    Some(s)
}

// ── the splitter ───────────────────────────────────────────────────────────────

/// Incremental Annex B → access-unit splitter (see [module docs](self)).
///
/// Push bytes with [`push`](Self::push); drain completed access units with
/// [`pop`](Self::pop). Call [`finish`](Self::finish) at end of stream to complete
/// the trailing NAL and flush the final access unit.
#[non_exhaustive]
pub struct AccessUnitSplitter {
    codec: NalCodec,
    /// Caller-supplied bound on one still-open NAL and one assembled access
    /// unit.
    max_open_nal_bytes: usize,
    /// Unconsumed Annex B bytes; begins at a start code once primed.
    buf: Vec<u8>,
    /// Whether the first start code has been located (leading junk dropped).
    primed: bool,
    /// Stream offset of the first start code, once located.
    first_start: Option<usize>,
    /// Leading junk bytes already dropped before the first start code; the
    /// finding and the reported offset include them.
    leading_dropped: usize,
    /// Dropped zero bytes immediately before the retained tail. They are
    /// restored when those zeros turn out to be a start code's `zero_byte`s.
    dropped_zeros: usize,
    /// Start-code scan cursor into `buf` (r04-W3): positions below it have
    /// already been proven not to begin a start code, so a push only walks the
    /// new bytes (plus the last 2, where a split start code can complete).
    scanned: usize,
    /// Bytes of the access unit currently being assembled (Annex B, verbatim).
    /// Its capacity is reused after an AU is emitted.
    au: Vec<u8>,
    /// Whether `au` already contains a VCL NAL.
    au_has_vcl: bool,
    /// Whether a VVC picture header NAL unit (`PH_NUT`) was seen since the
    /// last VCL NAL unit of the stream.
    vvc_picture_header_since_vcl: bool,
    /// Start-code offsets and AU boundaries reused across scans.
    starts: Vec<usize>,
    boundaries: Vec<usize>,
    /// Completed access units awaiting [`pop`](Self::pop).
    ready: VecDeque<Vec<u8>>,
    /// Structures this splitter could not delimit (leading junk, a NAL too
    /// short to carry a header). Drained by [`take_findings`](Self::take_findings).
    findings: Findings,
    /// Total bytes walked by the start-code scan, across every `push`.
    ///
    /// Present only in test builds, where it pins the r04-W3 guarantee: the
    /// scan is O(bytes fed), never O(pushes x bytes buffered).
    #[cfg(test)]
    scanned_bytes: usize,
}

impl AccessUnitSplitter {
    /// Create a splitter for `codec` that rejects a still-open NAL, or an
    /// assembled access unit, larger than `max_open_nal_bytes`.
    ///
    /// A NAL only completes when the *next* start code arrives, so a stream
    /// that never emits one — or one whose declared picture runs to gigabytes
    /// — would otherwise grow without bound. The bound is the caller's; a
    /// conformant stream never reaches one chosen above the largest real coded
    /// picture.
    pub fn new(codec: NalCodec, max_open_nal_bytes: usize) -> Self {
        Self {
            codec,
            max_open_nal_bytes,
            buf: Vec::new(),
            primed: false,
            first_start: None,
            leading_dropped: 0,
            dropped_zeros: 0,
            scanned: 0,
            au: Vec::new(),
            au_has_vcl: false,
            vvc_picture_header_since_vcl: false,
            starts: Vec::new(),
            boundaries: Vec::new(),
            ready: VecDeque::new(),
            findings: Findings::new(),
            #[cfg(test)]
            scanned_bytes: 0,
        }
    }

    /// Append `bytes` of the Annex B stream and split off any access units that
    /// became complete. Completed units are queued for [`pop`](Self::pop).
    pub fn push(&mut self, bytes: &[u8]) -> AuResult<()> {
        self.buf.extend_from_slice(bytes);
        self.drain_complete_nals()
    }

    /// Emit the assembled AU at its final size, keeping the working buffer and
    /// its capacity for the next one.
    fn queue_au(&mut self) {
        let finished = self.au.as_slice().to_vec();
        self.au.clear();
        self.ready.push_back(finished);
        self.au_has_vcl = false;
    }

    /// The offset, from the first byte pushed, of the first start code (with
    /// its leading zero bytes), or `None` while none has arrived. The bytes
    /// before it are the splitter's alone: a caller that needs the offset
    /// asks here instead of keeping its own copy of the prefix.
    #[must_use]
    pub fn first_start_offset(&self) -> Option<usize> {
        self.first_start
    }

    /// Pop the next completed access unit, if any.
    pub fn pop(&mut self) -> Option<Vec<u8>> {
        self.ready.pop_front()
    }

    /// The structures the splitter has skipped since the last call: leading
    /// bytes before the first start code, and a NAL too short to carry a
    /// header.
    pub fn take_findings(&mut self) -> Findings {
        core::mem::take(&mut self.findings)
    }

    /// Flush at end of stream: complete the trailing NAL and emit the final
    /// access unit. After this, [`pop`](Self::pop) drains everything remaining.
    pub fn finish(&mut self) {
        // The trailing bytes in `buf` (from the last start code) are now a
        // complete NAL — process it as one final range.
        if self.primed && !self.buf.is_empty() {
            let range = core::mem::take(&mut self.buf);
            self.process_nal(&range);
        }
        if !self.au.is_empty() {
            self.queue_au();
        }
    }

    /// Split every NAL whose following start code is already buffered, retaining
    /// the trailing (incomplete) NAL for the next push.
    ///
    /// The start-code scan resumes at [`Self::scanned`] instead of rewalking the
    /// whole buffer (r04-W3): a 1 MiB IDR fed in 1316-byte datagrams used to be
    /// rescanned ~800 times. Each complete NAL is handed to
    /// [`Self::process_nal`] as a slice of the buffer, so it is copied once, and
    /// the open tail is compacted in place.
    fn drain_complete_nals(&mut self) -> AuResult<()> {
        if !self.primed {
            let from = self.scanned.saturating_sub(START_CODE_PREFIX_LEN - 1);
            #[cfg(test)]
            {
                self.scanned_bytes += self.buf.len().saturating_sub(from);
            }
            // Search only the retained tail plus the new bytes; bytes already
            // proven not to begin a start code are never walked again, and
            // junk that cannot begin one is dropped instead of buffered.
            match find_start_code_prefix(&self.buf, from) {
                Some(prefix) => {
                    let mut first = prefix;
                    while first > 0 && self.buf[first - 1] == 0 {
                        first -= 1;
                    }
                    if first > 0 {
                        self.buf.drain(..first);
                    }
                    let mut skipped = self.leading_dropped + first;
                    if self.dropped_zeros > 0 && first == 0 && self.buf.first() == Some(&0) {
                        self.buf
                            .splice(0..0, core::iter::repeat_n(0u8, self.dropped_zeros));
                        skipped = self.leading_dropped - self.dropped_zeros;
                    }
                    if skipped > 0 {
                        self.findings.push(ParseFinding::access_unit(skipped));
                    }
                    self.primed = true;
                    self.first_start = Some(skipped);
                    self.dropped_zeros = 0;
                    self.scanned = 0;
                }
                None => {
                    // Keep only the bytes that could still begin a start code
                    // in the next push; the rest cannot affect any boundary.
                    let keep = self.buf.len().saturating_sub(START_CODE_PREFIX_LEN - 1);
                    let mut zeros = 0;
                    while zeros < keep && self.buf[keep - 1 - zeros] == 0 {
                        zeros += 1;
                    }
                    self.dropped_zeros = if zeros == keep {
                        self.dropped_zeros + keep
                    } else {
                        zeros
                    };
                    self.leading_dropped += keep;
                    self.buf.drain(..keep);
                    if self.buf.first() != Some(&0) {
                        self.dropped_zeros = 0;
                    }
                    self.scanned = self.scanned.saturating_sub(keep);
                    let fed = self.leading_dropped + self.buf.len();
                    if fed > self.max_open_nal_bytes {
                        return Err(Error::InvalidValue(InvalidValue::new(
                            "Annex B NAL",
                            fed as u64,
                            "exceeds the maximum buffered Annex B NAL/access unit size",
                        )));
                    }
                    return Ok(());
                }
            }
        }
        // Take the buffer locally so the NAL slices can be borrowed while
        // `process_nal` mutates the rest of the splitter; the retained tail is
        // compacted in place and the buffer put back, so a NAL that is still
        // open is never copied by a push that completes nothing.
        let mut buf = core::mem::take(&mut self.buf);
        let keep_from = self.scan(&buf);
        if keep_from > 0 {
            buf.drain(..keep_from);
        }
        self.buf = buf;
        // `scanned` indexes the *pre-drain* buffer, so it must move down by the
        // same amount the front was trimmed — otherwise the next push resumes
        // past the retained bytes, skips their start codes, and merges NALs
        // (losing access-unit boundaries) (r04-W3).
        self.scanned = self.scanned.saturating_sub(keep_from);
        self.check_open_nal_cap()
    }

    /// Reject a stream whose open NAL or assembled access unit has grown past
    /// the caller's bound without completing.
    fn check_open_nal_cap(&self) -> AuResult<()> {
        let max = self.max_open_nal_bytes;
        for (len, what) in [
            (self.buf.len(), "Annex B NAL"),
            (self.au.len(), "access unit"),
        ] {
            if len > max {
                return Err(Error::InvalidValue(InvalidValue::new(
                    what,
                    len as u64,
                    "exceeds the maximum buffered Annex B NAL/access unit size",
                )));
            }
        }
        Ok(())
    }

    /// Feed every complete NAL in `buf` to [`Self::process_nal`] and return the
    /// offset the caller must retain: the start of the one still-incomplete
    /// trailing NAL.
    ///
    /// `buf` must already be primed (start at a start code). The scan resumes at
    /// [`Self::scanned`], which only ever moves forward past positions already
    /// proven not to begin a start code, so the newest bytes are walked once.
    fn scan(&mut self, buf: &[u8]) -> usize {
        // Every start code ends the NAL before it; the last one opens a NAL that
        // is still incomplete.
        let mut starts = core::mem::take(&mut self.starts);
        starts.clear();
        let n = buf.len();
        let mut p = self.scanned.min(n.saturating_sub(START_CODE_PREFIX_LEN));
        #[cfg(test)]
        let scan_start = p;
        while let Some(at) = find_start_code_prefix(buf, p) {
            starts.push(at);
            p = at + START_CODE_PREFIX_LEN;
        }
        // No further prefix: every position up to `n - 2` was proven not to
        // begin one (the last two bytes may still start one on the next push).
        p = p.max(n.saturating_sub(START_CODE_PREFIX_LEN - 1));
        #[cfg(test)]
        {
            self.scanned_bytes += p.saturating_sub(scan_start);
        }
        // Positions at or past `n - 2` could still be the first two bytes of a
        // start code completed by the next push, so the cursor stops short of
        // them — but it must never move backwards.
        self.scanned = self
            .scanned
            .max(p.min(n.saturating_sub(START_CODE_PREFIX_LEN - 1)));
        if starts.is_empty() {
            self.starts = starts;
            // A single start code with nothing after it: that NAL is the whole
            // buffer, still open.
            return 0;
        }
        // Fold every NAL start back over the `zero_byte`s that belong to it.
        // Boundary 0 is the first NAL, which always begins at the buffer start
        // once primed — the scan cursor may have skipped past it, so it can
        // never be derived from `starts`.
        let mut boundaries = core::mem::take(&mut self.boundaries);
        boundaries.clear();
        boundaries.push(0);
        for &cp in &starts {
            // A start code at offset 0 is the first NAL's own code; its boundary
            // is already recorded.
            if cp == 0 {
                continue;
            }
            let mut s = cp;
            while s > 0 && buf[s - 1] == 0 {
                s -= 1;
            }
            boundaries.push(s);
        }
        // Every boundary but the last ends a complete NAL.
        for i in 0..boundaries.len() - 1 {
            self.process_nal(&buf[boundaries[i]..boundaries[i + 1]]);
        }
        let keep_from = boundaries[boundaries.len() - 1];
        self.starts = starts;
        self.boundaries = boundaries;
        keep_from
    }

    /// Classify one complete Annex B NAL (start code included) and either append
    /// it to the current access unit or start a new one.
    fn process_nal(&mut self, nal_with_code: &[u8]) {
        // NAL body begins after the start code (any leading zeros + `00 00 01`);
        // classification only reads the header bytes at its front.
        let body = &nal_with_code[start_code_len(nal_with_code)..];
        let Some(t) = nal_unit_type(self.codec, body) else {
            // Too short to carry a NAL header — attach to the current AU verbatim
            // (nothing is skipped, so there is nothing to report).
            self.au.extend_from_slice(nal_with_code);
            return;
        };

        let vcl = is_vcl(self.codec, t);
        let starts_new_au = if is_aud(self.codec, t) {
            true
        } else if vcl {
            self.au_has_vcl
                && first_slice_of_picture(self.codec, body, self.vvc_picture_header_since_vcl)
        } else {
            // A trailing non-VCL NAL (filler, suffix SEI, EOS/EOB) still belongs
            // to the picture whose VCL precedes it (r04-W2); only a genuine
            // prefix NAL starts the next access unit.
            self.au_has_vcl && !is_suffix(self.codec, t)
        };

        if starts_new_au && !self.au.is_empty() {
            self.queue_au();
        }
        self.au.extend_from_slice(nal_with_code);
        if vcl {
            self.au_has_vcl = true;
            self.vvc_picture_header_since_vcl = false;
        } else if self.codec == NalCodec::Vvc && t == VVC_PH {
            self.vvc_picture_header_since_vcl = true;
        }
    }
}

/// Length of the start-code prefix at the front of `nal_with_code` (any number
/// of leading `zero_byte`s followed by `00 00 01`): the offset of the first NAL
/// header byte. Falls back to the full length if no `00 00 01` is present.
fn start_code_len(nal_with_code: &[u8]) -> usize {
    find_start_code_prefix(nal_with_code, 0)
        .map_or(nal_with_code.len(), |i| i + START_CODE_PREFIX_LEN)
}

/// Split a complete Annex B byte stream into access units in one call.
///
/// Convenience wrapper over [`AccessUnitSplitter`] for a buffer already held in
/// full (feeds it, finishes, and collects every access unit).
pub fn split_access_units(codec: NalCodec, annexb: &[u8], findings: &mut Findings) -> Vec<Vec<u8>> {
    let mut s = AccessUnitSplitter::new(codec, annexb.len());
    // The one-shot convenience wrapper has no way to surface a mid-stream
    // error, and its buffer is the caller's whole stream; stop the feed on an
    // error and still flush what was assembled.
    if s.push(annexb).is_err() {
        return Vec::new();
    }
    s.finish();
    findings.absorb(s.take_findings());
    let mut out = Vec::new();
    while let Some(au) = s.pop() {
        out.push(au);
    }
    out
}

#[cfg(test)]
mod tests {
    use broadcast_core::error::InvalidValue;

    use super::*;
    use alloc::vec;

    /// The cap `transmux`'s program-stream demuxer passes today.
    const TEST_CAP: usize = 64 * 1024 * 1024;

    #[test]
    fn the_first_start_offset_counts_the_junk_and_the_zero_prefix() {
        let mut splitter = AccessUnitSplitter::new(NalCodec::Avc, usize::MAX);
        assert_eq!(splitter.first_start_offset(), None);
        splitter.push(&[0xAA; 5]).expect("junk");
        assert_eq!(splitter.first_start_offset(), None);
        splitter.push(&avc_sps()).expect("sps");
        assert_eq!(splitter.first_start_offset(), Some(5));

        let mut aligned = AccessUnitSplitter::new(NalCodec::Avc, usize::MAX);
        aligned.push(&avc_sps()).expect("sps");
        assert_eq!(aligned.first_start_offset(), Some(0));
    }

    // Realistic-ish NAL headers. AVC: [type], first RBSP byte encodes
    // first_mb_in_slice (0x80 → ==0). HEVC: [type<<1, layer/tid], then RBSP.
    fn avc_sps() -> Vec<u8> {
        vec![0x00, 0x00, 0x00, 0x01, 0x67, 0x42, 0x00, 0x1e]
    }
    fn avc_pps() -> Vec<u8> {
        vec![0x00, 0x00, 0x00, 0x01, 0x68, 0xce, 0x38, 0x80]
    }
    fn avc_aud() -> Vec<u8> {
        vec![0x00, 0x00, 0x00, 0x01, 0x09, 0xf0]
    }
    /// IDR slice, first_mb_in_slice==0 (top bit of byte after header set).
    fn avc_idr_first() -> Vec<u8> {
        vec![0x00, 0x00, 0x01, 0x65, 0x88, 0x84, 0x00]
    }
    /// Non-IDR slice, first_mb_in_slice==0.
    fn avc_p_first() -> Vec<u8> {
        vec![0x00, 0x00, 0x01, 0x41, 0x9a, 0x00]
    }
    /// Non-IDR slice, first_mb_in_slice != 0 (top bit clear → continuation).
    fn avc_p_cont() -> Vec<u8> {
        vec![0x00, 0x00, 0x01, 0x41, 0x00, 0x11]
    }
    /// HEVC NAL: byte 0 = `type << 1`, byte 1 = layer/tid `0x01`, then the
    /// first RBSP byte carrying `first_slice_segment_in_pic_flag`.
    fn hevc_nal(t: u8, first_slice: bool) -> Vec<u8> {
        let rbsp = if first_slice { 0x80 } else { 0x00 };
        vec![0x00, 0x00, 0x00, 0x01, t << 1, 0x01, rbsp]
    }
    /// VVC NAL: `nal_unit_type` is `byte1[7:3]`; byte 0 carries layer id 0.
    fn vvc_nal(t: u8) -> Vec<u8> {
        vec![0x00, 0x00, 0x00, 0x01, 0x00, t << 3, 0x00]
    }

    fn concat(parts: &[Vec<u8>]) -> Vec<u8> {
        let mut v = Vec::new();
        for p in parts {
            v.extend_from_slice(p);
        }
        v
    }

    #[test]
    fn splits_aud_delimited_stream() {
        // AU1: AUD SPS PPS IDR ; AU2: AUD P
        let stream = concat(&[
            avc_aud(),
            avc_sps(),
            avc_pps(),
            avc_idr_first(),
            avc_aud(),
            avc_p_first(),
        ]);
        let aus = split_access_units(NalCodec::Avc, &stream, &mut Findings::new());
        assert_eq!(aus.len(), 2, "two AUDs → two access units");
        assert_eq!(concat(&aus), stream, "AU concatenation is byte-exact");
    }

    #[test]
    fn splits_audless_stream_on_first_slice_and_config() {
        // No AUDs. AU1: SPS PPS IDR ; AU2: P(first) ; AU3: P(first)
        let stream = concat(&[
            avc_sps(),
            avc_pps(),
            avc_idr_first(),
            avc_p_first(),
            avc_p_first(),
        ]);
        let aus = split_access_units(NalCodec::Avc, &stream, &mut Findings::new());
        assert_eq!(aus.len(), 3);
        assert_eq!(concat(&aus), stream);
        // First AU carries the parameter sets.
        assert!(aus[0].windows(1).any(|b| b[0] == 0x67));
    }

    #[test]
    fn multi_slice_picture_stays_one_au() {
        // One picture split into two slices: first_mb==0 then first_mb!=0.
        let stream = concat(&[avc_sps(), avc_idr_first(), avc_p_cont()]);
        // Note: avc_p_cont has first_mb!=0, so it must NOT open a new AU.
        let aus = split_access_units(NalCodec::Avc, &stream, &mut Findings::new());
        assert_eq!(aus.len(), 1, "continuation slice stays in the same AU");
        assert_eq!(concat(&aus), stream);
    }

    #[test]
    fn streaming_matches_whole_buffer_at_every_split_point() {
        let stream = concat(&[
            avc_aud(),
            avc_sps(),
            avc_pps(),
            avc_idr_first(),
            avc_aud(),
            avc_p_first(),
            avc_p_cont(),
            avc_aud(),
            avc_p_first(),
        ]);
        let whole = split_access_units(NalCodec::Avc, &stream, &mut Findings::new());
        // Feed one byte at a time — the hardest chunk boundary case.
        let mut s = AccessUnitSplitter::new(NalCodec::Avc, usize::MAX);
        let mut chunked = Vec::new();
        for &b in &stream {
            s.push(&[b]).unwrap();
            while let Some(au) = s.pop() {
                chunked.push(au);
            }
        }
        s.finish();
        while let Some(au) = s.pop() {
            chunked.push(au);
        }
        assert_eq!(chunked, whole, "byte-by-byte streaming == whole-buffer");
        assert_eq!(concat(&chunked), stream);
    }

    #[test]
    fn hevc_aud_boundaries() {
        // HEVC AUD_NUT=35 → (35<<1)=0x46 ; VPS=32→0x40 ; IDR_W_RADL=19→0x26.
        let aud = vec![0x00u8, 0x00, 0x00, 0x01, 0x46, 0x01, 0x50];
        let vps = vec![0x00u8, 0x00, 0x00, 0x01, 0x40, 0x01, 0x0c];
        let idr = vec![0x00u8, 0x00, 0x01, 0x26, 0x01, 0x80]; // first_slice=1 (0x80)
        let stream = concat(&[aud.clone(), vps, idr, aud]);
        let aus = split_access_units(NalCodec::Hevc, &stream, &mut Findings::new());
        assert_eq!(aus.len(), 2);
        assert_eq!(concat(&aus), stream);
    }

    #[test]
    fn leading_junk_before_first_start_code_is_dropped() {
        let mut stream = vec![0xaa, 0xbb, 0xcc];
        stream.extend_from_slice(&concat(&[avc_aud(), avc_idr_first()]));
        let aus = split_access_units(NalCodec::Avc, &stream, &mut Findings::new());
        assert_eq!(aus.len(), 1);
        // Junk dropped: AU begins at the first start code.
        assert_eq!(&aus[0][..4], &[0x00, 0x00, 0x00, 0x01]);
    }

    /// r04-W2: H.264 §7.4.1.2.3 lets `filler_data` (12), `end_of_sequence` (10)
    /// and `end_of_stream` (11) trail the last VCL of the *same* access unit.
    /// Unfixed, each opened a new AU that the next AUD closed at once, so a CBR
    /// stream produced an alternating picture-AU / filler-AU sequence and every
    /// second AU carried no coded slice.
    #[test]
    fn avc_filler_and_eos_trail_their_picture() {
        let filler = vec![0x00u8, 0x00, 0x00, 0x01, 0x0c, 0xff, 0x80];
        let eos = vec![0x00u8, 0x00, 0x00, 0x01, 0x0a];
        let stream = concat(&[
            avc_aud(),
            avc_idr_first(),
            filler.clone(),
            eos,
            avc_aud(),
            avc_p_first(),
            filler,
        ]);
        let aus = split_access_units(NalCodec::Avc, &stream, &mut Findings::new());
        assert_eq!(aus.len(), 2, "filler/EOS must not open an access unit");
        assert_eq!(concat(&aus), stream, "concatenation stays byte-exact");
        // Every emitted AU carries a coded slice (the pre-fix output alternated).
        for au in &aus {
            assert!(
                contains_nal_type(au, NalCodec::Avc, &[1, 5]),
                "each AU must contain a VCL NAL"
            );
        }
    }

    /// r04-W2 (HEVC §7.4.2.4.4): suffix SEI (40), FD (38), EOS/EOB (36/37) and
    /// the reserved/unspecified suffix ranges belong to the picture before them.
    /// Unfixed, a decoded-picture-hash suffix SEI was attributed to the *next*
    /// picture.
    #[test]
    fn hevc_suffix_nals_trail_their_picture() {
        let aud = vec![0x00u8, 0x00, 0x00, 0x01, 0x46, 0x01, 0x50];
        let idr = vec![0x00u8, 0x00, 0x01, 0x26, 0x01, 0x80]; // first_slice_segment=1
        let p = vec![0x00u8, 0x00, 0x01, 0x02, 0x01, 0x00]; // TRAIL_R, first slice (0x00)
        // SUFFIX_SEI_NUT = 40 → (40<<1) = 0x50.
        let suffix_sei = vec![0x00u8, 0x00, 0x00, 0x01, 0x50, 0x01, 0xaa];
        // FD_NUT = 38 → 0x4c.
        let fd = vec![0x00u8, 0x00, 0x00, 0x01, 0x4c, 0x01, 0xff];
        // PREFIX_SEI_NUT = 39 → 0x4e; still starts the next AU.
        let prefix_sei = vec![0x00u8, 0x00, 0x00, 0x01, 0x4e, 0x01, 0xbb];
        // RSV_NVCL45 = 45 → 0x5a and RSV_NVCL47 = 47 → 0x5e are suffix-classified.
        let rsv45 = vec![0x00u8, 0x00, 0x00, 0x01, 0x5a, 0x01, 0x45];
        let rsv47 = vec![0x00u8, 0x00, 0x00, 0x01, 0x5e, 0x01, 0x47];
        // UNSPEC56 = 56 → 0x70 and UNSPEC63 = 63 → 0x7e likewise trail a picture.
        let unspec56 = vec![0x00u8, 0x00, 0x00, 0x01, 0x70, 0x01, 0x56];
        let unspec63 = vec![0x00u8, 0x00, 0x00, 0x01, 0x7e, 0x01, 0x63];
        // RSV_NVCL41 = 41 → 0x52 is prefix-class: it starts the next AU.
        let rsv41 = vec![0x00u8, 0x00, 0x00, 0x01, 0x52, 0x01, 0x41];
        let stream = concat(&[
            aud.clone(),
            idr,
            suffix_sei,
            fd,
            rsv45,
            rsv47,
            unspec56,
            unspec63,
            rsv41,
            prefix_sei,
            p,
            aud,
        ]);
        let aus = split_access_units(NalCodec::Hevc, &stream, &mut Findings::new());
        // AU 1 = picture + every suffix NAL; AU 2 = the prefix-class NALs and
        // the next slice; AU 3 = the trailing AUD alone.
        assert_eq!(
            aus.len(),
            3,
            "only the prefix-class NALs start the second AU"
        );
        assert_eq!(concat(&aus), stream);
        // The first AU ends with the reserved/unspecified suffix NALs.
        let first = &aus[0];
        assert_eq!(
            &first[first.len() - 28..],
            &[
                0x00, 0x00, 0x00, 0x01, 0x5a, 0x01, 0x45, // RSV_NVCL45
                0x00, 0x00, 0x00, 0x01, 0x5e, 0x01, 0x47, // RSV_NVCL47
                0x00, 0x00, 0x00, 0x01, 0x70, 0x01, 0x56, // UNSPEC56
                0x00, 0x00, 0x00, 0x01, 0x7e, 0x01, 0x63, // UNSPEC63
            ][..]
        );
        assert!(contains_nal_type(
            first,
            NalCodec::Hevc,
            &[38, 40, 45, 47, 56, 63]
        ));
        assert!(contains_nal_type(&aus[1], NalCodec::Hevc, &[2, 39, 41]));
    }

    /// Whether `annexb` holds a NAL whose type is one of `types`.
    fn contains_nal_type(annexb: &[u8], codec: NalCodec, types: &[u8]) -> bool {
        for (i, w) in annexb.windows(3).enumerate() {
            if w == [0x00, 0x00, 0x01] {
                let body = &annexb[i + 3..];
                if let Some(t) = nal_unit_type(codec, body)
                    && types.contains(&t)
                {
                    return true;
                }
            }
        }
        false
    }

    /// r04-W3 regression: `scanned` is an offset into the *pre-drain* buffer, so
    /// after `drain_complete_nals` trims `keep_from` bytes off the front it must
    /// be rebased by the same amount. Unfixed, the cursor pointed past the
    /// retained bytes, the next push skipped the start codes in them, and NALs
    /// merged — losing access-unit boundaries.
    ///
    /// The stream is shaped so the bug bites: each AU's *last* NAL is long, so
    /// every drain leaves a large tail and the stale cursor is far too big.
    #[test]
    fn chunked_pushes_keep_au_boundaries_after_a_drain() {
        // AU1 .. AU4, each ending in a long non-VCL filler NAL so the retained
        // tail after each drain is measured in thousands of bytes.
        let mut stream = Vec::new();
        for i in 0..4u8 {
            stream.extend_from_slice(&avc_aud());
            stream.extend_from_slice(&avc_idr_first());
            let mut filler = alloc::vec![0x00, 0x00, 0x00, 0x01, 0x0c]; // filler_data NAL
            filler.extend_from_slice(&alloc::vec![0xffu8; 3000 + i as usize]);
            stream.extend_from_slice(&filler);
        }
        let whole = split_access_units(NalCodec::Avc, &stream, &mut Findings::new());
        assert_eq!(whole.len(), 4, "four AUD-led access units");

        // Feed in small chunks: 512 bytes is well inside the long filler NALs,
        // so a stale cursor lands mid-NAL on the next push.
        for chunk_size in [1usize, 2, 3, 7, 64, 511, 512, 513, 1316] {
            let mut s = AccessUnitSplitter::new(NalCodec::Avc, usize::MAX);
            let mut chunked = Vec::new();
            for chunk in stream.chunks(chunk_size) {
                s.push(chunk).unwrap();
                while let Some(au) = s.pop() {
                    chunked.push(au);
                }
            }
            s.finish();
            while let Some(au) = s.pop() {
                chunked.push(au);
            }
            assert_eq!(
                chunked, whole,
                "chunk size {chunk_size}: AU boundaries must match the one-shot split"
            );
            assert_eq!(concat(&chunked), stream, "chunk size {chunk_size}");
        }
    }

    /// r04-W3: the splitter must not rescan bytes it has already walked. Feeding
    /// the same stream byte-by-byte and in one push must agree (the cursor is
    /// the only difference), and a large single NAL pushed in many small chunks
    /// must not consume time quadratic in the chunk count.
    #[test]
    fn scan_cursor_does_not_change_the_result() {
        let mut big = avc_idr_first();
        big.extend_from_slice(&vec![0x55u8; 200_000]);
        let stream = concat(&[avc_aud(), big, avc_p_first(), avc_aud()]);
        let whole = split_access_units(NalCodec::Avc, &stream, &mut Findings::new());

        // 1316 bytes is the classic TS/RTMP payload size; the pre-fix splitter
        // rescanned the whole buffer on every one of these pushes.
        let mut s = AccessUnitSplitter::new(NalCodec::Avc, usize::MAX);
        let mut chunked = Vec::new();
        for chunk in stream.chunks(1316) {
            s.push(chunk).unwrap();
            while let Some(au) = s.pop() {
                chunked.push(au);
            }
        }
        s.finish();
        while let Some(au) = s.pop() {
            chunked.push(au);
        }
        assert_eq!(chunked, whole);
        assert_eq!(concat(&chunked), stream);
    }

    /// r04-W3: the start-code scan must be O(bytes fed), not O(pushes x bytes
    /// buffered). The pre-fix code called `start_code_positions` over the whole
    /// buffer on every push, so a large IDR delivered in many small chunks was
    /// rescanned once per chunk. This asserts the *total* bytes walked stays
    /// within a small constant factor of the stream length — a monotonic-cursor
    /// assertion cannot catch the regression, since a rescan-from-zero cursor is
    /// also monotonic.
    #[test]
    fn total_bytes_scanned_is_linear_in_the_stream_length() {
        let mut big = avc_idr_first();
        big.extend_from_slice(&vec![0x55u8; 200_000]);
        let stream = concat(&[avc_aud(), big, avc_p_first(), avc_aud()]);

        // 1316 bytes is the classic TS/RTMP payload size: ~150 pushes over a
        // 200 KB buffer. Rescanning from zero each time walks ~15 MB.
        let mut s = AccessUnitSplitter::new(NalCodec::Avc, usize::MAX);
        for chunk in stream.chunks(1316) {
            s.push(chunk).unwrap();
            while s.pop().is_some() {}
        }
        s.finish();
        assert!(
            s.scanned_bytes <= 2 * stream.len(),
            "scan walked {} bytes for a {}-byte stream; must stay O(n)",
            s.scanned_bytes,
            stream.len()
        );
        // And the O(n) scan produces exactly the one-shot result.
        let mut s2 = AccessUnitSplitter::new(NalCodec::Avc, usize::MAX);
        let mut chunked = Vec::new();
        for chunk in stream.chunks(1316) {
            s2.push(chunk).unwrap();
            while let Some(au) = s2.pop() {
                chunked.push(au);
            }
        }
        s2.finish();
        while let Some(au) = s2.pop() {
            chunked.push(au);
        }
        assert_eq!(
            chunked,
            split_access_units(NalCodec::Avc, &stream, &mut Findings::new())
        );
    }

    /// r04-W3: a stream that never emits another start code (or whose single NAL
    /// runs past the cap) must be rejected, not buffered without limit.
    #[test]
    fn an_unterminated_nal_is_rejected_at_the_cap() {
        let mut s = AccessUnitSplitter::new(NalCodec::Avc, TEST_CAP);
        s.push(&avc_aud()).unwrap();
        // Feed well past the cap in modest chunks: the open NAL never closes.
        let chunk = vec![0x55u8; 1 << 20];
        let mut err = None;
        for _ in 0..(TEST_CAP / chunk.len() + 4) {
            if let Err(e) = s.push(&chunk) {
                err = Some(e);
                break;
            }
        }
        let err = err.expect("an unterminated NAL must eventually be rejected");
        assert!(
            matches!(
                err,
                Error::InvalidValue(InvalidValue {
                    field: "Annex B NAL",
                    ..
                })
            ),
            "expected the buffered-NAL cap error, got {err:?}"
        );
        // A conformant stream of the same total size, split into real NALs, is
        // unaffected: nothing is rejected and no AU is lost.
        let mut ok = Vec::new();
        for _ in 0..64 {
            ok.extend_from_slice(&avc_aud());
            ok.extend_from_slice(&avc_idr_first());
            let mut filler = alloc::vec![0x00, 0x00, 0x00, 0x01, 0x0c];
            filler.extend_from_slice(&alloc::vec![0xffu8; 2000]);
            ok.extend_from_slice(&filler);
        }
        let mut s2 = AccessUnitSplitter::new(NalCodec::Avc, usize::MAX);
        for chunk in ok.chunks(4096) {
            s2.push(chunk)
                .expect("conformant stream must not be rejected");
        }
        s2.finish();
        let mut n = 0;
        while s2.pop().is_some() {
            n += 1;
        }
        assert_eq!(n, 64);
    }

    /// A real 4K IDR can exceed 1 MiB; the cap must be 64 MiB, not ~1 MiB.
    #[test]
    fn a_four_mib_nal_is_accepted_as_one_access_unit() {
        let mut stream = avc_idr_first();
        stream.extend_from_slice(&vec![0x55u8; 4 * 1024 * 1024]);
        stream.extend_from_slice(&avc_p_first());
        let aus = split_access_units(NalCodec::Avc, &stream, &mut Findings::new());
        assert_eq!(aus.len(), 2, "a 4 MiB IDR must be accepted");
        assert_eq!(concat(&aus), stream);
        assert!(aus[0].len() > 4 * 1024 * 1024);
    }

    /// Exactly the cap is accepted; one byte more is rejected.
    #[test]
    fn the_open_nal_cap_is_exclusive() {
        let mut s = AccessUnitSplitter::new(NalCodec::Avc, TEST_CAP);
        s.push(&[0x00, 0x00, 0x00, 0x01]).unwrap();
        let at_cap = vec![0x55u8; TEST_CAP.saturating_sub(4)];
        s.push(&at_cap)
            .expect("a NAL exactly at the cap must be accepted");
        let err = s
            .push(&[0x55])
            .expect_err("one byte past the cap must be rejected");
        assert!(
            matches!(
                err,
                Error::InvalidValue(InvalidValue {
                    field: "Annex B NAL",
                    ..
                })
            ),
            "expected the buffered-NAL cap error, got {err:?}"
        );
    }

    /// HEVC `first_slice_segment_in_pic_flag` is the first RBSP bit at byte 2
    /// (after the 2-byte NAL header); reading byte 1 makes every slice look
    /// like a continuation and collapses an AUD-less stream into one AU.
    #[test]
    fn hevc_first_slice_splits_without_aud() {
        let stream = concat(&[
            hevc_nal(32, false), // VPS
            hevc_nal(33, false), // SPS
            hevc_nal(34, false), // PPS
            hevc_nal(19, true),  // IDR first slice
            hevc_nal(1, true),   // TRAIL_R first slice → AU 2
            hevc_nal(1, true),   // TRAIL_R first slice → AU 3
            hevc_nal(1, false),  // continuation slice stays in AU 3
        ]);
        let aus = split_access_units(NalCodec::Hevc, &stream, &mut Findings::new());
        assert_eq!(aus.len(), 3, "each first-slice flag opens an AU");
        assert_eq!(concat(&aus), stream);
        assert!(contains_nal_type(&aus[0], NalCodec::Hevc, &[19, 32]));
        assert_eq!(aus[2].len(), 2 * 7, "the continuation slice stays in AU 3");
        assert!(contains_nal_type(&aus[2], NalCodec::Hevc, &[1]));
    }

    /// VVC `AUD_NUT` is type 20 and its VCL types are 0..=11 (H.266 Table 5).
    #[test]
    fn vvc_splits_on_aud() {
        let stream = concat(&[
            vvc_nal(20), // AUD
            vvc_nal(15), // SPS
            vvc_nal(16), // PPS
            vvc_nal(7),  // IDR_W_RADL
            vvc_nal(20), // AUD
            vvc_nal(7),  // IDR_W_RADL
        ]);
        let aus = split_access_units(NalCodec::Vvc, &stream, &mut Findings::new());
        assert_eq!(aus.len(), 2, "VVC splits on its AUD type 20");
        assert_eq!(concat(&aus), stream);
        assert!(contains_nal_type(&aus[0], NalCodec::Vvc, &[7, 15, 16, 20]));
        assert!(contains_nal_type(&aus[1], NalCodec::Vvc, &[7, 20]));
    }

    /// VVC prefix APS/SEI start an AU; suffix APS/SEI, EOS/EOB and FD trail.
    #[test]
    fn vvc_prefix_nals_start_and_suffix_nals_trail() {
        let stream = concat(&[
            vvc_nal(20), // AUD
            vvc_nal(7),  // IDR_W_RADL
            vvc_nal(24), // SUFFIX_SEI_NUT trails
            vvc_nal(21), // EOS_NUT trails
            vvc_nal(25), // FD_NUT trails
            vvc_nal(23), // PREFIX_SEI_NUT starts AU 2
            vvc_nal(17), // PREFIX_APS_NUT stays in AU 2
            vvc_nal(7),  // IDR_W_RADL
        ]);
        let aus = split_access_units(NalCodec::Vvc, &stream, &mut Findings::new());
        assert_eq!(aus.len(), 2, "the prefix SEI opens the second AU");
        assert_eq!(concat(&aus), stream);
        assert!(contains_nal_type(&aus[0], NalCodec::Vvc, &[7, 21, 24, 25]));
        assert!(contains_nal_type(&aus[1], NalCodec::Vvc, &[7, 17, 23]));
    }

    fn vvc_slice_with_inline_picture_header() -> Vec<u8> {
        // nal_unit_type 7 (IDR_W_RADL) with sh_picture_header_in_slice_header_flag = 1.
        vec![0x00, 0x00, 0x00, 0x01, 0x00, 7 << 3, 0x80, 0x01]
    }

    fn vvc_slice_without_inline_picture_header() -> Vec<u8> {
        // nal_unit_type 2 (TRAIL_R) with sh_picture_header_in_slice_header_flag = 0.
        vec![0x00, 0x00, 0x00, 0x01, 0x00, 2 << 3, 0x00, 0x01]
    }

    /// VVC without access unit delimiters (H.266 §7.4.2.4.4): a slice that
    /// carries its picture header (`sh_picture_header_in_slice_header_flag`
    /// equal to 1) starts a picture, and a slice after a PH NAL unit stays
    /// with the picture the picture header opened.
    #[test]
    fn vvc_splits_pictures_without_auds() {
        let stream = concat(&[
            vvc_slice_with_inline_picture_header(),
            vvc_slice_with_inline_picture_header(),
            vvc_slice_without_inline_picture_header(),
        ]);
        let aus = split_access_units(NalCodec::Vvc, &stream, &mut Findings::new());
        assert_eq!(
            aus.len(),
            2,
            "the second picture header ends the first picture"
        );
        assert_eq!(concat(&aus), stream);
        assert_eq!(aus[0].len(), vvc_slice_with_inline_picture_header().len());

        let stream = concat(&[
            vvc_nal(19), // PH_NUT
            vvc_slice_without_inline_picture_header(),
            vvc_slice_without_inline_picture_header(),
            vvc_nal(19),
            vvc_slice_without_inline_picture_header(),
        ]);
        let aus = split_access_units(NalCodec::Vvc, &stream, &mut Findings::new());
        let counts: alloc::vec::Vec<usize> = aus.iter().map(|au| au.len()).collect();
        assert_eq!(
            aus.len(),
            2,
            "a PH NAL unit opens the next picture: {counts:?}"
        );
        assert_eq!(concat(&aus), stream);
        assert!(contains_nal_type(&aus[1], NalCodec::Vvc, &[19, 2]));
    }

    /// An AUD after a parameter-set-only AU closes it even though no VCL was
    /// seen (the stream begins AUD SPS AUD IDR …).
    #[test]
    fn an_aud_closes_a_config_only_access_unit() {
        let avc = concat(&[avc_aud(), avc_sps(), avc_aud(), avc_idr_first()]);
        let avc_aus = split_access_units(NalCodec::Avc, &avc, &mut Findings::new());
        assert_eq!(avc_aus.len(), 2, "the second AUD closes the SPS-only AU");
        assert_eq!(concat(&avc_aus), avc);
        assert!(contains_nal_type(&avc_aus[0], NalCodec::Avc, &[7, 9]));
        assert!(contains_nal_type(&avc_aus[1], NalCodec::Avc, &[5]));

        let hevc = concat(&[
            hevc_nal(35, false), // AUD
            hevc_nal(32, false), // VPS
            hevc_nal(35, false), // AUD
            hevc_nal(19, true),  // IDR
        ]);
        let hevc_aus = split_access_units(NalCodec::Hevc, &hevc, &mut Findings::new());
        assert_eq!(hevc_aus.len(), 2, "the second AUD closes the VPS-only AU");
        assert_eq!(concat(&hevc_aus), hevc);
        assert!(contains_nal_type(&hevc_aus[0], NalCodec::Hevc, &[32, 35]));
        assert!(contains_nal_type(&hevc_aus[1], NalCodec::Hevc, &[19]));
    }

    /// A stream that never contained a start code has no access unit at all;
    /// flushing the leading junk would emit a bogus one.
    #[test]
    fn finish_on_an_unprimed_stream_emits_nothing() {
        let mut s = AccessUnitSplitter::new(NalCodec::Avc, usize::MAX);
        s.push(&[0xAA, 0xBB, 0xCC]).unwrap();
        s.finish();
        assert!(s.pop().is_none(), "leading junk must not become an AU");
        assert!(
            split_access_units(NalCodec::Avc, &[1, 2, 3, 4, 5], &mut Findings::new()).is_empty()
        );
    }

    /// Audit 2026-12-15 (#4933): junk before the first start code must not be
    /// rescanned from zero on every push or retained until a code arrives.
    /// 188-byte pieces are the classic TS payload size.
    #[test]
    fn unprimed_junk_is_scanned_once_and_not_retained() {
        const TOTAL: usize = 1 << 20;
        const PIECE: usize = 188;
        let chunk = vec![0xABu8; PIECE];
        let mut s = AccessUnitSplitter::new(NalCodec::Avc, usize::MAX);
        for _ in 0..TOTAL / PIECE {
            s.push(&chunk).unwrap();
        }
        assert!(
            s.scanned_bytes <= 2 * TOTAL,
            "scanned {} bytes for {TOTAL} bytes of unprimed junk; must stay O(n)",
            s.scanned_bytes
        );
        let mut s = AccessUnitSplitter::new(NalCodec::Avc, usize::MAX);
        for _ in 0..TOTAL / PIECE {
            s.push(&chunk).unwrap();
            assert!(
                s.buf.len() < START_CODE_PREFIX_LEN,
                "unprimed buffer retained {} bytes",
                s.buf.len()
            );
        }
        let fed = TOTAL / PIECE * PIECE;
        s.push(&avc_sps()).unwrap();
        assert_eq!(s.first_start_offset(), Some(fed));
        assert_eq!(
            s.take_findings().into_vec(),
            vec![ParseFinding::access_unit(fed)]
        );
        s.finish();
        assert_eq!(s.pop(), Some(avc_sps()));
    }

    /// Review round 1 (#4933): a stream that opens with a start code has no
    /// leading bytes to report.
    #[test]
    fn clean_leading_start_code_has_no_finding() {
        let mut s = AccessUnitSplitter::new(NalCodec::Avc, usize::MAX);
        s.push(&[0x00, 0x00, 0x00, 0x01, 0x26, 0x01, 0x80]).unwrap();
        assert_eq!(s.first_start_offset(), Some(0));
        assert!(s.take_findings().is_empty());
    }

    /// Review round 1 (#4933): a long run of zeros before the first start code
    /// must not be buffered or rescanned per push. The zeros still belong to
    /// the first NAL's start code, so the emitted AU keeps them byte-exactly.
    #[test]
    fn zero_run_before_the_first_start_code_is_scanned_linearly() {
        const TOTAL: usize = 4 << 20;
        const PIECE: usize = 188;
        let zeros = vec![0u8; PIECE];
        let mut s = AccessUnitSplitter::new(NalCodec::Avc, usize::MAX);
        for _ in 0..TOTAL / PIECE {
            s.push(&zeros).unwrap();
            assert!(s.buf.len() < START_CODE_PREFIX_LEN);
        }
        assert!(
            s.scanned_bytes <= 2 * TOTAL,
            "scanned {} bytes for {TOTAL} zeros; must stay O(n)",
            s.scanned_bytes
        );
        let fed = TOTAL / PIECE * PIECE;
        s.push(&avc_sps()).unwrap();
        assert_eq!(s.first_start_offset(), Some(0));
        assert!(s.take_findings().is_empty());
        s.finish();
        let mut expected = vec![0u8; fed + 3];
        expected.extend_from_slice(&avc_sps()[3..]);
        let emitted = s.pop().expect("an access unit");
        assert_eq!(emitted.len(), expected.len(), "leading zeros must be kept");
        assert_eq!(emitted, expected);
    }

    /// Review round 1 (#4933): leading junk counts toward the caller's cap,
    /// exactly as it did before the streaming scan was introduced.
    #[test]
    fn junk_before_the_first_start_code_counts_toward_the_cap() {
        const CAP: usize = 4096;
        const PIECE: usize = 188;
        let chunk = vec![0xABu8; PIECE];
        let mut s = AccessUnitSplitter::new(NalCodec::Avc, CAP);
        let mut fed = 0;
        let mut error = None;
        for _ in 0..64 {
            fed += PIECE;
            if let Err(Error::InvalidValue(invalid)) = s.push(&chunk) {
                error = Some(invalid);
                break;
            }
        }
        let invalid = error.expect("leading junk must count toward the cap");
        assert_eq!(invalid.field, "Annex B NAL");
        assert_eq!(invalid.value, fed as u64);
    }
    /// Review round 2 (#4933): dropped zeros are restored only when they are
    /// contiguous with the retained tail's zero run. Offsets must match the
    /// one-shot splitter, including when nonzero junk follows dropped zeros.
    #[test]
    fn dropped_zero_offsets_match_the_one_shot_splitter() {
        type Case<'a> = (&'a [&'a [u8]], &'a [u8], usize);
        const CASES: &[Case<'_>] = &[
            (&[&[0, 0, 0, 0, 0xAB, 0xCD]], &[0, 0, 1, 9, 0xF0], 6),
            (&[&[0, 0, 0]], &[0xAB, 0, 0, 1, 9, 0xF0], 4),
            (&[&[0xAB, 0, 0]], &[0, 1, 9, 0xF0], 1),
            (&[&[0xAB, 0xCD, 0]], &[0, 1, 9, 0xF0], 2),
        ];
        for (leading, rest, expected) in CASES {
            let mut stream = Vec::new();
            let mut s = AccessUnitSplitter::new(NalCodec::Avc, usize::MAX);
            for chunk in *leading {
                stream.extend_from_slice(chunk);
                s.push(chunk).unwrap();
            }
            stream.extend_from_slice(rest);
            s.push(rest).unwrap();
            assert_eq!(
                s.first_start_offset(),
                Some(*expected),
                "split start offset for {stream:?}"
            );
            let findings = s.take_findings().into_vec();
            if *expected == 0 {
                assert!(findings.is_empty(), "clean start for {stream:?}");
            } else {
                assert_eq!(findings, vec![ParseFinding::access_unit(*expected)]);
            }
            let whole = split_access_units(NalCodec::Avc, &stream, &mut Findings::new());
            s.finish();
            let mut chunked = Vec::new();
            while let Some(au) = s.pop() {
                chunked.push(au);
            }
            assert_eq!(chunked, whole, "byte-exactness for {stream:?}");
        }
    }
}
