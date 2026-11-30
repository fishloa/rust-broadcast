//! User packet extraction from BBFrame data fields.
//!
//! Supports Normal Mode (NM, variable stride) and High Efficiency Mode
//! (HEM, 187-byte stride) per EN 302 755 §5.1.8.
//!
//! In NM the first byte of each transmitted UP chunk is the CRC-8 of the
//! *previous* UP (see [`nm_stride_bytes`]) and replaces the original sync
//! byte (0x47). In HEM the sync byte is simply absent and must be prepended.
//!
//! ## NM stride (UPL/ISSYI/NPD)
//!
//! For Transport Stream input, EN 302 755 §5.1.8 ("Normal Mode, GFPS and TS",
//! figure 5) transmits each UP as `CRC-8 (1 byte) + original UP without its
//! sync byte (187 bytes) + ISSY (0, 2 or 3 bytes, when ISSYI=1) + DNP (0 or 1
//! byte, when NPD=1)`. The clause's own bit-count walk of the BBHEADER's
//! `UPL` field (O-UPL=1504 bits, +16/+24 for ISSY, -8 for the removed sync
//! byte, +8 for DNP when active, +8 for CRC-8) shows the transmitted UPL
//! already equals this stride in bits, so [`nm_stride_bytes`] reads the
//! stride back from `UPL` directly rather than a fixed 188-byte assumption —
//! a fixed stride corrupts framing whenever ISSYI or NPD is active.
//!
//! ## SYNCD handling
//!
//! `SYNCD` gives the bit offset from the start of the DATA FIELD to the
//! first bit of the CRC-8 byte of the first user packet (NM) or the first
//! byte of the first user packet (HEM).  Callers typically prepend any
//! carry-over from the previous BBFrame and pass the result plus SYNCD.
//!
//! ## NPD/DNP
//!
//! When NPD is active (`matype.npd == true`), each transmitted user packet is
//! followed by a 1-byte DNP counter. [`HemTsIter`] and the NM stride
//! computation both account for this extra byte so framing stays aligned;
//! neither actually reinserts the deleted null packets into the recovered TS
//! (a capability gap tracked separately via [`CarryOverStats::npd_unsupported`]
//! for the HEM carry-over path).

use alloc::vec::Vec;

use crate::crc::crc8;
use crate::error::{Error, Result};
use crate::header::{BBHEADER_LEN, Bbheader, Mode};
use crate::issy::{ISSY_LONG_LEN, ISSY_SHORT_LEN};

/// User packet size in Normal Mode (188 bytes = full MPEG-2 TS packet).
///
/// The UP length is a DVB-S2 concept (EN 302 307-1 §5.1.1, EN 302 755 §5.1.5)
/// that equals `mpeg_ts::ts::TS_PACKET_SIZE` for a TS user packet; this crate
/// depends on `broadcast-core` and `broadcast-common` only, so it states it
/// here.
pub const NM_UP_SIZE: usize = 188;

/// Transport_error_indicator bit in TS header byte 1 (ISO/IEC 13818-1 §2.4.3.2).
const TS_TEI_BIT: u8 = 0x80;

/// User packet size in High Efficiency Mode (187 bytes = TS minus sync byte).
pub const HEM_UP_SIZE: usize = 187;

/// Longest ISSY field (long form / BUFS-TTO signalling, EN 302 755 Annex C).
const NM_ISSY_MAX_LEN: usize = ISSY_LONG_LEN;

/// DNP counter length when NPD is active (EN 302 755 §5.1.5/§5.1.8).
const NM_DNP_LEN: usize = 1;

/// Largest possible NM per-UP stride: CRC-8 + 187-byte UP + long ISSY + DNP.
const NM_MAX_STRIDE: usize = NM_UP_SIZE + NM_ISSY_MAX_LEN + NM_DNP_LEN;

/// MPEG-2 sync byte that CRC-8 replaces in NM (ISO/IEC 13818-1 §2.4.3.2; the
/// same value as `mpeg_ts::ts::TS_SYNC_BYTE`, stated here because this crate
/// has no `mpeg-ts` dependency).
pub const TS_SYNC_BYTE: u8 = 0x47;

/// `SYNCD` value meaning no user packet starts in the data field, so all of
/// it continues the carried-over partial packet (EN 302 755 Table 2).
pub const SYNCD_NO_UP_START: u16 = 0xFFFF;

const BITS_PER_BYTE: u16 = u8::BITS as u16;

/// Derive the Normal-Mode per-UP stride (bytes) from a parsed BBHEADER, for
/// Transport Stream input — EN 302 755 §5.1.8 ("Normal Mode, GFPS and TS").
///
/// The transmitted UP is `CRC-8 (1) + original UP minus sync (187) + ISSY (0,
/// 2 or 3, per MATYPE ISSYI) + DNP (0 or 1, per MATYPE NPD)`; the clause's bit
/// walk shows this is exactly what the final `UPL` field (in bits) counts, so
/// the stride is read back from `UPL` rather than re-derived from the ISSYI/
/// NPD flags alone (the ISSY short/long form is signalled inside the ISSY
/// field itself, not in the header).
///
/// Returns `None` when `UPL` is zero/not byte-aligned, shorter than a bare
/// `CRC-8 + 187-byte UP`, or implies an ISSY byte count that cannot occur
/// (anything other than 0 with ISSYI=0, or 2/3 with ISSYI=1) — the frame is
/// then treated as unsupported/malformed rather than mis-framed at a fixed
/// stride.
#[must_use]
pub fn nm_stride_bytes(hdr: &Bbheader) -> Option<usize> {
    let upl = hdr.upl;
    if upl == 0 || !upl.is_multiple_of(BITS_PER_BYTE) {
        return None;
    }
    let stride = (upl / BITS_PER_BYTE) as usize;
    let extra = stride.checked_sub(NM_UP_SIZE)?;
    let dnp_len = usize::from(hdr.matype.npd);
    let issy_len = extra.checked_sub(dnp_len)?;
    let issy_ok = if hdr.matype.issyi {
        issy_len == ISSY_SHORT_LEN || issy_len == ISSY_LONG_LEN
    } else {
        issy_len == 0
    };
    if !issy_ok {
        return None;
    }
    Some(stride)
}

/// Iterator over NM TS user packets.
///
/// Each item is a `[u8; 188]` with the sync byte restored to 0x47,
/// replacing the CRC-8 byte that occupies position 0 in the data field. Any
/// trailing ISSY/DNP bytes included in `stride` (see [`nm_stride_bytes`]) are
/// skipped, not copied into the packet.
///
/// This is the lean, no-BBHEADER-overhead iterator: it trusts the caller's
/// `stride` and does not verify the per-UP CRC-8. [`up_iter`] derives `stride`
/// from a [`Bbheader`]; for CRC-8-verified, carry-over-aware extraction with
/// diagnostics use [`CarryOverExtractor`] instead.
#[derive(Clone, Copy)]
#[cfg_attr(feature = "yoke", derive(yoke::Yokeable))]
pub struct NmTsIter<'a> {
    data: &'a [u8],
    pos: usize,
    stride: usize,
}

impl<'a> NmTsIter<'a> {
    /// Create a new NM TS user packet iterator.
    ///
    /// `data` is the full data field (after skipping SYNCD bytes if already
    /// aligned). The iterator starts at byte 0 of `data`. `stride` is the
    /// per-UP byte stride (see [`nm_stride_bytes`]); a `stride` of 0 makes the
    /// iterator yield nothing, so a caller unable to determine a valid stride
    /// can pass 0 instead of guessing.
    ///
    /// # Errors
    ///
    /// [`Error::InvalidStride`] when `0 < stride < NM_UP_SIZE`: every UP is
    /// copied as 188 bytes (`CRC-8 + 187`), so a shorter stride cannot frame a
    /// user packet (EN 302 755 §5.1.8).
    pub fn new(data: &'a [u8], stride: usize) -> Result<Self> {
        if stride != 0 && stride < NM_UP_SIZE {
            return Err(Error::InvalidStride {
                stride,
                min: NM_UP_SIZE,
            });
        }
        Ok(Self {
            data,
            pos: 0,
            stride,
        })
    }

    /// Return the unconsumed tail of the data field.
    pub fn remaining(self) -> &'a [u8] {
        self.data.get(self.pos..).unwrap_or(&[])
    }
}

impl Iterator for NmTsIter<'_> {
    type Item = [u8; NM_UP_SIZE];

    fn next(&mut self) -> Option<Self::Item> {
        if self.stride == 0 {
            return None;
        }
        let end = self.pos.checked_add(self.stride)?;
        if end > self.data.len() {
            return None;
        }
        let mut pkt = [0u8; NM_UP_SIZE];
        pkt[0] = TS_SYNC_BYTE; // Replace CRC-8 byte with sync byte
        pkt[1..].copy_from_slice(&self.data[self.pos + 1..self.pos + NM_UP_SIZE]);
        self.pos += self.stride;
        Some(pkt)
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        if self.stride == 0 {
            return (0, Some(0));
        }
        let remaining = self.data.len().saturating_sub(self.pos);
        let count = remaining / self.stride;
        (count, Some(count))
    }
}

/// Iterator over HEM TS user packets.
///
/// Each item is a `[u8; 188]` with the sync byte prepended (0x47).
/// The 187-byte user packets in the data field have no sync byte.
/// If NPD is active, DNP bytes are skipped automatically.
#[derive(Clone, Copy)]
#[cfg_attr(feature = "yoke", derive(yoke::Yokeable))]
pub struct HemTsIter<'a> {
    data: &'a [u8],
    pos: usize,
    npd: bool,
}

impl<'a> HemTsIter<'a> {
    /// Create a new HEM TS user packet iterator.
    ///
    /// `data` is the full data field (after skipping SYNCD bytes if
    /// already aligned). The iterator starts at byte 0 of `data`.
    pub fn new(data: &'a [u8], npd: bool) -> Self {
        Self { data, pos: 0, npd }
    }

    /// Return the unconsumed tail of the data field.
    pub fn remaining(self) -> &'a [u8] {
        self.data.get(self.pos..).unwrap_or(&[])
    }
}

impl Iterator for HemTsIter<'_> {
    type Item = [u8; NM_UP_SIZE];

    fn next(&mut self) -> Option<Self::Item> {
        let stride = HEM_UP_SIZE + if self.npd { 1 } else { 0 };
        if self.pos + stride > self.data.len() {
            return None;
        }
        let mut pkt = [0u8; NM_UP_SIZE];
        pkt[0] = TS_SYNC_BYTE;
        pkt[1..].copy_from_slice(&self.data[self.pos..self.pos + HEM_UP_SIZE]);
        self.pos += stride;
        Some(pkt)
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        let stride = HEM_UP_SIZE + if self.npd { 1 } else { 0 };
        let remaining = self.data.len().saturating_sub(self.pos);
        let count = remaining / stride;
        (count, Some(count))
    }
}

/// Concrete user-packet iterator returned by [`up_iter`].
///
/// Selects NM or HEM iteration at runtime without heap allocation or
/// dynamic dispatch — the mode is baked into the variant.
#[derive(Clone, Copy)]
#[non_exhaustive]
pub enum UpIter<'a> {
    /// Normal Mode iteration.
    Normal(NmTsIter<'a>),
    /// High Efficiency Mode iteration.
    HighEfficiency(HemTsIter<'a>),
}

impl Iterator for UpIter<'_> {
    type Item = [u8; NM_UP_SIZE];

    fn next(&mut self) -> Option<Self::Item> {
        match self {
            Self::Normal(it) => it.next(),
            Self::HighEfficiency(it) => it.next(),
        }
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        match self {
            Self::Normal(it) => it.size_hint(),
            Self::HighEfficiency(it) => it.size_hint(),
        }
    }
}

/// Build an appropriate user-packet iterator for the given BBHEADER.
///
/// Returns either an NM or HEM iterator depending on the detected mode.
/// The caller must handle SYNCD alignment before calling this — typically
/// by skipping `syncd / 8` bytes at the start of the data field.
///
/// For NM, the stride is derived from `UPL`/ISSYI/NPD via [`nm_stride_bytes`];
/// when that isn't a valid stride (see its docs) the returned iterator yields
/// nothing rather than mis-framing at a fixed 188 bytes.
pub fn up_iter<'a>(data: &'a [u8], bbheader: &Bbheader) -> UpIter<'a> {
    match bbheader.mode {
        Mode::Normal => {
            // `nm_stride_bytes` only yields strides >= NM_UP_SIZE (or None -> 0,
            // the always-valid "yield nothing" stride), so the checked
            // constructor's invariant holds by construction.
            let stride = nm_stride_bytes(bbheader).unwrap_or(0);
            let it = NmTsIter {
                data,
                pos: 0,
                stride,
            };
            UpIter::Normal(it)
        }
        Mode::HighEfficiency => UpIter::HighEfficiency(HemTsIter::new(data, bbheader.matype.npd)),
    }
}

/// Stateful UP extractor that carries partial user packets across BBFrame
/// boundaries — a single UP can span multiple frames, especially in HEM
/// where stride=187 bytes.
///
/// Use `feed_nm` / `feed_hem` per received frame; the returned Vec holds
/// whichever 188-byte TS packets completed during that frame.
///
/// Diagnostic counters are accumulated and exposed via [`stats`](CarryOverExtractor::stats).
pub struct CarryOverExtractor {
    /// Partial TS packet being assembled (sync byte position 0). Sized for
    /// the longest possible NM stride (CRC-8 + UP + ISSY + DNP); HEM only
    /// ever fills the first `HEM_UP_SIZE + 1` bytes of it.
    buf: [u8; NM_MAX_STRIDE],
    /// Bytes already written into `buf`.
    pos: usize,
    /// Mode and stride the carried `pos` bytes were collected under. A frame
    /// whose layout differs cannot continue that carry.
    carry_layout: Option<(Mode, usize)>,
    /// Rolling NM UP-level CRC-8 chain state: the CRC-8 computed over the
    /// last fully-assembled NM UP's content, checked against the next UP's
    /// leading (CRC) byte. `None` when no chain is established yet, or right
    /// after a resync (`partial_discards`) breaks it.
    nm_crc_state: Option<u8>,
    /// Diagnostic counters (see [`CarryOverStats`]).
    stats: CarryOverStats,
}

impl Default for CarryOverExtractor {
    fn default() -> Self {
        Self {
            buf: [0u8; NM_MAX_STRIDE],
            pos: 0,
            carry_layout: None,
            nm_crc_state: None,
            stats: CarryOverStats::default(),
        }
    }
}

/// Diagnostic counters for a [`CarryOverExtractor`], read via
/// [`CarryOverExtractor::stats`].
///
/// The extractor stays resilient (it never errors or panics on wire-derived
/// input — bad frames are skipped so a stream keeps flowing). These counters
/// make the otherwise-silent skips observable. Note the distinction:
/// `npd_unsupported` counts **valid data we failed to recover** (a capability
/// gap), whereas the others count malformed/misrouted input.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct CarryOverStats {
    /// HEM frames skipped because Null-Packet-Deletion (DNP) reinsertion is not
    /// implemented. These carry **valid** user packets that are NOT recovered —
    /// a known capability gap, not wire corruption. **Non-zero means real data
    /// was dropped**; treat it as a signal that NPD-HEM input is unsupported.
    pub npd_unsupported: u64,
    /// Frames whose 10-byte BBHEADER failed to parse.
    pub header_parse_failures: u64,
    /// Frames fed to the wrong mode path (an NM header to `feed_hem_into`, or a
    /// HEM header to `feed_nm_into`).
    pub mode_mismatches: u64,
    /// Carried-over partial user packets discarded on a SYNCD/stride mismatch
    /// (the extractor resynchronised at the frame's SYNCD).
    pub partial_discards: u64,
    /// NM frames whose `UPL` (adjusted for ISSYI/NPD per EN 302 755 §5.1.8)
    /// did not yield a valid per-UP stride — see [`nm_stride_bytes`]. The
    /// frame is skipped rather than mis-framed at a fixed 188-byte stride.
    pub nm_upl_invalid: u64,
    /// NM UP-level CRC-8 mismatches (EN 302 755 §5.1.6): the CRC-8 carried as
    /// the leading byte of a transmitted UP (the *previous* UP's trailer, per
    /// §5.1.8 figure 5) did not match the recomputed CRC-8 of that previous
    /// UP's content. The packet is still emitted, but is flagged with the
    /// Transport Error Indicator (TEI, ISO/IEC 13818-1 §2.4.3.2) so
    /// downstream receivers see it as corrupt.
    pub crc8_mismatches: u64,
}

impl CarryOverExtractor {
    /// Create a fresh extractor with no carried-over state.
    pub fn new() -> Self {
        Self::default()
    }

    /// Diagnostic counters accumulated across all `feed_*` calls — see
    /// [`CarryOverStats`]. Check `npd_unsupported` in particular: a non-zero
    /// value means valid HEM frames were dropped (NPD reinsertion unsupported).
    #[must_use]
    pub fn stats(&self) -> CarryOverStats {
        self.stats
    }

    /// Feed a HEM BBFrame's header + data field. Returns any TS packets that
    /// completed during this frame.
    ///
    /// `npd` is the MATYPE-1 NPD flag for the frame — when true the stream
    /// would additionally carry DNP bytes between UPs. NPD reinsertion is
    /// NOT YET implemented here; callers must not pass `npd=true` until
    /// the DNP path lands.
    pub fn feed_hem(
        &mut self,
        bbheader_bytes: &[u8; BBHEADER_LEN],
        data_field: &[u8],
        npd: bool,
    ) -> Vec<[u8; NM_UP_SIZE]> {
        let mut out = Vec::new();
        self.feed_hem_into(bbheader_bytes, data_field, npd, &mut out);
        out
    }

    /// Buffer-reusing variant of [`feed_hem`](Self::feed_hem). Clears `out`,
    /// then appends the TS packets that completed during this frame. Reuse the
    /// same `Vec` across frames to avoid a per-frame heap allocation.
    pub fn feed_hem_into(
        &mut self,
        bbheader_bytes: &[u8; BBHEADER_LEN],
        data_field: &[u8],
        npd: bool,
        out: &mut Vec<[u8; NM_UP_SIZE]>,
    ) {
        out.clear();
        // NPD/DNP reinsertion is not yet implemented; rather than panic on
        // wire-derived input, produce no output (out is already cleared).
        if npd {
            self.stats.npd_unsupported += 1;
            return;
        }
        let hdr = match Bbheader::parse(bbheader_bytes) {
            Ok(h) => h,
            Err(_) => {
                self.stats.header_parse_failures += 1;
                return;
            }
        };
        // Mismatched mode (caller fed a non-HEM header): no output, no panic.
        if hdr.mode != Mode::HighEfficiency {
            self.stats.mode_mismatches += 1;
            return;
        }

        let stride = HEM_UP_SIZE;
        self.drop_carry_on_layout_change(Mode::HighEfficiency, stride);
        // SYNCD=0xFFFF (65535) means "no UP starts in the DATA FIELD" — the
        // entire data field is a continuation of the carried-over partial UP.
        // EN 302 755 Table 2.
        let all_continuation = hdr.syncd == SYNCD_NO_UP_START;
        let syncd_bytes = if all_continuation {
            0
        } else {
            (hdr.syncd / BITS_PER_BYTE) as usize
        };
        let dfl_bytes = (hdr.dfl / BITS_PER_BYTE) as usize;
        let data = &data_field[..dfl_bytes.min(data_field.len())];

        let mut i = syncd_bytes;
        if all_continuation {
            if self.pos == 0 {
                return;
            }
            let take = data.len().min(stride + 1 - self.pos);
            self.buf[self.pos..self.pos + take].copy_from_slice(&data[..take]);
            self.pos += take;
            if self.pos < stride + 1 {
                return;
            }
            self.buf[0] = TS_SYNC_BYTE;
            out.push(self.buf[..NM_UP_SIZE].try_into().expect("188 bytes"));
            self.pos = 0;
            i = take;
        } else if self.pos > 0 {
            let need = stride + 1 - self.pos; // +1 for the sync byte we'll prepend
            if syncd_bytes == need && data.len() >= need {
                self.buf[self.pos..self.pos + need].copy_from_slice(&data[..need]);
                self.buf[0] = TS_SYNC_BYTE;
                out.push(self.buf[..NM_UP_SIZE].try_into().expect("188 bytes"));
                self.pos = 0;
            } else {
                // Stride mismatch — discard partial and resync to syncd.
                self.stats.partial_discards += 1;
                self.pos = 0;
            }
        }

        while i + stride <= data.len() {
            // HEM: 187 bytes of UP, prepend sync byte.
            self.buf[0] = TS_SYNC_BYTE;
            self.buf[1..1 + stride].copy_from_slice(&data[i..i + stride]);
            out.push(self.buf[..NM_UP_SIZE].try_into().expect("188 bytes"));
            i += stride;
        }

        // Buffer trailing partial packet (may be filled by next frame).
        if i < data.len() {
            let tail = (data.len() - i).min(stride);
            // Store at offset 1 (reserving byte 0 for the sync we prepend later).
            self.buf[1..1 + tail].copy_from_slice(&data[i..i + tail]);
            self.pos = 1 + tail;
            self.carry_layout = Some((Mode::HighEfficiency, stride));
        } else {
            self.pos = 0;
        }
    }

    /// Feed an NM BBFrame. The per-UP stride is derived from `UPL`/ISSYI/NPD
    /// (see [`nm_stride_bytes`]); `byte[0]` of each transmitted UP is the
    /// CRC-8 of the previous UP (EN 302 755 §5.1.8 figure 5) and gets
    /// replaced with 0x47 after being checked against the recomputed CRC-8 —
    /// see [`CarryOverStats::crc8_mismatches`].
    pub fn feed_nm(
        &mut self,
        bbheader_bytes: &[u8; BBHEADER_LEN],
        data_field: &[u8],
    ) -> Vec<[u8; NM_UP_SIZE]> {
        let mut out = Vec::new();
        self.feed_nm_into(bbheader_bytes, data_field, &mut out);
        out
    }

    /// Buffer-reusing variant of [`feed_nm`](Self::feed_nm). Clears `out`, then
    /// appends the TS packets that completed during that frame. Reuse the same
    /// `Vec` across frames to avoid a per-frame heap allocation.
    pub fn feed_nm_into(
        &mut self,
        bbheader_bytes: &[u8; BBHEADER_LEN],
        data_field: &[u8],
        out: &mut Vec<[u8; NM_UP_SIZE]>,
    ) {
        out.clear();
        let hdr = match Bbheader::parse(bbheader_bytes) {
            Ok(h) => h,
            Err(_) => {
                self.stats.header_parse_failures += 1;
                self.discard_carry();
                return;
            }
        };
        // Mismatched mode (caller fed a non-NM header): no output, no panic.
        if hdr.mode != Mode::Normal {
            self.stats.mode_mismatches += 1;
            self.discard_carry();
            return;
        }

        let stride = match nm_stride_bytes(&hdr) {
            Some(s) => s,
            None => {
                // UPL/ISSYI/NPD don't describe a valid stride — skip this
                // frame rather than mis-frame it at a fixed 188 bytes.
                self.stats.nm_upl_invalid += 1;
                self.discard_carry();
                return;
            }
        };
        self.drop_carry_on_layout_change(Mode::Normal, stride);
        // SYNCD=0xFFFF (65535) means "no UP starts in the DATA FIELD" — the
        // entire data field is a continuation of the carried-over partial UP.
        // EN 302 755 Table 2.
        let all_continuation = hdr.syncd == SYNCD_NO_UP_START;
        let syncd_bytes = if all_continuation {
            0
        } else {
            (hdr.syncd / BITS_PER_BYTE) as usize
        };
        let dfl_bytes = (hdr.dfl / BITS_PER_BYTE) as usize;
        let data = &data_field[..dfl_bytes.min(data_field.len())];

        let mut i = syncd_bytes;
        if all_continuation {
            if self.pos == 0 {
                return;
            }
            let take = data.len().min(stride - self.pos);
            self.buf[self.pos..self.pos + take].copy_from_slice(&data[..take]);
            self.pos += take;
            if self.pos < stride {
                return;
            }
            self.finish_nm_up(stride, out);
            self.pos = 0;
            i = take;
        } else if self.pos > 0 {
            let need = stride - self.pos;
            if syncd_bytes == need && data.len() >= need {
                self.buf[self.pos..self.pos + need].copy_from_slice(&data[..need]);
                self.finish_nm_up(stride, out);
                self.pos = 0;
            } else {
                // Stride mismatch — discard partial and resync to syncd. The
                // CRC-8 chain no longer correlates across the gap.
                self.stats.partial_discards += 1;
                self.discard_carry();
            }
        }

        while i + stride <= data.len() {
            self.buf[..stride].copy_from_slice(&data[i..i + stride]);
            self.finish_nm_up(stride, out);
            i += stride;
        }

        // Buffer trailing partial.
        if i < data.len() {
            let tail = (data.len() - i).min(stride);
            self.buf[..tail].copy_from_slice(&data[i..i + tail]);
            self.pos = tail;
            self.carry_layout = Some((Mode::Normal, stride));
        } else {
            self.pos = 0;
        }
    }

    pub(crate) fn discard_carry(&mut self) {
        self.pos = 0;
        self.carry_layout = None;
        self.nm_crc_state = None;
    }

    fn drop_carry_on_layout_change(&mut self, mode: Mode, stride: usize) {
        if self.pos > 0 && self.carry_layout != Some((mode, stride)) {
            self.stats.partial_discards += 1;
            self.discard_carry();
        }
    }

    /// Finish one fully-buffered NM UP of `stride` bytes in `self.buf`:
    /// check the leading CRC-8 byte (the previous UP's trailer, EN 302 755
    /// §5.1.8 figure 5) against the CRC-8 recomputed from that previous UP's
    /// content when a chain is established, emit the reconstructed 188-byte
    /// TS packet (sync byte restored, any ISSY/DNP trailer dropped), then
    /// extend the chain with this UP's own CRC-8 for the next call.
    ///
    /// If the CRC-8 check fails, the Transport Error Indicator (TEI) bit
    /// is set in the output packet to flag the corruption to downstream
    /// receivers (EN 302 755 §5.1.6).
    fn finish_nm_up(&mut self, stride: usize, out: &mut Vec<[u8; NM_UP_SIZE]>) {
        let raw_crc_byte = self.buf[0];
        let mut crc_failed = false;
        if let Some(expected) = self.nm_crc_state
            && raw_crc_byte != expected
        {
            self.stats.crc8_mismatches += 1;
            crc_failed = true;
        }
        // CRC-8 covers the UPL-8 bits of the UP after sync-byte removal (EN
        // 302 755 §5.1.6), i.e. everything in this stride after the leading
        // CRC-8 byte: the 187-byte UP plus any ISSY/DNP trailer.
        self.nm_crc_state = Some(crc8(&self.buf[1..stride]));

        let mut pkt = [0u8; NM_UP_SIZE];
        pkt[0] = TS_SYNC_BYTE; // replace CRC-8 with sync byte
        pkt[1..].copy_from_slice(&self.buf[1..NM_UP_SIZE]);

        // transport_error_indicator (ISO/IEC 13818-1 §2.4.3.2).
        if crc_failed {
            pkt[1] |= TS_TEI_BIT; // Set bit 7 (TEI)
        }

        out.push(pkt);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::header::{Bbheader, Matype, Mode, TsGs};
    use alloc::vec;

    /// Plain NM header: ISSYI=0, NPD=0, so UPL=188*8=1504 and the stride is
    /// the bare `CRC-8 + 187-byte UP` (EN 302 755 §5.1.8 figure 5).
    fn make_nm_header(syncd: u16) -> Bbheader {
        Bbheader {
            matype: Matype {
                ts_gs: TsGs::Ts,
                sis: true,
                ccm: true,
                issyi: false,
                npd: false,
                ext: 0,
                isi: 0,
            },
            upl: (NM_UP_SIZE * 8) as u16,
            sync: 0x47,
            dfl: 0,
            syncd,
            mode: Mode::Normal,
            issy_in_header: None,
        }
    }

    fn make_hem_header(npd: bool) -> Bbheader {
        Bbheader {
            matype: Matype {
                ts_gs: TsGs::Ts,
                sis: true,
                ccm: true,
                issyi: false,
                npd,
                ext: 0,
                isi: 0,
            },
            upl: 0,
            sync: 0,
            dfl: 0,
            syncd: 0,
            mode: Mode::HighEfficiency,
            issy_in_header: None,
        }
    }

    #[test]
    fn nm_extracts_single_complete_up() {
        let mut data = vec![0xAA; NM_UP_SIZE];
        data[0] = 0xFF; // CRC-8 byte (will be replaced with sync)
        for (i, byte) in data.iter_mut().enumerate().skip(1) {
            *byte = i as u8;
        }

        let _hdr = make_nm_header(0);
        let pkts: Vec<_> = up_iter(&data, &_hdr).collect();

        assert_eq!(pkts.len(), 1);
        assert_eq!(pkts[0][0], TS_SYNC_BYTE);
        assert_eq!(&pkts[0][1..], &data[1..]);
    }

    #[test]
    fn nm_multiple_back_to_back_ups() {
        let num_ups = 3;
        let mut data = Vec::with_capacity(num_ups * NM_UP_SIZE);

        for i in 0..num_ups {
            data.push(0x00); // CRC-8 byte
            for j in 1..NM_UP_SIZE {
                data.push((i * 10 + j) as u8);
            }
        }

        let _hdr = make_nm_header(0);
        let pkts: Vec<_> = up_iter(&data, &_hdr).collect();

        assert_eq!(pkts.len(), num_ups);
        for pkt in &pkts {
            assert_eq!(pkt[0], TS_SYNC_BYTE);
        }
    }

    #[test]
    fn nm_partial_tail_does_not_yield() {
        let mut data = vec![0xAA; NM_UP_SIZE + 50];
        data[0] = 0xFF; // CRC-8
        for (i, byte) in data.iter_mut().enumerate().skip(1) {
            *byte = i as u8;
        }

        let _hdr = make_nm_header(0);
        let pkts: Vec<_> = up_iter(&data, &_hdr).collect();

        assert_eq!(pkts.len(), 1); // Only one complete UP
    }

    #[test]
    fn nm_stride_reflects_issyi_and_npd() {
        // ISSYI=1 (short form, 2 bytes), NPD=0 → 188+2=190.
        let mut hdr = make_nm_header(0);
        hdr.matype.issyi = true;
        hdr.upl = 190 * 8;
        assert_eq!(nm_stride_bytes(&hdr), Some(190));

        // ISSYI=1 (long form, 3 bytes), NPD=1 → 188+3+1=192.
        hdr.matype.npd = true;
        hdr.upl = 192 * 8;
        assert_eq!(nm_stride_bytes(&hdr), Some(192));

        // ISSYI=0, NPD=1 → 188+1=189.
        hdr.matype.issyi = false;
        hdr.upl = 189 * 8;
        assert_eq!(nm_stride_bytes(&hdr), Some(189));
    }

    #[test]
    fn nm_stride_rejects_upl_inconsistent_with_matype() {
        // ISSYI=0 but UPL implies a 1-byte "ISSY" (no such length exists).
        let mut hdr = make_nm_header(0);
        hdr.upl = 189 * 8;
        assert_eq!(nm_stride_bytes(&hdr), None);

        // ISSYI=1 but UPL implies a 4-byte ISSY (only 2 or 3 exist).
        hdr.matype.issyi = true;
        hdr.upl = 192 * 8;
        assert_eq!(nm_stride_bytes(&hdr), None);

        // UPL shorter than a bare CRC-8 + 187-byte UP.
        hdr.matype.issyi = false;
        hdr.upl = 100 * 8;
        assert_eq!(nm_stride_bytes(&hdr), None);

        // UPL not byte-aligned, or zero.
        hdr.upl = 1;
        assert_eq!(nm_stride_bytes(&hdr), None);
        hdr.upl = 0;
        assert_eq!(nm_stride_bytes(&hdr), None);
    }

    #[test]
    fn nm_invalid_upl_bumps_stat_not_fixed_188_stride() {
        // BUG (#1033): a header whose UPL doesn't describe a valid stride
        // must be skipped, not silently mis-framed at a hardcoded 188 bytes.
        let mut hdr = make_nm_header(0);
        hdr.upl = 1; // not byte-aligned
        hdr.dfl = (NM_UP_SIZE * 8) as u16;
        let header_bytes = hdr.serialize().unwrap();

        let mut extractor = CarryOverExtractor::new();
        let pkts = extractor.feed_nm(&header_bytes, &[0xAAu8; NM_UP_SIZE]);
        assert!(pkts.is_empty());
        assert_eq!(extractor.stats().nm_upl_invalid, 1);
    }

    #[test]
    fn nm_crc8_mismatch_detected_across_two_ups() {
        // Two back-to-back plain (no ISSY/DNP) UPs. The second UP's leading
        // byte should be crc8 of the first UP's 187-byte content; corrupt it
        // and confirm the mismatch is flagged (W-BB-1). The packet is emitted
        // with TEI (Transport Error Indicator) set to flag the corruption.
        let up_a = [0x11u8; NM_UP_SIZE - 1];
        let up_b = [0x22u8; NM_UP_SIZE - 1];
        let correct_crc = crc8(&up_a);

        let mut data = Vec::with_capacity(NM_UP_SIZE * 2);
        data.push(0xEE); // first UP's leading byte: no predecessor, unchecked
        data.extend_from_slice(&up_a);
        data.push(correct_crc ^ 0x01); // deliberately wrong
        data.extend_from_slice(&up_b);

        let mut hdr = make_nm_header(0);
        hdr.dfl = (data.len() * 8) as u16;
        let header_bytes = hdr.serialize().unwrap();
        let mut extractor = CarryOverExtractor::new();
        let pkts = extractor.feed_nm(&header_bytes, &data);

        assert_eq!(pkts.len(), 2);
        // First packet has no CRC predecessor, so no TEI.
        assert_eq!(pkts[0][0], TS_SYNC_BYTE);
        assert_eq!(&pkts[0][1..], &up_a[..]);
        assert_eq!(pkts[0][1] & 0x80, 0, "first packet must not have TEI");

        // Second packet's CRC failed, so TEI must be set (ISO/IEC 13818-1 §2.4.3.2).
        assert_eq!(pkts[1][0], TS_SYNC_BYTE);
        assert_eq!(pkts[1][1] & 0x80, 0x80, "TEI must be set when CRC-8 fails");
        // The rest of the payload (except the TEI bit in byte 1) matches up_b.
        assert_eq!(
            pkts[1][1] & 0x7F,
            up_b[0],
            "payload byte 0 matches (with TEI masked out)"
        );
        assert_eq!(&pkts[1][2..], &up_b[1..], "remaining payload bytes match");
        assert_eq!(extractor.stats().crc8_mismatches, 1);
    }

    #[test]
    fn nm_crc8_matches_when_correct() {
        let up_a = [0x33u8; NM_UP_SIZE - 1];
        let up_b = [0x44u8; NM_UP_SIZE - 1];
        let correct_crc = crc8(&up_a);

        let mut data = Vec::with_capacity(NM_UP_SIZE * 2);
        data.push(0xEE);
        data.extend_from_slice(&up_a);
        data.push(correct_crc);
        data.extend_from_slice(&up_b);

        let mut hdr = make_nm_header(0);
        hdr.dfl = (data.len() * 8) as u16;
        let header_bytes = hdr.serialize().unwrap();
        let mut extractor = CarryOverExtractor::new();
        let pkts = extractor.feed_nm(&header_bytes, &data);

        assert_eq!(pkts.len(), 2);
        assert_eq!(extractor.stats().crc8_mismatches, 0);
    }

    #[test]
    fn nm_crc_byte_replaced_with_sync_only() {
        let mut data = vec![0u8; NM_UP_SIZE];
        data[0] = 0x42; // Some CRC value
        data[1] = 0x47; // Actual sync byte in payload position 1
        for (i, byte) in data.iter_mut().enumerate().skip(2) {
            *byte = i as u8;
        }

        let _hdr = make_nm_header(0);
        let pkt = up_iter(&data, &_hdr).next().unwrap();

        assert_eq!(pkt[0], TS_SYNC_BYTE); // CRC replaced
        assert_eq!(pkt[1], 0x47); // Original byte preserved
        assert_eq!(&pkt[2..], &data[2..]);
    }

    #[test]
    fn hem_extracts_up_with_sync_prepend() {
        let data: Vec<u8> = (0..HEM_UP_SIZE as u8).cycle().take(HEM_UP_SIZE).collect();
        let mut expected = [0u8; NM_UP_SIZE];
        expected[0] = TS_SYNC_BYTE;
        expected[1..].copy_from_slice(&data[..HEM_UP_SIZE]);

        let _hdr = make_hem_header(false);
        let pkt = up_iter(&data, &_hdr).next().unwrap();

        assert_eq!(pkt, expected);
    }

    #[test]
    fn hem_multiple_ups_without_npd() {
        let num_ups = 3;
        let data = vec![0xAB; num_ups * HEM_UP_SIZE];
        let expected: [u8; NM_UP_SIZE] = {
            let mut e = [0xAB; NM_UP_SIZE];
            e[0] = TS_SYNC_BYTE;
            e
        };

        let _hdr = make_hem_header(false);
        let pkts: Vec<_> = up_iter(&data, &_hdr).collect();

        assert_eq!(pkts.len(), num_ups);
        for pkt in &pkts {
            assert_eq!(*pkt, expected);
        }
    }

    #[test]
    fn hem_with_npd_skips_dnp_bytes() {
        let up_size = HEM_UP_SIZE;
        let num_ups = 2;
        // Each UP followed by a DNP byte
        let stride = up_size + 1;
        let mut data = Vec::with_capacity(num_ups * stride);

        for i in 0..num_ups {
            for j in 0..up_size {
                data.push((i * up_size + j) as u8);
            }
            data.push(i as u8); // DNP counter
        }

        let _hdr = make_hem_header(true);
        let pkts: Vec<_> = up_iter(&data, &_hdr).collect();

        assert_eq!(pkts.len(), num_ups);
        for (i, pkt) in pkts.iter().enumerate() {
            assert_eq!(pkt[0], TS_SYNC_BYTE);
            // Verify the 187 bytes match the expected slice
            let offset = i * stride;
            assert_eq!(&pkt[1..], &data[offset..offset + up_size]);
        }
    }

    #[test]
    fn nm_iter_rejects_short_stride_and_survives_hostile_input() {
        let data = vec![0xAA; 400];
        for stride in [1usize, 2, 100, NM_UP_SIZE - 1] {
            assert_eq!(
                NmTsIter::new(&data, stride).err(),
                Some(Error::InvalidStride {
                    stride,
                    min: NM_UP_SIZE
                })
            );
        }
        // stride 0 stays the documented empty iterator.
        assert_eq!(NmTsIter::new(&data, 0).unwrap().count(), 0);
        // Huge stride: pos + stride must not overflow.
        assert_eq!(NmTsIter::new(&data, usize::MAX).unwrap().count(), 0);
        // Short data with a valid stride yields nothing, never panics.
        assert_eq!(NmTsIter::new(&data[..100], NM_UP_SIZE).unwrap().count(), 0);
    }

    #[test]
    fn nm_remaining_returns_unconsumed_tail() {
        let data = vec![0xAA; NM_UP_SIZE * 2 + 50];
        let _hdr = make_nm_header(0);
        let mut iter = NmTsIter::new(&data, NM_UP_SIZE).unwrap();

        let _p1 = iter.next().unwrap();
        let _p2 = iter.next().unwrap();
        let remaining = iter.remaining();

        assert_eq!(remaining.len(), 50);
    }

    #[test]
    fn hem_remaining_returns_unconsumed_tail() {
        let data = vec![0xAA; HEM_UP_SIZE * 2 + 30];
        let _hdr = make_hem_header(false);
        let mut iter = HemTsIter::new(&data, false);

        let _p1 = iter.next().unwrap();
        let _p2 = iter.next().unwrap();
        let remaining = iter.remaining();

        assert_eq!(remaining.len(), 30);
    }

    #[test]
    fn empty_data_yields_nothing() {
        let _hdr = make_nm_header(0);
        let pkts: Vec<_> = up_iter(&[], &_hdr).collect();
        assert!(pkts.is_empty());
    }

    #[test]
    fn data_shorter_than_one_up_yields_nothing() {
        let data = vec![0xAA; 100]; // Less than NM_UP_SIZE or HEM_UP_SIZE
        let _hdr = make_nm_header(0);
        let pkts: Vec<_> = up_iter(&data, &_hdr).collect();
        assert!(pkts.is_empty());
    }

    #[test]
    fn carry_over_extractor_emits_ts_across_two_bbframes_hem() {
        // Two HEM BBFrames where the first ends with a partial UP (70 bytes) and
        // the second completes it (117 bytes) then starts a new UP.
        let make_hem_header = |syncd_bits: u16, dfl_bits: u16| -> [u8; 10] {
            let mut h = [0u8; 10];
            // MATYPE-1: TS=0b11 → 0xC0, SIS=1 → 0x20, CCM=1 → 0x10, ISSYI=0, NPD=0, EXT=0
            h[0] = 0xF0;
            h[1] = 0x00; // ISI=0
            // UPL=0 (ignored in HEM)
            h[2] = 0x00;
            h[3] = 0x00;
            h[4] = (dfl_bits >> 8) as u8;
            h[5] = (dfl_bits & 0xFF) as u8;
            h[6] = 0x00; // sync (ignored in HEM)
            h[7] = (syncd_bits >> 8) as u8;
            h[8] = (syncd_bits & 0xFF) as u8;
            // byte 9 = CRC-8 XOR MODE with MODE=1 for HEM
            let crc = crate::crc::crc8(&h[..9]);
            h[9] = crc ^ 1;
            h
        };

        // Two BBFrames, each 70 data bytes. Pattern: each data byte is (frame << 4) | offset_lo.
        // We expect CarryOverExtractor to produce 0 packets on frame1 (partial tail),
        // then 1 on frame2 (187-byte completion across the boundary).
        let frame1_data = (0..70u8).map(|i| 0xA0 | (i & 0x0F)).collect::<Vec<u8>>();
        let frame2_data = (0..200u8).map(|i| 0xB0 | (i & 0x0F)).collect::<Vec<u8>>();
        let hdr1 = make_hem_header(0, (frame1_data.len() * 8) as u16);
        let hdr2 = make_hem_header(0, (frame2_data.len() * 8) as u16);

        let mut extractor = CarryOverExtractor::new();
        let packets1 = extractor.feed_hem(&hdr1, &frame1_data, false);
        assert_eq!(packets1.len(), 0, "70 bytes (< 187) must not yet emit a UP");

        let packets2 = extractor.feed_hem(&hdr2, &frame2_data, false);
        assert!(!packets2.is_empty(), "boundary UP should complete");
        assert_eq!(
            packets2[0][0], 0x47,
            "first emitted packet has sync byte prepended"
        );
    }

    #[test]
    fn carry_over_hem_completion_success_path() {
        // Exercises the carry-over COMPLETION path (feed_hem_into success branch
        // `syncd_bytes == need`): frame2's syncd must point exactly past the bytes
        // that finish frame1's partial UP. The sibling test above uses syncd=0, so
        // it hits the discard branch instead — this one covers the success branch.
        let make_hem_header = |syncd_bits: u16, dfl_bits: u16| -> [u8; 10] {
            let mut h = [0u8; 10];
            h[0] = 0xF0; // TS, SIS, CCM (HEM via byte-9 MODE xor)
            h[4] = (dfl_bits >> 8) as u8;
            h[5] = (dfl_bits & 0xFF) as u8;
            h[7] = (syncd_bits >> 8) as u8;
            h[8] = (syncd_bits & 0xFF) as u8;
            h[9] = crate::crc::crc8(&h[..9]) ^ 1; // MODE=1 (HEM)
            h
        };

        // Frame1: 70-byte partial UP → after it, extractor.pos = 1 + 70 = 71.
        let frame1: Vec<u8> = (0..70u8).map(|i| 0xA0 | (i & 0x0F)).collect();
        // need = HEM_UP_SIZE(187) + 1 - pos(71) = 117. syncd must equal `need`.
        let need = 117usize;
        // Frame2: `need` completion bytes, then one fresh 187-byte UP.
        let frame2: Vec<u8> = (0..(need + HEM_UP_SIZE) as u16)
            .map(|i| 0xB0 | (i & 0x0F) as u8)
            .collect();
        let h1 = make_hem_header(0, (frame1.len() * 8) as u16);
        let h2 = make_hem_header((need * 8) as u16, (frame2.len() * 8) as u16);

        let mut ex = CarryOverExtractor::new();
        let p1 = ex.feed_hem(&h1, &frame1, false);
        assert_eq!(p1.len(), 0, "frame1's 70-byte partial emits nothing yet");

        let p2 = ex.feed_hem(&h2, &frame2, false);
        assert_eq!(
            ex.stats().partial_discards,
            0,
            "completion path must be taken, NOT the discard branch"
        );
        assert_eq!(p2.len(), 2, "completed boundary UP + one fresh UP");
        // Completed UP = sync + frame1's 70 carried bytes + frame2's 117 completion bytes.
        assert_eq!(p2[0][0], TS_SYNC_BYTE);
        assert_eq!(&p2[0][1..71], &frame1[..]);
        assert_eq!(&p2[0][71..188], &frame2[..need]);
        // Fresh UP = sync + frame2[need..need+187].
        assert_eq!(p2[1][0], TS_SYNC_BYTE);
        assert_eq!(&p2[1][1..188], &frame2[need..need + HEM_UP_SIZE]);
    }

    #[test]
    fn feed_into_matches_allocating_api() {
        // Run the same two-frame HEM sequence (partial UP carried across the
        // boundary) through the allocating `feed_hem` and the buffer-reusing
        // `feed_hem_into` (one Vec reused across both frames). Identical output
        // proves `_into` clears + appends equivalently — if it failed to clear,
        // frame 2's buffer would still hold frame 1's packets and diverge.
        let make_hem_header = |syncd_bits: u16, dfl_bits: u16| -> [u8; 10] {
            let mut h = [0u8; 10];
            h[0] = 0xF0;
            h[4] = (dfl_bits >> 8) as u8;
            h[5] = (dfl_bits & 0xFF) as u8;
            h[7] = (syncd_bits >> 8) as u8;
            h[8] = (syncd_bits & 0xFF) as u8;
            let crc = crate::crc::crc8(&h[..9]);
            h[9] = crc ^ 1;
            h
        };
        let f1 = (0..70u8).map(|i| 0xA0 | (i & 0x0F)).collect::<Vec<u8>>();
        let f2 = (0..200u8).map(|i| 0xB0 | (i & 0x0F)).collect::<Vec<u8>>();
        let h1 = make_hem_header(0, (f1.len() * 8) as u16);
        let h2 = make_hem_header(0, (f2.len() * 8) as u16);

        let mut alloc = CarryOverExtractor::new();
        let a1 = alloc.feed_hem(&h1, &f1, false);
        let a2 = alloc.feed_hem(&h2, &f2, false);

        let mut reuse = CarryOverExtractor::new();
        let mut buf = Vec::new();
        reuse.feed_hem_into(&h1, &f1, false, &mut buf);
        let b1 = buf.clone();
        reuse.feed_hem_into(&h2, &f2, false, &mut buf);
        let b2 = buf.clone();

        assert_eq!(a1, b1, "frame 1 output matches across APIs");
        assert_eq!(
            a2, b2,
            "frame 2 (carry-over) output matches; buffer was cleared"
        );
    }

    #[test]
    fn remaining_safe_when_pos_equals_len() {
        let data = vec![0xAA; NM_UP_SIZE];
        let mut iter = NmTsIter::new(&data, NM_UP_SIZE).unwrap();
        let _p = iter.next().unwrap();
        // pos == data.len() — must not panic
        let remaining = iter.remaining();
        assert!(remaining.is_empty());
    }

    #[test]
    fn remaining_safe_when_pos_exceeds_len() {
        // Construct an iterator and manually set pos beyond data length.
        // This cannot happen through normal iteration, but the safe
        // get().unwrap_or(&[]) handles it gracefully.
        let data = vec![0xAA; 10];
        let iter = NmTsIter {
            data: &data,
            pos: 20,
            stride: NM_UP_SIZE,
        };
        let remaining = iter.remaining();
        assert!(remaining.is_empty());
    }

    /// Build a serialised HEM BBHEADER with given syncd (bits) and dfl (bits).
    fn make_hem_hdr_bytes(syncd_bits: u16, dfl_bits: u16) -> [u8; 10] {
        let hdr = Bbheader {
            matype: Matype {
                ts_gs: TsGs::Ts,
                sis: true,
                ccm: true,
                issyi: false,
                npd: false,
                ext: 0,
                isi: 0,
            },
            upl: 0,
            sync: 0,
            dfl: dfl_bits,
            syncd: syncd_bits,
            mode: crate::header::Mode::HighEfficiency,
            issy_in_header: None,
        };
        hdr.serialize().unwrap()
    }

    #[test]
    fn syncd_65535_hem_continues_carry_over_without_partial_discard() {
        // BUG 2 regression: SYNCD=65535 means "no UP starts in this DATA FIELD" —
        // the entire data field is a continuation of the carried-over partial UP.
        // The old code computed syncd_bytes = 65535/8 = 8191, which never matched
        // `need`, and took the discard branch (partial_discards++).
        //
        // Test sequence (HEM, stride=187):
        //   Frame A: data field = first 100 bytes of a 187-byte UP.
        //            SYNCD=0 (UP starts at byte 0).  Extractor must carry 100 bytes.
        //   Frame B: data field = next 87 bytes of the SAME UP.
        //            SYNCD=0xFFFF (no new UP starts).  Must APPEND to partial, emit UP.
        //   No partial_discards should occur.

        // Build recognisable UP content: bytes 0..186 = 0x00..0xBA (distinct from sync)
        let up_payload: Vec<u8> = (0u8..187).collect(); // 187 bytes

        // Frame A: send the first 100 bytes; DFL = 100*8 bits; SYNCD=0.
        let frame_a_data: Vec<u8> = up_payload[..100].to_vec();
        let hdr_a = make_hem_hdr_bytes(0, (frame_a_data.len() * 8) as u16);

        // Frame B: send the remaining 87 bytes; SYNCD=0xFFFF (no new UP starts).
        // DFL = 87*8 bits.
        let frame_b_data: Vec<u8> = up_payload[100..].to_vec();
        let hdr_b = make_hem_hdr_bytes(0xFFFF, (frame_b_data.len() * 8) as u16);

        let mut extractor = CarryOverExtractor::new();

        let pkts_a = extractor.feed_hem(&hdr_a, &frame_a_data, false);
        assert_eq!(
            pkts_a.len(),
            0,
            "frame A: 100 bytes < 187, must not emit yet"
        );

        let pkts_b = extractor.feed_hem(&hdr_b, &frame_b_data, false);
        assert_eq!(
            extractor.stats().partial_discards,
            0,
            "SYNCD=0xFFFF must NOT trigger a partial discard"
        );
        assert_eq!(
            pkts_b.len(),
            1,
            "SYNCD=0xFFFF: the UP must complete and be emitted"
        );
        assert_eq!(pkts_b[0][0], TS_SYNC_BYTE, "sync byte prepended correctly");
        // Verify the 187 payload bytes are correct: [sync][up_payload[0..187]].
        assert_eq!(
            &pkts_b[0][1..],
            up_payload.as_slice(),
            "completed UP must contain the exact original 187-byte payload"
        );
    }

    #[test]
    fn stats_count_npd_skip_and_mode_mismatch() {
        let mut ext = CarryOverExtractor::new();
        let mut out = Vec::new();

        // Valid HEM header but NPD set: unsupported → no output, counted as a
        // dropped-valid-data event (not wire corruption).
        let hem = make_hem_header(true).serialize().unwrap();
        ext.feed_hem_into(&hem, &[0u8; NM_UP_SIZE], true, &mut out);
        assert!(out.is_empty());
        assert_eq!(ext.stats().npd_unsupported, 1);

        // NM header fed to the HEM path → mode mismatch, counted.
        let nm = make_nm_header(0).serialize().unwrap();
        ext.feed_hem_into(&nm, &[0u8; NM_UP_SIZE], false, &mut out);
        assert!(out.is_empty());
        assert_eq!(ext.stats().mode_mismatches, 1);
        // Earlier counter is unchanged.
        assert_eq!(ext.stats().npd_unsupported, 1);
    }

    #[test]
    fn nm_crc8_failure_sets_tei() {
        // W-BB-1: NM CRC-8 mismatch must set TEI (Transport Error Indicator)
        // in the output packet so downstream receivers know it is corrupted.
        // (EN 302 755 §5.1.6 + ISO/IEC 13818-1 §2.4.3.2)

        // Use the same approach as nm_crc8_mismatch_detected_across_two_ups for consistency.
        let up_a = [0x11u8; NM_UP_SIZE - 1];
        let up_b = [0x22u8; NM_UP_SIZE - 1];
        let correct_crc_a = crc8(&up_a);
        let mut data = Vec::with_capacity(NM_UP_SIZE * 2);

        // Frame 1: UP A with its correct CRC-8. No predecessor check on first UP.
        data.push(0xEE); // first UP's CRC-8 byte (arbitrary, unchecked)
        data.extend_from_slice(&up_a);

        // Frame 2: UP B with a deliberately corrupted CRC-8 byte.
        let wrong_crc = correct_crc_a ^ 0x01; // flip one bit to ensure mismatch
        data.push(wrong_crc);
        data.extend_from_slice(&up_b);

        let mut hdr = make_nm_header(0);
        hdr.dfl = (data.len() * 8) as u16;
        let mut extractor = CarryOverExtractor::new();
        let pkts = extractor.feed_nm(&hdr.serialize().unwrap(), &data);

        assert_eq!(pkts.len(), 2);
        // First packet: no CRC predecessor, so no TEI.
        assert_eq!(pkts[0][1] & 0x80, 0, "first packet must not have TEI");
        // Second packet: CRC-8 mismatch must set TEI.
        assert_eq!(pkts[1][1] & 0x80, 0x80, "TEI must be set when CRC-8 fails");
        // Verify the counter was incremented.
        assert_eq!(extractor.stats().crc8_mismatches, 1);
    }

    fn nm_frame(prev_crc: u8, body: u8) -> (Vec<u8>, u8) {
        let up = [body; NM_UP_SIZE - 1];
        let mut d = vec![prev_crc];
        d.extend_from_slice(&up);
        (d, crc8(&up))
    }

    fn nm_frame_header(syncd: u16, dfl_bytes: usize) -> [u8; BBHEADER_LEN] {
        let mut h = make_nm_header(syncd);
        h.dfl = (dfl_bytes * 8) as u16;
        h.serialize().unwrap()
    }

    #[test]
    fn nm_good_packet_after_a_lost_frame_is_not_flagged_transport_error() {
        let mut ex = CarryOverExtractor::new();
        let (a, crc_a) = nm_frame(0, 0x11);
        assert_eq!(ex.feed_nm(&nm_frame_header(0, a.len()), &a).len(), 1);

        let (b, crc_b) = nm_frame(crc_a, 0x22);
        let mut bad_hdr = nm_frame_header(0, b.len());
        bad_hdr[9] ^= 0x55;
        assert!(ex.feed_nm(&bad_hdr, &b).is_empty());
        assert_eq!(ex.stats().header_parse_failures, 1);

        let (c, _) = nm_frame(crc_b, 0x33);
        let out = ex.feed_nm(&nm_frame_header(0, c.len()), &c);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0][1] & TS_TEI_BIT, 0);
        assert_eq!(ex.stats().crc8_mismatches, 0);
    }

    #[test]
    fn nm_lost_frame_also_drops_the_pending_partial_up() {
        let mut ex = CarryOverExtractor::new();
        let (a, _) = nm_frame(0, 0x11);
        assert!(ex.feed_nm(&nm_frame_header(0, 100), &a[..100]).is_empty());

        let mut bad_hdr = nm_frame_header(0, 10);
        bad_hdr[9] ^= 0x55;
        assert!(ex.feed_nm(&bad_hdr, &[0; 10]).is_empty());

        let (c, _) = nm_frame(0, 0x33);
        let out = ex.feed_nm(&nm_frame_header(0xFFFF, 88), &c[100..]);
        assert!(out.is_empty());
    }

    #[test]
    fn nm_continuation_frame_keeps_whole_ups_after_the_completed_one() {
        let mut ex = CarryOverExtractor::new();
        let (a, crc_a) = nm_frame(0, 0x11);
        let (b, _) = nm_frame(crc_a, 0x22);
        let stream: Vec<u8> = a.iter().chain(b.iter()).copied().collect();
        assert!(
            ex.feed_nm(&nm_frame_header(0, 100), &stream[..100])
                .is_empty()
        );
        let out = ex.feed_nm(&nm_frame_header(0xFFFF, stream.len() - 100), &stream[100..]);
        assert_eq!(out.len(), 2);
        assert_eq!(out[1][1], 0x22);
        assert_eq!(ex.stats().crc8_mismatches, 0);
    }

    #[test]
    fn hem_continuation_frame_keeps_whole_ups_after_the_completed_one() {
        let mut ex = CarryOverExtractor::new();
        let up = |v: u8| [v; HEM_UP_SIZE];
        let stream: Vec<u8> = up(0x11).iter().chain(up(0x22).iter()).copied().collect();
        let hem_header = |syncd: u16, dfl: usize| {
            let mut h = make_nm_header(syncd);
            h.mode = Mode::HighEfficiency;
            h.upl = 0;
            h.sync = 0;
            h.dfl = (dfl * 8) as u16;
            h.serialize().unwrap()
        };
        assert!(
            ex.feed_hem(&hem_header(0, 100), &stream[..100], false)
                .is_empty()
        );
        let out = ex.feed_hem(
            &hem_header(0xFFFF, stream.len() - 100),
            &stream[100..],
            false,
        );
        assert_eq!(out.len(), 2);
        assert_eq!(out[1][1], 0x22);
    }

    #[test]
    fn hem_size_hint_counts_complete_ups() {
        // 3 * 187 + 50 bytes holds three whole 187-byte UPs.
        let data = vec![0xAAu8; 3 * HEM_UP_SIZE + 50];
        let mut iter = HemTsIter::new(&data, false);
        assert_eq!(iter.size_hint(), (3, Some(3)));
        assert!(iter.next().is_some());
        assert_eq!(iter.size_hint(), (2, Some(2)));

        // NPD adds the 1-byte DNP trailer to the stride.
        let mut npd_iter = HemTsIter::new(&data, true);
        assert_eq!(npd_iter.size_hint(), (3, Some(3)));
        assert!(npd_iter.next().is_some());
        assert_eq!(npd_iter.size_hint(), (2, Some(2)));

        // 558 bytes holds two 187-byte UPs but three of the 186-byte stride a
        // dropped `+ 1`/`- 1` would compute.
        let edge = vec![0xAAu8; 3 * (HEM_UP_SIZE - 1)];
        assert_eq!(HemTsIter::new(&edge, false).size_hint(), (2, Some(2)));
        assert_eq!(HemTsIter::new(&edge, true).size_hint(), (2, Some(2)));
    }

    #[test]
    fn nm_size_hint_counts_complete_ups() {
        let data = vec![0xAAu8; 3 * NM_UP_SIZE + 50];
        let hdr = make_nm_header(0);
        let mut iter = up_iter(&data, &hdr);
        assert_eq!(iter.size_hint(), (3, Some(3)));
        assert!(iter.next().is_some());
        assert_eq!(iter.size_hint(), (2, Some(2)));

        let hem_hdr = make_hem_header(false);
        let mut hem_iter = up_iter(&data, &hem_hdr);
        assert_eq!(hem_iter.size_hint(), (3, Some(3)));
        assert!(hem_iter.next().is_some());
        assert_eq!(hem_iter.size_hint(), (2, Some(2)));
    }

    /// ISSYI=1 with the 2-byte short ISSY field (EN 302 755 §5.1.6).
    const SHORT_ISSY_LEN: usize = 2;
    const ISSY_STRIDE: usize = NM_UP_SIZE + SHORT_ISSY_LEN;
    /// One byte short of a whole UP at `ISSY_STRIDE`, and longer than both
    /// the plain NM stride and the HEM carry.
    const CARRIED_LEN: usize = ISSY_STRIDE - 1;
    const RESYNC_OFFSET: usize = 10;
    const CARRY_FILL: u8 = 0x11;
    const CONTINUATION_FILL: u8 = 0x22;
    const UP_FILL: u8 = 0x33;
    const LEAD_FILL: u8 = 0x44;

    fn bits(bytes: usize) -> u16 {
        u16::try_from(bytes * u8::BITS as usize).unwrap()
    }

    fn nm_hdr_bytes(issyi: bool, syncd_bits: u16, dfl_bits: u16) -> [u8; BBHEADER_LEN] {
        let mut hdr = make_nm_header(syncd_bits);
        hdr.matype.issyi = issyi;
        hdr.upl = bits(if issyi { ISSY_STRIDE } else { NM_UP_SIZE });
        hdr.dfl = dfl_bits;
        hdr.serialize().unwrap()
    }

    fn carry_partial_at_issy_stride() -> CarryOverExtractor {
        let mut ex = CarryOverExtractor::new();
        let partial = vec![CARRY_FILL; CARRIED_LEN];
        let out = ex.feed_nm(&nm_hdr_bytes(true, 0, bits(CARRIED_LEN)), &partial);
        assert!(out.is_empty());
        assert_eq!(ex.stats().partial_discards, 0);
        ex
    }

    #[test]
    fn nm_stride_shrink_with_all_continuation_discards_carry() {
        let mut ex = carry_partial_at_issy_stride();
        let cont = vec![CONTINUATION_FILL; NM_UP_SIZE];
        let hdr = nm_hdr_bytes(false, SYNCD_NO_UP_START, bits(NM_UP_SIZE));
        assert!(ex.feed_nm(&hdr, &cont).is_empty());
        assert_eq!(ex.stats().partial_discards, 1);

        let up = vec![UP_FILL; NM_UP_SIZE];
        let out = ex.feed_nm(&nm_hdr_bytes(false, 0, bits(NM_UP_SIZE)), &up);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0][0], TS_SYNC_BYTE);
        assert_eq!(ex.stats().partial_discards, 1);
    }

    #[test]
    fn nm_stride_shrink_with_syncd_discards_carry_and_resyncs() {
        let mut ex = carry_partial_at_issy_stride();
        let mut data = vec![LEAD_FILL; RESYNC_OFFSET];
        data.extend(vec![UP_FILL; NM_UP_SIZE]);
        let hdr = nm_hdr_bytes(false, bits(RESYNC_OFFSET), bits(data.len()));
        let out = ex.feed_nm(&hdr, &data);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0][0], TS_SYNC_BYTE);
        assert_eq!(out[0][1], UP_FILL);
        assert_eq!(ex.stats().partial_discards, 1);
    }

    #[test]
    fn nm_carry_longer_than_hem_stride_is_discarded_by_hem() {
        let mut ex = carry_partial_at_issy_stride();
        let cont = vec![CONTINUATION_FILL; HEM_UP_SIZE];
        let hdr = make_hem_hdr_bytes(SYNCD_NO_UP_START, bits(HEM_UP_SIZE));
        assert!(ex.feed_hem(&hdr, &cont, false).is_empty());
        assert_eq!(ex.stats().partial_discards, 1);
    }
}
