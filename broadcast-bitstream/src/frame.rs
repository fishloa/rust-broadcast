//! Audio-frame sync walking: cut a payload into whole audio frames using each
//! framing's own header length field, resyncing past garbage, and report where
//! an unfinished tail begins — the one walker the transport- and
//! program-stream demuxers share.
//!
//! A broadcast audio PES payload is not guaranteed to start on a frame
//! boundary and a frame may straddle two payloads, so a demuxer needs three
//! answers per payload: the whole frames it holds (with each frame's parsed
//! header), the offset where an unfinished frame or header prefix begins (to
//! be carried into the next payload), and which bytes were skipped as garbage.
//! [`split_frames_with_tail`] gives those; [`find_sync`] gives the first
//! header's offset for a config probe.
//!
//! One [`FrameSync`] implementation per framing carries the differences
//! (header parser, smallest legitimate frame, whether a frame belongs to the
//! previous access unit, how a whole frame's sample bytes are formed):
//! [`MpegAudioSync`] (ISO/IEC 11172-3 §2.4.1.3), [`AdtsSync`] (ISO/IEC
//! 13818-7 §6.2), [`Ac3Sync`] (ETSI TS 102 366 §4.3), [`Eac3Sync`] (Annex E
//! §E.1.2.2) and [`DtsSync`] (ETSI TS 102 114 §5.3, Table 5-1).

use alloc::borrow::Cow;
use alloc::vec::Vec;

#[cfg(feature = "aac")]
use crate::aac_asc::{
    ADTS_BLOCK_POSITION_SIZE, ADTS_CRC_SIZE, ADTS_HEADER_SIZE, AdtsHeader, adts_header_len,
    parse_adts_header,
};
#[cfg(feature = "ac3")]
use crate::ac3_syncframe::{
    AC3_SYNCWORD_WIRE_BYTES, Ac3SyncframeInfo, EAC3_STRMTYP_DEPENDENT, Ec3SyncframeInfo,
};
#[cfg(feature = "ac4")]
use crate::ac4_syncframe::{Ac4SyncHeader, SYNC_WORD_CRC, SYNC_WORD_NO_CRC};
#[cfg(feature = "dts")]
use crate::dts_core::{DTS_CORE_SYNC_WORD, DtsCoreFrameInfo};
#[cfg(any(feature = "ac3", feature = "ac4", feature = "dts"))]
use crate::error::Error;
use crate::findings::{Findings, ParseFinding};
#[cfg(feature = "mpeg-audio")]
use crate::mpeg_audio::MpegAudioFrameHeader;
#[cfg(feature = "aac")]
use core::ops::ControlFlow;

/// Outcome of looking for one frame header at the start of a buffer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum SyncParse<H> {
    /// A valid header, and the whole frame's length in bytes (header included).
    Frame(H, usize),
    /// Too few bytes to decide (the buffer may be the front of a header).
    NeedMore,
    /// Not a frame start.
    NotSync,
}

/// The byte probes one frame walk reports, and the caller's stop request.
///
/// A walk asks about every byte it examines (a frame header, or one byte of
/// garbage), which is what a caller's complexity bound counts, and honours a
/// [`stop`](Self::stop) request at its next byte. A plain walk uses
/// [`new`](Self::new), whose probes go nowhere; a caller that counts them
/// builds one with [`from_probe`](Self::from_probe).
pub struct FrameScan<'a> {
    on_probe: Option<&'a mut dyn FnMut() -> ControlFlow<()>>,
    stopped: bool,
    taken: usize,
}

impl<'a> FrameScan<'a> {
    /// A scan whose probes go nowhere and which never stops.
    #[must_use]
    pub fn new() -> Self {
        Self {
            on_probe: None,
            stopped: false,
            taken: 0,
        }
    }

    /// A scan that reports each probe to `on_probe`, and stops when that
    /// returns [`ControlFlow::Break`].
    #[must_use]
    pub fn from_probe(on_probe: &'a mut dyn FnMut() -> ControlFlow<()>) -> Self {
        Self {
            on_probe: Some(on_probe),
            stopped: false,
            taken: 0,
        }
    }

    /// Record one byte probe, and count the byte the walk now examines.
    pub fn probe(&mut self) {
        self.taken += 1;
        if let Some(on_probe) = self.on_probe.as_deref_mut()
            && on_probe().is_break()
        {
            self.stopped = true;
        }
    }

    /// Count `len` bytes the walk read as probed (one probe each), which
    /// ends a walk that has been stopped.
    pub fn count(&mut self, len: usize) {
        for _ in 0..len {
            self.probe();
        }
    }

    /// Stop the walk at its next byte.
    pub fn stop(&mut self) {
        self.stopped = true;
    }

    /// Whether the walk has been stopped.
    #[must_use]
    pub fn stopped(&self) -> bool {
        self.stopped
    }

    /// Offset of the next byte to examine in the walked buffer.
    #[must_use]
    pub fn taken(&self) -> usize {
        self.taken
    }
}

impl Default for FrameScan<'_> {
    fn default() -> Self {
        Self::new()
    }
}

/// One audio framing's header-walk rules, so [`split_frames_with_tail`] is a
/// single implementation for every codec whose frames can straddle a payload
/// boundary (MPEG audio, ADTS, AC-3, E-AC-3, DTS core).
pub trait FrameSync {
    /// Parsed header.
    type Hdr: Copy;
    /// Smallest legitimate frame length: a header claiming less is degenerate.
    const MIN_FRAME_LEN: usize;
    /// Look for a header at the start of `data`.
    fn parse(data: &[u8]) -> SyncParse<Self::Hdr>;
    /// Bytes of header `parse` reads at the start of `data` (its own minimum
    /// when the bytes fall short), so a caller counting a scan's work charges
    /// a found header once.
    fn probe_len(data: &[u8]) -> usize {
        data.len().min(Self::MIN_FRAME_LEN)
    }
    /// Look for a header at the start of `data`, telling `scan` what the
    /// attempt examined: one probe for the position, and ([`FrameScan::count`],
    /// which charges positions) the header bytes of a header that parses
    /// (`probe_len` of them), so a scan's count is the real work of looking
    /// at each offset.
    fn probe(data: &[u8], scan: &mut FrameScan<'_>) -> SyncParse<Self::Hdr> {
        scan.probe();
        Self::parse(data)
    }
    /// Could `prefix` be the front of a header whose remainder has not arrived?
    /// A slicing predicate: it must not assume `prefix` is shorter than a
    /// header (a frame walk probes the whole rest of the buffer).
    fn is_partial_sync(prefix: &[u8]) -> bool;
    /// Does a frame with this header belong to the access unit of the frame
    /// before it (E-AC-3 dependent substreams)?
    fn folds_into_previous(_hdr: &Self::Hdr) -> bool {
        false
    }
    /// Does an unfinished `tail` (a frame start that runs past the buffer) begin
    /// a new access unit, as opposed to a dependent substream of the previous
    /// one? Only E-AC-3 distinguishes them.
    fn tail_starts_new_unit(_tail: &[u8]) -> bool {
        true
    }
    /// The sample bytes of a whole frame, given the `header_len` bytes the
    /// caller's shape says to strip. `None` when nothing follows the header.
    fn payload<'a>(_hdr: &Self::Hdr, frame: &'a [u8], header_len: usize) -> Option<Cow<'a, [u8]>> {
        (frame.len() > header_len).then(|| frame[header_len..].into())
    }
}

#[cfg(any(feature = "ac3", feature = "ac4", feature = "dts"))]
/// Is `prefix` a leading part of (or equal to) `sync`?
fn is_sync_prefix(prefix: &[u8], sync: &[u8]) -> bool {
    prefix.iter().zip(sync).all(|(a, b)| a == b)
}

#[cfg(feature = "mpeg-audio")]
/// Bytes of an MPEG audio frame header (32-bit header plus the optional CRC).
const MPEG_AUDIO_HEADER_BYTES: usize = 4;

#[cfg(feature = "mpeg-audio")]
/// MPEG-1/2/2.5 audio framing (ISO/IEC 11172-3 §2.4.1.3).
pub struct MpegAudioSync;

#[cfg(feature = "mpeg-audio")]
impl FrameSync for MpegAudioSync {
    type Hdr = MpegAudioFrameHeader;
    const MIN_FRAME_LEN: usize = 4;
    fn probe_len(data: &[u8]) -> usize {
        data.len().min(MPEG_AUDIO_HEADER_BYTES)
    }
    fn parse(data: &[u8]) -> SyncParse<Self::Hdr> {
        if data.len() < Self::MIN_FRAME_LEN {
            return SyncParse::NeedMore;
        }
        match MpegAudioFrameHeader::parse(data) {
            Ok(hdr) => SyncParse::Frame(hdr, hdr.frame_length()),
            Err(_) => SyncParse::NotSync,
        }
    }
    fn is_partial_sync(prefix: &[u8]) -> bool {
        // 11-bit all-ones syncword: byte 0 is 0xFF, byte 1's top three bits set.
        const SYNC_HI_BYTE: u8 = 0xFF;
        const SYNC_LO_MASK: u8 = 0xE0;
        prefix.first() == Some(&SYNC_HI_BYTE)
            && prefix
                .get(1)
                .is_none_or(|b| b & SYNC_LO_MASK == SYNC_LO_MASK)
    }
}

#[cfg(feature = "aac")]
/// ADTS framing (ISO/IEC 13818-7 §6.2).
pub struct AdtsSync;

#[cfg(feature = "aac")]
impl FrameSync for AdtsSync {
    type Hdr = AdtsHeader;
    const MIN_FRAME_LEN: usize = ADTS_HEADER_SIZE;
    fn probe_len(data: &[u8]) -> usize {
        data.len().min(ADTS_HEADER_SIZE)
    }
    fn payload<'a>(hdr: &Self::Hdr, frame: &'a [u8], _header_len: usize) -> Option<Cow<'a, [u8]>> {
        adts_frame_payload(hdr, frame)
    }
    fn parse(data: &[u8]) -> SyncParse<Self::Hdr> {
        if data.len() < ADTS_HEADER_SIZE {
            return SyncParse::NeedMore;
        }
        match parse_adts_header(data) {
            Ok(hdr) => SyncParse::Frame(hdr, hdr.frame_length() as usize),
            Err(_) => SyncParse::NotSync,
        }
    }
    fn is_partial_sync(prefix: &[u8]) -> bool {
        // 12-bit all-ones syncword.
        const SYNC_HI_BYTE: u8 = 0xFF;
        const SYNC_LO_MASK: u8 = 0xF0;
        prefix.first() == Some(&SYNC_HI_BYTE)
            && prefix
                .get(1)
                .is_none_or(|b| b & SYNC_LO_MASK == SYNC_LO_MASK)
    }
}

#[cfg(feature = "ac3")]
/// AC-3 framing (ETSI TS 102 366 §4.3 syncinfo, Table 4.13 frame sizes).
pub struct Ac3Sync;

#[cfg(feature = "ac3")]
impl FrameSync for Ac3Sync {
    type Hdr = Ac3SyncframeInfo;
    const MIN_FRAME_LEN: usize = 8;
    fn probe_len(data: &[u8]) -> usize {
        data.len().min(AC3_SYNCWORD_WIRE_BYTES.len())
    }
    fn parse(data: &[u8]) -> SyncParse<Self::Hdr> {
        if data.len() < AC3_SYNCWORD_WIRE_BYTES.len() {
            return SyncParse::NeedMore;
        }
        if data[..AC3_SYNCWORD_WIRE_BYTES.len()] != AC3_SYNCWORD_WIRE_BYTES {
            return SyncParse::NotSync;
        }
        sync_from_parse(Ac3SyncframeInfo::parse_at(data, 0), |i| i.frame_len_bytes())
    }
    fn is_partial_sync(prefix: &[u8]) -> bool {
        is_sync_prefix(prefix, &AC3_SYNCWORD_WIRE_BYTES)
    }
}

#[cfg(feature = "ac3")]
/// E-AC-3 framing (ETSI TS 102 366 Annex E §E.1.2.2); a dependent substream
/// (`strmtyp == 1`) folds into the access unit of the frame before it.
pub struct Eac3Sync;

#[cfg(feature = "ac3")]
impl FrameSync for Eac3Sync {
    type Hdr = Ec3SyncframeInfo;
    const MIN_FRAME_LEN: usize = 8;
    fn probe_len(data: &[u8]) -> usize {
        data.len().min(AC3_SYNCWORD_WIRE_BYTES.len())
    }
    fn parse(data: &[u8]) -> SyncParse<Self::Hdr> {
        if data.len() < AC3_SYNCWORD_WIRE_BYTES.len() {
            return SyncParse::NeedMore;
        }
        if data[..AC3_SYNCWORD_WIRE_BYTES.len()] != AC3_SYNCWORD_WIRE_BYTES {
            return SyncParse::NotSync;
        }
        // `frmsiz` = "number of 16-bit words in the syncframe, minus 1".
        sync_from_parse(Ec3SyncframeInfo::parse_at(data, 0), |i| {
            Some((i.frmsiz() as usize + 1) * core::mem::size_of::<u16>())
        })
    }
    fn is_partial_sync(prefix: &[u8]) -> bool {
        is_sync_prefix(prefix, &AC3_SYNCWORD_WIRE_BYTES)
    }
    fn folds_into_previous(hdr: &Self::Hdr) -> bool {
        hdr.strmtyp() == EAC3_STRMTYP_DEPENDENT
    }
    /// `strmtyp` is the top two bits of the byte after the syncword (ETSI TS
    /// 102 366 §E.1.2.2). Until that byte has arrived the type is unknown and
    /// the tail is not counted as commencing an access unit: a dependent
    /// substream must not move the timeline anchor (issue #1186).
    ///
    /// An AC-3 syncframe standing as independent substream 0 (`bsid` <= 8,
    /// byte 5) has `crc1` where an E-AC-3 header has `strmtyp`, so once `bsid`
    /// is visible it is what decides; before that a byte that *looks* dependent
    /// is not counted (the conservative reading, as for any unjudged tail).
    fn tail_starts_new_unit(tail: &[u8]) -> bool {
        const BSID_BYTE: usize = 5;
        const AC3_MAX_BSID: u8 = 8;
        if tail.len() > BSID_BYTE && tail[BSID_BYTE] >> AC3_BSID_SHIFT <= AC3_MAX_BSID {
            return true;
        }
        tail.len() > AC3_SYNCWORD_WIRE_BYTES.len()
            && (tail[AC3_SYNCWORD_WIRE_BYTES.len()] >> EAC3_STRMTYP_SHIFT) != EAC3_STRMTYP_DEPENDENT
    }
}

#[cfg(feature = "ac3")]
/// Bit position of `strmtyp` within the byte after an E-AC-3 syncword (ETSI
/// TS 102 366 §E.1.2.2).
const EAC3_STRMTYP_SHIFT: u32 = 6;
#[cfg(feature = "ac3")]
/// Bit position of `bsid`, the low 5 bits of an AC-3 syncframe's byte 5
/// (ETSI TS 102 366 §4.3.1).
const AC3_BSID_SHIFT: u32 = 3;

#[cfg(feature = "dts")]
/// `SYNC` of a DTS core frame as bytes (ETSI TS 102 114 Table 5-1).
const DTS_SYNC_BYTES: [u8; 4] = DTS_CORE_SYNC_WORD.to_be_bytes();

#[cfg(feature = "dts")]
/// DTS core-substream framing (ETSI TS 102 114 §5.3, Table 5-1).
pub struct DtsSync;

#[cfg(feature = "dts")]
impl FrameSync for DtsSync {
    type Hdr = DtsCoreFrameInfo;
    const MIN_FRAME_LEN: usize = 8;
    fn probe_len(data: &[u8]) -> usize {
        data.len().min(DTS_SYNC_BYTES.len())
    }
    fn parse(data: &[u8]) -> SyncParse<Self::Hdr> {
        let n = data.len().min(DTS_SYNC_BYTES.len());
        if !is_sync_prefix(&data[..n], &DTS_SYNC_BYTES) {
            return SyncParse::NotSync;
        }
        if n < DTS_SYNC_BYTES.len() {
            return SyncParse::NeedMore;
        }
        sync_from_parse(DtsCoreFrameInfo::parse_at(data, 0), |i| {
            Some(i.frame_size())
        })
    }
    fn is_partial_sync(prefix: &[u8]) -> bool {
        is_sync_prefix(prefix, &DTS_SYNC_BYTES)
    }
}

#[cfg(any(feature = "ac3", feature = "ac4", feature = "dts"))]
/// Map a header-parse result to a [`SyncParse`]: running out of bytes is
/// "need more", any other error is "not a frame".
fn sync_from_parse<H>(
    r: core::result::Result<H, Error>,
    frame_len: impl FnOnce(&H) -> Option<usize>,
) -> SyncParse<H> {
    match r {
        Ok(h) => match frame_len(&h) {
            Some(len) if len != 0 => SyncParse::Frame(h, len),
            _ => SyncParse::NotSync,
        },
        Err(Error::BufferTooShort(..)) => SyncParse::NeedMore,
        Err(_) => SyncParse::NotSync,
    }
}

#[cfg(feature = "ac4")]
/// AC-4 sync frame framing (ETSI TS 103 190-1 Annex G): both sync words share
/// their first byte, so a one-byte prefix can still be the front of a header.
pub struct Ac4Sync;

#[cfg(feature = "ac4")]
const AC4_SYNC_FIRST_BYTE: u8 = SYNC_WORD_NO_CRC.to_be_bytes()[0];

#[cfg(feature = "ac4")]
impl FrameSync for Ac4Sync {
    type Hdr = Ac4SyncHeader;
    const MIN_FRAME_LEN: usize = 4;
    fn probe_len(data: &[u8]) -> usize {
        data.len().min(Self::MIN_FRAME_LEN)
    }
    fn parse(data: &[u8]) -> SyncParse<Self::Hdr> {
        if !Self::is_partial_sync(data) {
            return SyncParse::NotSync;
        }
        sync_from_parse(Ac4SyncHeader::parse(data), |h| Some(h.total_len()))
    }
    fn is_partial_sync(prefix: &[u8]) -> bool {
        match prefix {
            [] => true,
            [first] => *first == AC4_SYNC_FIRST_BYTE,
            [first, second, ..] => {
                u16::from_be_bytes([*first, *second]) == SYNC_WORD_NO_CRC
                    || u16::from_be_bytes([*first, *second]) == SYNC_WORD_CRC
            }
        }
    }
    fn payload<'a>(hdr: &Self::Hdr, frame: &'a [u8], header_len: usize) -> Option<Cow<'a, [u8]>> {
        let end = hdr.header_len() + hdr.frame_size();
        (frame.len() >= end && end > header_len).then(|| frame[header_len..end].into())
    }
}

/// The result of cutting one buffer into frames, see [`split_frames_with_tail`].
pub struct FrameSplit<'a, H> {
    frames: Vec<(usize, &'a [u8], H)>,
    tail_start: usize,
}

impl<'a, H> FrameSplit<'a, H> {
    /// Whole frames: `(start offset in the buffer, frame bytes, header)`. An
    /// E-AC-3 dependent substream is folded into the frame before it.
    #[must_use]
    pub fn frames(&self) -> &[(usize, &'a [u8], H)] {
        &self.frames
    }

    /// Offset where the unconsumed tail begins; `== buf.len()` when none. The
    /// tail is a *possible* frame start (a valid header whose frame runs past
    /// the buffer, or a header prefix that cannot be judged yet).
    #[must_use]
    pub fn tail_start(&self) -> usize {
        self.tail_start
    }
}

/// Cut `buf` into whole frames using the header length field, resyncing past
/// garbage, and report where the unconsumed tail starts so a caller can carry
/// it into the next payload (issue #1160).
///
/// Behaviour on the whole-frame part is the historical (#638) one: a bad sync
/// resyncs to the next valid header, a `frame_length` below the minimum stops
/// the split, and the scan stays linear in `buf`. Each run of bytes skipped as
/// garbage is one [`ParseFinding::audio_frame_header`] in `findings`.
pub fn split_frames_with_tail<'a, F: FrameSync>(
    buf: &'a [u8],
    findings: &mut Findings,
) -> FrameSplit<'a, F::Hdr> {
    split_frames_with_tail_scanning::<F>(buf, findings, &mut FrameScan::new())
}

/// [`split_frames_with_tail`] with a caller's [`FrameScan`]: each byte the
/// walk probes is reported to it, and a scan it [stops](FrameScan::stop) ends
/// the walk where it stands.
pub fn split_frames_with_tail_scanning<'a, F: FrameSync>(
    buf: &'a [u8],
    findings: &mut Findings,
    scan: &mut FrameScan<'_>,
) -> FrameSplit<'a, F::Hdr> {
    let mut frames: Vec<(usize, &[u8], F::Hdr)> = Vec::new();
    let mut at = 0usize;
    let mut tail_start = buf.len();
    // Start of the current run of bytes that did not begin a frame header; the
    // run is reported as one finding when a frame is found (or the buffer
    // ends), so a garbage payload costs one report, not one per byte.
    let mut skipped_from: Option<usize> = None;
    while at < buf.len() {
        match F::probe(&buf[at..], scan) {
            SyncParse::Frame(hdr, flen) => {
                if flen < F::MIN_FRAME_LEN {
                    // Degenerate header: historical behaviour, stop splitting.
                    break;
                }
                if at + flen > buf.len() {
                    // A real frame header whose frame runs past the buffer.
                    tail_start = at;
                    break;
                }
                if let Some(from) = skipped_from.take() {
                    findings.push(ParseFinding::audio_frame_header(from));
                }
                match frames.last_mut() {
                    Some(prev) if F::folds_into_previous(&hdr) && prev.0 + prev.1.len() == at => {
                        if at + flen > buf.len() {
                            // The dependent substream runs past the buffer: the
                            // unit is unfinished, so it is carried whole rather
                            // than extended past the bytes present.
                            tail_start = prev.0;
                            break;
                        }
                        prev.1 = &buf[prev.0..at + flen];
                    }
                    // An E-AC-3 dependent substream with no contiguous
                    // independent frame before it (the buffer starts on it
                    // after a continuity gap / dropped PES / re-anchor, or
                    // garbage separates them) is an orphan: ETSI TS 102 366
                    // §E.1.3.1.2 has dependent substreams "immediately follow
                    // the independent substream with which they are
                    // associated", so alone it cannot be decoded and must not
                    // become a sample of its own. Drop it.
                    _ if F::folds_into_previous(&hdr) => {}
                    _ => frames.push((at, &buf[at..at + flen], hdr)),
                }
                at += flen;
            }
            SyncParse::NeedMore if F::is_partial_sync(&buf[at..]) => {
                tail_start = at;
                break;
            }
            SyncParse::NeedMore | SyncParse::NotSync => {
                if scan.stopped() {
                    break;
                }
                skipped_from.get_or_insert(at);
                at += 1;
            }
        }
    }
    if let Some(from) = skipped_from {
        findings.push(ParseFinding::audio_frame_header(from));
    }
    FrameSplit { frames, tail_start }
}

/// Scan forward from the start of `data` for the first byte offset carrying a
/// frame header of `F`, with that header.
///
/// A broadcast audio payload is not guaranteed to start on a frame boundary
/// (issue #638: a real DVB multiplexer routinely splits payloads without
/// regard to the frame length), so a codec-config probe resyncs instead of
/// requiring the syncword at offset 0. Bytes before the returned offset are
/// garbage that no header begins in; a frame that began in the previous
/// payload is completed by the caller's carry buffer ([`split_frames_with_tail`],
/// issue #1160) before this scan is asked.
pub fn find_sync<F: FrameSync>(data: &[u8], scan: &mut FrameScan<'_>) -> Option<(usize, F::Hdr)> {
    let mut found = None;
    while !scan.stopped() {
        let at = scan.taken();
        let Some(rest) = data.get(at..) else {
            break;
        };
        if let SyncParse::Frame(hdr, flen) = F::probe(rest, scan)
            && flen >= F::MIN_FRAME_LEN
        {
            found = Some((at, hdr));
            break;
        }
    }
    found
}

#[cfg(feature = "aac")]
/// The AAC sample bytes of one whole ADTS frame: every `raw_data_block()`
/// with the position table and CRC words removed. Single-block and
/// `protection_absent == 1` frames are a plain slice (byte-identical to the
/// pre-#1012 behaviour). A CRC-protected multi-block frame is
/// `hdr | positions | crc | blk0 | crc | blk1 | crc | ...`; block `i` starts
/// at `first_block + raw_data_block_position[i]` (a byte offset within the
/// frame), so block `i-1` ends 2 bytes (its `crc_check`) before it and the
/// last block ends 2 bytes before the frame end. The blocks are concatenated
/// into one sample, as `protection_absent == 1` multi-block frames already
/// are. A malformed position table (non-monotonic or out of range) never
/// rejects the frame: it degrades to everything after the header-level CRC.
pub fn adts_frame_payload<'a>(hdr: &AdtsHeader, frame: &'a [u8]) -> Option<Cow<'a, [u8]>> {
    let header_len = adts_header_len(hdr);
    if frame.len() <= header_len {
        return None;
    }
    let n = hdr.num_raw_data_blocks() as usize;
    let plain = &frame[header_len..];
    if hdr.protection_absent() || n == 0 {
        return Some(plain.into());
    }
    let positions = &frame[ADTS_HEADER_SIZE..ADTS_HEADER_SIZE + ADTS_BLOCK_POSITION_SIZE * n];
    let mut starts = alloc::vec![0usize];
    starts.extend(
        positions
            .as_chunks::<ADTS_BLOCK_POSITION_SIZE>()
            .0
            .iter()
            .map(|c| usize::from(u16::from_be_bytes(*c))),
    );
    // Block i occupies plain[starts[i] .. end_i - CRC]; end_i = starts[i+1].
    let ends = starts[1..].iter().copied().chain([plain.len()]);
    let mut out = Vec::with_capacity(plain.len());
    let mut prev = 0usize;
    for (i, end) in ends.enumerate() {
        let start = starts[i];
        let ok = start >= prev && end >= start + ADTS_CRC_SIZE && end <= plain.len();
        if !ok {
            return Some(plain.into());
        }
        out.extend_from_slice(&plain[start..end - ADTS_CRC_SIZE]);
        prev = end;
    }
    Some(out.into())
}
