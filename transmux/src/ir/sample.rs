//! Coded access units — [`Sample`], [`SampleFlags`], [`Provenance`],
//! [`FragmentTrackData`].
//!
//! Media plane step 2c
//! (`docs/superpowers/specs/2026-07-26-media-plane-architecture.md` §4): a
//! sample's decode/presentation time is now an **absolute, optional** tick
//! pair in the track's media timescale, not a running sum anchored on the
//! track's start decode time. `None` is the honest
//! representation for section-carried tracks (SCTE-35/DSM-CC/private
//! sections), which genuinely have no per-sample timestamp — it must never be
//! fabricated. Rollover (33-bit TS/PES, 32-bit RTP) is unwrapped **once, at
//! the demux edge** (see `crate::ts_demux`), matching
//! `timed_metadata::Timeline`'s semantics; nothing downstream re-derives it.
//!
//! The write-only `SourceTiming` this superseded is gone; the source
//! container's raw (pre-unwrap) wire stamps survive only as debug-only
//! [`Provenance`], which no mux/demux logic in this crate reads back.

use alloc::sync::Arc;
use alloc::vec::Vec;
use broadcast_core::ids::TrackId;
use broadcast_core::timescale::{Rounding, rescale_i64};
use bytes::Bytes;
use core::num::NonZeroU32;

use super::{DisplayInfo, SampleTrim};

use broadcast_bitstream::annexb::annexb_to_length_prefixed;

/// Per-sample flags (ISO/IEC 14496-12:2026 §8.8.3.1 `sample_flags`, reduced to
/// the one bit this crate's IR tracks today).
///
/// `#[non_exhaustive]`: a struct, not a bare `bool`, so a future flag (e.g.
/// `is_non_displayable`/`padding`) is additive, not a `Sample` field-list
/// break.
#[derive(Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct SampleFlags {
    /// Whether this is a sync sample (random-access point / keyframe).
    pub is_sync: bool,
    /// Whether the access unit lost bytes in transport (a continuity gap or a
    /// PES short of its declared length) and was delivered anyway, under
    /// [`UnitLossPolicy::DeliverFlagged`](crate::UnitLossPolicy::DeliverFlagged).
    /// A container muxer does not write it: the flag stops at the mux boundary.
    pub damaged: bool,
}

impl core::fmt::Debug for SampleFlags {
    /// Names `damaged` only when it is set, so the text of an undamaged
    /// sample's flags is what it was before the field existed.
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        let mut fields = f.debug_struct("SampleFlags");
        fields.field("is_sync", &self.is_sync);
        if self.damaged {
            fields.field("damaged", &self.damaged);
        }
        fields.finish()
    }
}

impl SampleFlags {
    /// A sync sample (random-access point / keyframe).
    pub const SYNC: SampleFlags = SampleFlags {
        is_sync: true,
        damaged: false,
    };
    /// `SampleFlags` for the given sync-sample state, not damaged.
    pub fn new(is_sync: bool) -> Self {
        Self {
            is_sync,
            damaged: false,
        }
    }
    /// These flags with the damaged state set to `damaged`.
    #[must_use]
    pub fn with_damaged(mut self, damaged: bool) -> Self {
        self.damaged = damaged;
        self
    }
}

/// Debug-only provenance: the source container's **raw wire-clock**
/// timestamps, before any rollover unwrap — e.g. the folded 33-bit TS/PES
/// value straight off the PES optional header (ISO/IEC 13818-1 §2.4.3.7),
/// still modulo `1 << 33`, *distinct* from `Sample::timing` (`.dts`)/`Sample::timing` (`.pts`)
/// which carry the unwrapped absolute value. Kept for inspection when
/// diagnosing an unwrap bug (`provenance.wire_dts % (1 << 33)` should always
/// equal `dts as u64 % (1 << 33)`); no mux or demux logic in this crate reads
/// it back — it replaces the write-only `SourceTiming` this crate carried
/// before media plane step 2c, without pretending a debug field is a timing
/// model.
///
/// `#[non_exhaustive]`: construct with [`Provenance::new`] — a future
/// container's own raw stamp (e.g. an RTP 32-bit timestamp alongside the
/// TS/PES pair) should be an additive field, not a major bump.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub struct Provenance {
    /// Raw wire decode timestamp, before rollover unwrap.
    pub wire_dts: Option<u64>,
    /// Raw wire presentation timestamp, before rollover unwrap.
    pub wire_pts: Option<u64>,
}

impl Provenance {
    /// Build a provenance record from a source container's raw, pre-unwrap
    /// wire stamps. Pass `None` for a stamp the container did not carry —
    /// never a fabricated value.
    pub fn new(wire_dts: Option<u64>, wire_pts: Option<u64>) -> Self {
        Self { wire_dts, wire_pts }
    }
}

/// The decode/presentation timing of a [`Sample`], in the track's media
/// timescale ticks: a [`SampleTiming::Timed`] sample has an absolute
/// `(dts, pts)` pair, a [`SampleTiming::DurationOnly`] one is timed only by
/// its span.
///
/// `WebM` carries no decode time at all (`crate::matroska_demux`), and a
/// standalone `rtpdump` file has no `RTP-Info` to anchor one (`crate::rtp`).
/// Such a sample knows how long it lasts and nothing about when it starts, so
/// it says exactly that instead of borrowing a `0` timestamp. `None` on
/// [`Sample::timing`] is reserved for a section-carried track
/// (SCTE-35/DSM-CC/private sections), which carries neither. A timed sample
/// carries its own positive span where the source stated one, and `None`
/// where it did not.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum SampleTiming {
    /// Absolute decode and presentation timestamps.
    Timed {
        /// Absolute decode timestamp.
        dts: i64,
        /// Absolute presentation timestamp.
        pts: i64,
        /// The sample's span, when the source stated one or the demuxer
        /// derived one as before; a positive tick count.
        duration: Option<NonZeroU32>,
    },
    /// A sample whose span is known and whose timestamps are not.
    DurationOnly {
        /// The sample's duration, in media-timescale ticks; a positive count.
        duration: NonZeroU32,
    },
}

impl SampleTiming {
    /// Absolute decode/presentation timestamps, with no span stated.
    #[must_use]
    pub const fn timed(dts: i64, pts: i64) -> Self {
        Self::Timed {
            dts,
            pts,
            duration: None,
        }
    }

    /// Absolute decode/presentation timestamps with the span the source
    /// stated; a `duration` of zero stores `None` (no span stated).
    #[must_use]
    pub const fn timed_with_duration(dts: i64, pts: i64, duration: u32) -> Self {
        Self::Timed {
            dts,
            pts,
            duration: NonZeroU32::new(duration),
        }
    }

    /// A sample that knows its duration and not its timestamps. `duration`
    /// must be positive: a zero-tick span is not a duration a writer can
    /// declare, so it is reported as [`crate::Error::InvalidInput`].
    pub fn duration_only(duration: u32) -> crate::error::Result<Self> {
        match NonZeroU32::new(duration) {
            Some(duration) => Ok(Self::DurationOnly { duration }),
            None => Err(crate::Error::InvalidInput(
                "SampleTiming::duration_only: a duration is a positive tick count",
            )),
        }
    }

    /// The absolute decode timestamp, when the sample has one.
    #[must_use]
    pub const fn dts(&self) -> Option<i64> {
        match self {
            Self::Timed { dts, .. } => Some(*dts),
            Self::DurationOnly { .. } => None,
        }
    }

    /// The absolute presentation timestamp, when the sample has one.
    #[must_use]
    pub const fn pts(&self) -> Option<i64> {
        match self {
            Self::Timed { pts, .. } => Some(*pts),
            Self::DurationOnly { .. } => None,
        }
    }

    /// The sample's duration in ticks, when it is known.
    #[must_use]
    pub const fn duration(&self) -> Option<u32> {
        match self {
            Self::Timed { duration, .. } => match duration {
                Some(duration) => Some(duration.get()),
                None => None,
            },
            Self::DurationOnly { duration } => Some(duration.get()),
        }
    }

    /// Move the timestamps of a [`SampleTiming::Timed`] to `dts`/`pts` (one
    /// shared shift applied to both, so `pts - dts` is unchanged); a
    /// [`SampleTiming::DurationOnly`] sample has none to move and is returned
    /// as it is.
    pub fn shift(&mut self, delta: i64) {
        if let Self::Timed { dts, pts, .. } = self {
            *dts = dts.saturating_add(delta);
            *pts = pts.saturating_add(delta);
        }
    }

    /// This (timed) timing with its timestamps set to `dts`/`pts`, its span
    /// kept: the shape a decode-timestamp deriver writes back, its
    /// presentation time untouched.
    #[must_use]
    pub const fn with_composition(self, dts: i64, pts: i64) -> Self {
        match self {
            Self::Timed { duration, .. } => Self::Timed { dts, pts, duration },
            Self::DurationOnly { duration } => Self::DurationOnly { duration },
        }
    }

    /// This timing with its span set to `duration`; a timed sample keeps its
    /// timestamps and takes the span, a duration-only one takes the span.
    ///
    /// A span is a positive tick count: no value of this method states "no
    /// duration", so an unknown span is communicated by not calling it (see
    /// [`Sample::timing`](super::Sample)). It cannot fail — a positive tick
    /// count is exactly what a span is — so callers never have to discard an
    /// error they could not act on.
    #[must_use]
    pub fn with_duration(self, duration: NonZeroU32) -> Self {
        match self {
            Self::Timed { dts, pts, .. } => Self::Timed {
                dts,
                pts,
                duration: Some(duration),
            },
            Self::DurationOnly { .. } => Self::DurationOnly { duration },
        }
    }
}

/// The 16-byte Universal Label of the MISB ST 0601 UAS Datalink Local Set
/// (SMPTE ST 336 key, MISB ST 0601 §7 Table 1).
#[cfg(feature = "motion-imagery-metadata")]
const MISB_0601_KEY: [u8; 16] = [
    0x06, 0x0E, 0x2B, 0x34, 0x02, 0x0B, 0x01, 0x01, 0x0E, 0x01, 0x03, 0x01, 0x01, 0x00, 0x00, 0x00,
];

/// The Universal Label's version byte (MISB ST 0601 §7 Table 1): the only
/// byte that may differ between editions of the same Local Set.
#[cfg(feature = "motion-imagery-metadata")]
const MISB_KEY_VERSION_INDEX: usize = 12;

/// A Local Set value begins with tag 2 (Precision Time Stamp): a one-byte
/// BER-OID tag and its 8-byte value length (MISB ST 0601 §7 Table 1).
#[cfg(feature = "motion-imagery-metadata")]
const MISB_LOCAL_SET_VALUE_PREFIX: [u8; 2] = [0x02, 0x08];

/// The tagged Precision Time Stamp item a Local Set value must frame.
#[cfg(feature = "motion-imagery-metadata")]
const MISB_TIMESTAMP_ITEM_LEN: usize = 10;

/// The BER length form's flag and its long-form byte-count mask.
#[cfg(feature = "motion-imagery-metadata")]
const BER_LONG_FORM: u8 = 0x80;
#[cfg(feature = "motion-imagery-metadata")]
const BER_LENGTH_MASK: u8 = 0x7F;
#[cfg(feature = "motion-imagery-metadata")]
const BER_MAX_LENGTH_BYTES: usize = 4;

/// The structure named in a KLV framing report.
#[cfg(feature = "motion-imagery-metadata")]
const MISB_DAMAGE_WHAT: &str = "MISB ST 0601 Local Set";

/// A single coded sample (access unit) fed to [`crate::pipeline::build_media_segment`].
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct Sample {
    /// Coded bytes: **length-prefixed** NAL data for AVC/HEVC, or the raw frame
    /// for AAC. Use [`Sample::from_annexb`] to convert an Annex B access unit.
    ///
    /// `Bytes` (not `Vec<u8>`, media plane step 2b, issue #564-adjacent /
    /// `docs/superpowers/specs/2026-07-26-media-plane-architecture.md` §4):
    /// fan-out to N consumers is a refcount bump, not a payload copy, and an
    /// RTP packetiser can slice a frame into packets without copying each
    /// one. A shared, immutable buffer costs something back on the in-place
    /// rewrite paths (`cenc_encrypt`/`cenc_decrypt`) — see those modules'
    /// `Bytes::try_into_mut` fast path.
    pub data: Bytes,
    /// Absolute decode/presentation timestamps and duration, in the track's
    /// media timescale. `None` **only** for section-carried tracks.
    pub timing: Option<SampleTiming>,
    /// Per-sample flags (currently just the sync-sample bit).
    pub flags: SampleFlags,
    /// Debug-only original wire timestamps, when the source container
    /// carried an independently-observable raw stamp. See [`Provenance`].
    pub provenance: Option<Provenance>,
    /// The display state in force for **this** access unit
    /// (`docs/display-geometry/DESIGN.md` §5.3). `Some` for every sample of a
    /// video track from a demuxer that tracks display state (today the TS
    /// demuxer's AVC/HEVC paths); the first sample after a change shares the
    /// exact `Arc` with the [`DemuxEvent::DisplayChanged`](super::DemuxEvent::DisplayChanged)
    /// that preceded it. `None` means "this demuxer/sample does not track
    /// display state" — never "unchanged": a consumer falls back to
    /// [`TrackSpec::display`](super::TrackSpec::display) then.
    ///
    /// The tag travels with the sample, so it survives IR transforms and a
    /// `media-plane` `Trunk` unchanged.
    pub display: Option<Arc<DisplayInfo>>,
    /// This sample's CENC auxiliary information (initialization vector and
    /// subsample map), or `None` for a cleartext sample (ISO/IEC 23001-7
    /// §12.3). An `Arc` so cloning a sample stays a refcount bump.
    pub protection: Option<Arc<SampleProtection>>,
    /// This sample's own gapless trim, in samples per channel at the track's
    /// sample rate, for a container that signals it packet by packet. Defaults
    /// to [`SampleTrim::NONE`]; see [`Sample::with_trim`].
    pub trim: SampleTrim,
}

/// One sample's CENC auxiliary information (Common Encryption, de facto): its
/// initialization vector and, for a subsample-encrypted sample, the
/// clear/protected ranges.
///
/// The IR-side dual of [`isobmff::writer::SampleAux`], the shape the fragment
/// writer takes: [`From`] converts one way and back, so the field list exists
/// once.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SampleProtection {
    /// The sample's initialization vector, as carried: 0 bytes for a
    /// constant-IV track, else 8 or 16 (Common Encryption, de facto).
    pub iv: Bytes,
    /// The clear/protected ranges of a subsample-encrypted sample; empty when
    /// the whole sample is protected.
    pub subsamples: Vec<isobmff::cenc::SubSampleEntry>,
    /// The `seig` group entry (ISO/IEC 23001-7) holding this sample's key
    /// identifier, IV width and pattern when the track rotates keys; `None`
    /// when the track's `tenc` applies. Carried through a repackage so the
    /// output states the same key per sample; a stage that cannot carry it
    /// refuses the sample.
    pub key_group: Option<Arc<isobmff::cenc::SampleEncryptionGroupEntry>>,
    /// The keyed IVs and subsamples of a sample whose `key_group` is the
    /// multi-key form; `iv` and `subsamples` are then empty.
    pub keyed_entry: Option<Arc<isobmff::cenc::MultiKeySampleInfo>>,
}

impl From<&isobmff::writer::SampleAux> for SampleProtection {
    fn from(aux: &isobmff::writer::SampleAux) -> Self {
        Self {
            iv: Bytes::copy_from_slice(&aux.initialization_vector),
            subsamples: aux.subsamples.clone(),
            key_group: aux.encryption_group.clone(),
            keyed_entry: aux.multi_key.clone(),
        }
    }
}

impl From<&SampleProtection> for isobmff::writer::SampleAux {
    fn from(protection: &SampleProtection) -> Self {
        Self {
            initialization_vector: protection.iv.to_vec(),
            subsamples: protection.subsamples.clone(),
            encryption_group: protection.key_group.clone(),
            multi_key: protection.keyed_entry.clone(),
        }
    }
}

/// The NAL units of a sample a reader may interpret, from
/// [`Sample::readable_nals`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadableNals<'a> {
    /// Each NAL unit whose header byte is in the clear, cut to the leading run
    /// of bytes that are.
    pub nals: Vec<&'a [u8]>,
    /// Every NAL unit's header was readable, so the list names every NAL
    /// type the sample holds.
    pub headers_known: bool,
    /// Every byte of every NAL unit was readable.
    pub complete: bool,
}

impl SampleProtection {
    fn clear_ranges(&self, len: usize) -> Vec<core::ops::Range<usize>> {
        let entries: Vec<(usize, usize)> = match &self.keyed_entry {
            Some(keyed) => keyed
                .subsamples
                .iter()
                .map(|s| {
                    (
                        usize::from(s.bytes_of_clear_data),
                        usize::try_from(s.bytes_of_protected_data).unwrap_or(usize::MAX),
                    )
                })
                .collect(),
            None => self
                .subsamples
                .iter()
                .map(|s| {
                    (
                        usize::from(s.bytes_of_clear_data),
                        usize::try_from(s.bytes_of_protected_data).unwrap_or(usize::MAX),
                    )
                })
                .collect(),
        };
        if self.keyed_entry.is_none()
            && self
                .key_group
                .as_deref()
                .is_some_and(|group| group.is_protected() == 0)
        {
            return alloc::vec![0..len];
        }
        let mut ranges: Vec<core::ops::Range<usize>> = Vec::new();
        let mut position = 0usize;
        for (clear, protected) in entries {
            if position >= len {
                break;
            }
            let end = position.saturating_add(clear).min(len);
            if end > position {
                match ranges.last_mut() {
                    Some(last) if last.end == position => last.end = end,
                    _ => ranges.push(position..end),
                }
            }
            position = end.saturating_add(protected);
        }
        ranges
    }
}

impl Sample {
    /// The bytes of this sample a reader may interpret as coded syntax: all of
    /// them for a clear sample, and for a protected one only the leading run
    /// its subsample map leaves in the clear (nothing when the whole sample is
    /// protected). Bytes the map marks protected are ciphertext, and a fact
    /// parsed from them is not a fact.
    #[must_use]
    pub fn readable_prefix(&self) -> &[u8] {
        let Some(protection) = self.protection.as_deref() else {
            return &self.data;
        };
        match protection.clear_ranges(self.data.len()).first() {
            Some(range) if range.start == 0 => &self.data[..range.end],
            _ => &[],
        }
    }

    /// The length-prefixed NAL units of this sample a reader may interpret
    /// ([`Sample::readable_prefix`]'s rule per NAL unit), or `None` when the
    /// first length prefix is not readable or the framing is malformed.
    #[must_use]
    pub fn readable_nals(&self, length_size: usize) -> Option<ReadableNals<'_>> {
        let Some(protection) = self.protection.as_deref() else {
            return broadcast_bitstream::annexb::iter_length_prefixed_nals_with(
                &self.data,
                length_size,
            )
            .ok()
            .map(|nals| ReadableNals {
                nals,
                headers_known: true,
                complete: true,
            });
        };
        let len = self.data.len();
        let ranges = protection.clear_ranges(len);
        let run_end = |at: usize| ranges.iter().find(|r| r.contains(&at)).map(|r| r.end);
        let mut readable = ReadableNals {
            nals: Vec::new(),
            headers_known: true,
            complete: true,
        };
        let mut offset = 0usize;
        while offset < len {
            let prefix_end = offset.checked_add(length_size)?;
            if run_end(offset).is_none_or(|end| end < prefix_end) {
                return None;
            }
            let nal_len = self.data[offset..prefix_end]
                .iter()
                .fold(0usize, |acc, &b| (acc << u8::BITS) | usize::from(b));
            let nal_end = prefix_end.checked_add(nal_len).filter(|&end| end <= len)?;
            match run_end(prefix_end).filter(|_| prefix_end < nal_end) {
                Some(end) => {
                    let readable_end = end.min(nal_end);
                    readable.complete &= readable_end == nal_end;
                    readable.nals.push(&self.data[prefix_end..readable_end]);
                }
                None => {
                    readable.headers_known = false;
                    readable.complete = false;
                }
            }
            offset = nal_end;
        }
        Some(readable)
    }

    /// Whether this sample opens a picture sequence an independent decoder can
    /// start at: an IDR NAL unit where the NAL headers are readable, else the
    /// container's own sync-sample statement ([`SampleFlags::is_sync`]), which
    /// a protected sample keeps from the file's tables.
    #[must_use]
    pub fn opens_idr(&self, codec: broadcast_bitstream::nal::NalCodec, length_size: usize) -> bool {
        match self.readable_nals(length_size) {
            Some(readable)
                if readable
                    .nals
                    .iter()
                    .any(|nal| broadcast_bitstream::nal::is_idr_nal(codec, nal)) =>
            {
                true
            }
            Some(readable) if readable.headers_known => false,
            None if self.protection.is_none() => false,
            _ => self.flags.is_sync,
        }
    }

    /// This sample read as an MISB ST 0601 UAS Datalink Local Set packet, when
    /// it carries one (feature `motion-imagery-metadata`).
    ///
    /// The bytes are either a KLV stream that carries an ST 0601 packet (the
    /// packet need not be the first unit) or a Local Set value alone, as a
    /// track that strips the packet header leaves them. `None` when no unit
    /// is an ST 0601 Local Set, so a VMTI or other MISB set is never claimed.
    /// A packet with the ST 0601 key that cannot be framed yields a
    /// [`Damage`](broadcast_core::damage::Damage) instead of an error. Nothing
    /// is decoded until this is called; a bad checksum is the packet's verdict.
    #[cfg(feature = "motion-imagery-metadata")]
    #[must_use]
    pub fn misb(
        &self,
    ) -> Option<Result<motion_imagery_metadata::St0601Packet<'_>, broadcast_core::damage::Damage>>
    {
        let bytes = self.readable_prefix();
        if let Some(packet) = value_only_misb(bytes) {
            return Some(Ok(packet));
        }
        let mut offset = 0usize;
        while offset < bytes.len() {
            let Some((key, _, end)) = next_klv_unit(bytes, offset) else {
                if is_st0601_key_prefix(bytes, offset) {
                    return Some(Err(misb_damage("malformed KLV")));
                }
                return None;
            };
            if is_st0601_key(key) {
                return Some(
                    motion_imagery_metadata::St0601Packet::parse(&bytes[offset..end])
                        .map(|(packet, _)| packet)
                        .map_err(|error| misb_damage(error.name())),
                );
            }
            offset = end;
        }
        None
    }

    /// Refuse a sample that names a `seig` key group, for a stage that cannot
    /// state a key per sample ([`Error::KeyRotationNotCarried`]).
    pub(crate) fn require_no_key_group(
        &self,
        track: TrackId,
        stage: &'static str,
    ) -> Result<(), crate::Error> {
        if self
            .protection
            .as_ref()
            .is_some_and(|p| p.key_group.is_some())
        {
            return Err(crate::Error::KeyRotationNotCarried { track, stage });
        }
        Ok(())
    }

    /// A timed sample with an absolute decode and presentation timestamp, and
    /// the span the source stated (`None` where it stated none).
    ///
    /// Infallible, because both timestamps are given: a decode timestamp is
    /// never invented from a presentation one. Use [`SampleTiming::timed`] to
    /// build the timing alone.
    #[must_use]
    pub fn timed(data: impl Into<Bytes>, dts: i64, pts: i64, duration: Option<NonZeroU32>) -> Self {
        Self {
            data: data.into(),
            timing: Some(SampleTiming::Timed { dts, pts, duration }),
            flags: SampleFlags::new(false),
            provenance: None,
            display: None,
            protection: None,
            trim: SampleTrim::NONE,
        }
    }

    /// A timed sample from an Annex B access unit (NAL units converted to the
    /// length-prefixed form), both timestamps given; see [`Self::timed`].
    ///
    /// # Errors
    /// [`crate::Error::InvalidInput`] when a NAL unit falls outside the
    /// length-prefixed `mdat` form (see [`Sample::from_annexb`]); the
    /// timestamps themselves are never the reason.
    pub fn timed_annexb(
        annexb: &[u8],
        dts: i64,
        pts: i64,
        duration: Option<NonZeroU32>,
        is_sync: bool,
    ) -> crate::error::Result<Self> {
        Ok(Self {
            data: annexb_to_length_prefixed(annexb).into(),
            timing: Some(SampleTiming::Timed { dts, pts, duration }),
            flags: SampleFlags::new(is_sync),
            provenance: None,
            display: None,
            protection: None,
            trim: SampleTrim::NONE,
        })
    }

    /// A timed sample from a raw coded frame (audio is always a sync sample),
    /// both timestamps given; see [`Self::timed`].
    #[must_use]
    pub fn timed_raw(
        data: impl Into<Bytes>,
        dts: i64,
        pts: i64,
        duration: Option<NonZeroU32>,
    ) -> Self {
        Self {
            data: data.into(),
            timing: Some(SampleTiming::Timed { dts, pts, duration }),
            flags: SampleFlags::SYNC,
            provenance: None,
            display: None,
            protection: None,
            trim: SampleTrim::NONE,
        }
    }

    /// This sample with `dts`, `pts` and `duration` re-expressed from a
    /// `from` Hz media timescale in a `to` Hz one; the instant each describes
    /// is unchanged.
    ///
    /// # Errors
    /// [`crate::Error::InvalidInput`] when a rescaled span no longer fits the
    /// 32-bit tick count a duration is (every span rescales to at least one
    /// tick, so a span never silently becomes nothing).
    pub fn rescale_timescale(
        self,
        from: broadcast_core::timescale::Timescale,
        to: broadcast_core::timescale::Timescale,
    ) -> crate::error::Result<Self> {
        if from == to {
            return Ok(self);
        }
        let timing = self
            .timing
            .map(|timing| -> crate::error::Result<SampleTiming> {
                Ok(match timing {
                    SampleTiming::Timed { dts, pts, duration } => SampleTiming::Timed {
                        dts: rescale_i64(dts, from, to, Rounding::Floor),
                        pts: rescale_i64(pts, from, to, Rounding::Floor),
                        duration: duration
                            .map(|duration| rescale_ticks(duration, from, to))
                            .transpose()?,
                    },
                    SampleTiming::DurationOnly { duration } => SampleTiming::DurationOnly {
                        duration: rescale_ticks(duration, from, to)?,
                    },
                })
            });
        let timing = timing.transpose()?;
        Ok(Self { timing, ..self })
    }

    /// Build a sample from already-encoded bytes with every field explicit
    /// (issue #580: the general-purpose constructor now that `Sample` is
    /// `#[non_exhaustive]` and cannot be struct-literal-constructed outside
    /// this crate). `data` must already be in this crate's wire form
    /// (length-prefixed for AVC/HEVC) — use [`Sample::from_annexb`] to
    /// convert an Annex B access unit instead.
    ///
    /// `dts`/`pts` are **absolute**, in the track's media timescale; pass
    /// both `None` only for a sample whose span is all it knows (a
    /// `DurationOnly` timing) or, with no `duration` either, for a genuinely
    /// timestamp-less (section-carried) sample. Never fabricate a value.
    ///
    /// # Errors
    /// Whatever the timing builder reports: a `pts` without a `dts`, or a zero span
    /// with no timestamps. A caller that has **both** timestamps uses
    /// [`Sample::timed`], which cannot fail: nothing it is told is
    /// unrepresentable.
    pub fn new(
        data: impl Into<Bytes>,
        dts: Option<i64>,
        pts: Option<i64>,
        duration: Option<u32>,
        is_sync: bool,
    ) -> crate::error::Result<Self> {
        Ok(Self {
            data: data.into(),
            timing: timing_of(dts, pts, duration)?,
            flags: SampleFlags::new(is_sync),
            provenance: None,
            display: None,
            protection: None,
            trim: SampleTrim::NONE,
        })
    }

    /// Build a video sample from an Annex B access unit, converting its NAL
    /// units to the length-prefixed `mdat` form. `dts`/`pts` are absolute, in
    /// the track's media timescale.
    ///
    /// # Errors
    /// Whatever the timing builder reports: a `pts` without a `dts`, or a zero span
    /// with no timestamps. With both timestamps given, use
    /// [`Sample::timed_annexb`], whose only failure is a NAL unit that cannot
    /// be length-prefixed (never a timestamp).
    pub fn from_annexb(
        annexb: &[u8],
        dts: Option<i64>,
        pts: Option<i64>,
        duration: Option<u32>,
        is_sync: bool,
    ) -> crate::error::Result<Self> {
        Ok(Self {
            data: annexb_to_length_prefixed(annexb).into(),
            timing: timing_of(dts, pts, duration)?,
            flags: SampleFlags::new(is_sync),
            provenance: None,
            display: None,
            protection: None,
            trim: SampleTrim::NONE,
        })
    }

    /// Build an audio sample from a raw coded frame (e.g. an AAC access
    /// unit). Audio samples are always sync samples. `dts`/`pts` are
    /// absolute, in the track's media timescale.
    ///
    /// # Errors
    /// Whatever the timing builder reports: a `pts` without a `dts`, or a zero span
    /// with no timestamps. With both timestamps given, use
    /// [`Sample::timed_raw`], which cannot fail.
    pub fn from_raw(
        data: impl Into<Bytes>,
        dts: Option<i64>,
        pts: Option<i64>,
        duration: Option<u32>,
    ) -> crate::error::Result<Self> {
        Ok(Self {
            data: data.into(),
            timing: timing_of(dts, pts, duration)?,
            flags: SampleFlags::SYNC,
            provenance: None,
            display: None,
            protection: None,
            trim: SampleTrim::NONE,
        })
    }

    /// A sample that declares only its span (no timestamps at all): the
    /// reader measured how long it lasts and has no instant to give it.
    ///
    /// # Errors
    /// [`crate::Error::InvalidInput`] for a `duration` that is negative or
    /// too large for a 32-bit tick count; a zero span is refused like any
    /// other non-positive one, exactly as [`SampleTiming::duration_only`]
    /// reports it (turning it into one tick would invent a length the reader
    /// never measured).
    pub fn from_duration(
        data: impl Into<Bytes>,
        duration: NonZeroU32,
        is_sync: bool,
    ) -> crate::error::Result<Self> {
        Ok(Self {
            data: data.into(),
            timing: Some(SampleTiming::DurationOnly { duration }),
            flags: SampleFlags::new(is_sync),
            provenance: None,
            display: None,
            protection: None,
            trim: SampleTrim::NONE,
        })
    }

    /// This sample with its timing replaced, returning `self` (builder
    /// style) — the reader-side way to fill in a span it measured only after
    /// the sample was built.
    #[must_use]
    pub fn with_timing(mut self, timing: Option<SampleTiming>) -> Self {
        self.timing = timing;
        self
    }

    /// Attach debug-only [`Provenance`] (the source container's raw,
    /// pre-unwrap wire stamps), returning `self` (builder style).
    pub fn with_provenance(mut self, p: Provenance) -> Self {
        self.provenance = Some(p);
        self
    }

    /// Attach the display state in force for this access unit, returning
    /// `self` (builder style). See [`Sample::display`].
    pub fn with_display(mut self, d: Arc<DisplayInfo>) -> Self {
        self.display = Some(d);
        self
    }

    /// Attach this sample's CENC auxiliary information, returning `self`
    /// (builder style). See [`Sample::protection`].
    #[must_use]
    pub fn with_protection(mut self, protection: Arc<SampleProtection>) -> Self {
        self.protection = Some(protection);
        self
    }

    /// Attach this sample's own gapless trim, returning `self` (builder
    /// style). See [`Sample::trim`].
    #[must_use]
    pub fn with_trim(mut self, trim: SampleTrim) -> Self {
        self.trim = trim;
        self
    }

    /// This sample's composition offset (`pts - dts`) in media-timescale
    /// ticks, when it has timestamps to take one from; `None` for a sample
    /// that is `DurationOnly` or carries no timing at all (a section-carried
    /// track). The difference is computed with `checked_sub`, so a `pts`
    /// below `i64::MIN + dts` is
    /// [`crate::Error::InvalidInput`] rather than a wrap.
    pub fn composition_offset(&self) -> crate::error::Result<Option<i32>> {
        let Some(timing) = self.timing else {
            return Ok(None);
        };
        let (Some(dts), Some(pts)) = (timing.dts(), timing.pts()) else {
            return Ok(None);
        };
        let offset = pts
            .checked_sub(dts)
            .ok_or(crate::Error::TimestampSpanOverflow)?;
        i32::try_from(offset)
            .map(Some)
            .map_err(|_| crate::Error::CompositionOffsetRange { offset })
    }
}

/// The timing a sample's three optional wire values describe: both
/// timestamps (with the stated span kept) for a `Timed` sample, a positive
/// span alone for a `DurationOnly` one, and `None` when the sample carries
/// neither.
///
/// # Errors
/// [`crate::Error::InvalidInput`] when `dts` is absent but `pts` is present:
/// no value of a decode timestamp can be read out of a presentation one, and
/// inventing `dts = pts` is the fabrication [`SampleTiming`] exists to
/// prevent — the caller either states both (§2.4.3.7 leaves the pair open) or
/// builds a span-only sample from a measured duration. A zero `duration` with
/// no timestamps is likewise refused by [`SampleTiming::duration_only`], not
/// swallowed. A timed sample keeps the span it was given, including an
/// explicit zero, exactly as stated.
pub fn timing_of(
    dts: Option<i64>,
    pts: Option<i64>,
    duration: Option<u32>,
) -> crate::error::Result<Option<SampleTiming>> {
    match (dts, pts) {
        (Some(dts), pts) => Ok(Some(SampleTiming::Timed {
            dts,
            pts: pts.unwrap_or(dts),
            duration: duration.and_then(NonZeroU32::new),
        })),
        (None, Some(_)) => Err(crate::Error::InvalidInput(
            "a sample with a PTS needs a DTS to be tied to the decode timeline",
        )),
        (None, None) => match duration {
            Some(duration) => SampleTiming::duration_only(duration).map(Some),
            None => Ok(None),
        },
    }
}

/// `ticks` rescaled from `from` to `to`, floored at one tick: a nonzero span
/// never rescales away to nothing.
fn rescale_ticks(
    ticks: NonZeroU32,
    from: broadcast_core::timescale::Timescale,
    to: broadcast_core::timescale::Timescale,
) -> crate::error::Result<NonZeroU32> {
    let rescaled = rescale_i64(i64::from(ticks.get()), from, to, Rounding::Floor);
    let rescaled = u32::try_from(rescaled).map_err(|_| {
        crate::Error::InvalidInput("a rescaled sample duration does not fit the 32-bit field")
    })?;
    NonZeroU32::new(rescaled.max(1)).ok_or(crate::Error::InvalidInput(
        "a rescaled sample duration is at least one tick",
    ))
}

/// One track's samples for a single media segment.
///
/// `#[non_exhaustive]`: construct with [`FragmentTrackData::new`].
#[non_exhaustive]
pub struct FragmentTrackData<'a> {
    /// Track ID matching a [`crate::TrackSpec`] from the init segment.
    pub track_id: TrackId,
    /// The decode time of the first sample, in media-timescale ticks.
    pub base_media_decode_time: u64,
    /// The samples for this fragment, in decode order.
    pub samples: &'a [Sample],
}

impl<'a> FragmentTrackData<'a> {
    /// Build one track's fragment payload from its `tfdt` anchor and its
    /// samples in decode order.
    pub fn new(track_id: TrackId, base_media_decode_time: u64, samples: &'a [Sample]) -> Self {
        Self {
            track_id,
            base_media_decode_time,
            samples,
        }
    }
}

#[cfg(feature = "motion-imagery-metadata")]
fn misb_damage(reason: &'static str) -> broadcast_core::damage::Damage {
    use broadcast_core::damage::{Damage, DamageKind, Severity};
    use broadcast_core::error::{InvalidValue, WireError};

    Damage::new(
        DamageKind::MetadataUninterpreted,
        Severity::Degraded,
        MISB_DAMAGE_WHAT,
    )
    .with_cause(WireError::InvalidValue(InvalidValue::new(
        "KLV packet",
        0,
        reason,
    )))
}

#[cfg(feature = "motion-imagery-metadata")]
fn is_st0601_key(key: &[u8]) -> bool {
    key.len() == MISB_0601_KEY.len()
        && key[..MISB_KEY_VERSION_INDEX] == MISB_0601_KEY[..MISB_KEY_VERSION_INDEX]
        && key[MISB_KEY_VERSION_INDEX + 1..] == MISB_0601_KEY[MISB_KEY_VERSION_INDEX + 1..]
}

#[cfg(feature = "motion-imagery-metadata")]
fn is_st0601_key_prefix(bytes: &[u8], offset: usize) -> bool {
    bytes
        .get(offset..offset.saturating_add(MISB_0601_KEY.len()))
        .is_some_and(is_st0601_key)
}

#[cfg(feature = "motion-imagery-metadata")]
fn value_only_misb(bytes: &[u8]) -> Option<motion_imagery_metadata::St0601Packet<'_>> {
    if !bytes.starts_with(&MISB_LOCAL_SET_VALUE_PREFIX) || bytes.len() < MISB_TIMESTAMP_ITEM_LEN {
        return None;
    }
    let packet = motion_imagery_metadata::St0601Packet::from_value(bytes);
    let mut items = packet.items();
    let first = items.next()?;
    (first.ok()?.tag() == u32::from(MISB_LOCAL_SET_VALUE_PREFIX[0])
        && items.all(|item| item.is_ok()))
    .then_some(packet)
}

#[cfg(feature = "motion-imagery-metadata")]
fn next_klv_unit(bytes: &[u8], offset: usize) -> Option<(&[u8], &[u8], usize)> {
    let key_end = offset.checked_add(MISB_0601_KEY.len())?;
    let key = bytes.get(offset..key_end)?;
    let first = *bytes.get(key_end)?;
    let (len, value_start) = if first & BER_LONG_FORM == 0 {
        (usize::from(first & BER_LENGTH_MASK), key_end + 1)
    } else {
        let count = usize::from(first & BER_LENGTH_MASK);
        if count == 0 || count > BER_MAX_LENGTH_BYTES {
            return None;
        }
        let start = key_end.checked_add(1)?;
        let end = start.checked_add(count)?;
        let len = bytes
            .get(start..end)?
            .iter()
            .try_fold(0usize, |len, byte| {
                len.checked_shl(u8::BITS)?.checked_add(usize::from(*byte))
            })?;
        (len, end)
    };
    let value_end = value_start.checked_add(len)?;
    let value = bytes.get(value_start..value_end)?;
    Some((key, value, value_end))
}

#[cfg(test)]
mod tests {
    use super::*;
    use broadcast_core::timescale::Timescale;

    fn nz(value: u32) -> NonZeroU32 {
        NonZeroU32::new(value).expect("a positive span")
    }

    /// A span is a positive tick count: setting one always states exactly
    /// that span, and an unknown span is expressed by not setting one.
    #[test]
    fn with_duration_states_a_positive_span_and_nothing_else() {
        let timing = SampleTiming::timed(5, 6).with_duration(nz(3));
        assert_eq!(timing.duration(), Some(3));
        let duration_only = SampleTiming::duration_only(7)
            .expect("a positive span")
            .with_duration(nz(9));
        assert_eq!(duration_only.duration(), Some(9));
    }

    /// A PTS with no DTS is refused, never resolved as `dts = pts`.
    #[test]
    fn a_pts_without_a_dts_is_refused_not_invented() {
        let err = Sample::new(vec![0u8], None, Some(1), None, false)
            .expect_err("a decode timestamp cannot be read out of a presentation one");
        assert!(matches!(err, crate::Error::InvalidInput(_)));
        let timed = Sample::new(vec![0u8], Some(1), None, None, false).expect("a dts alone");
        assert_eq!(timed.timing.and_then(|t| t.dts()), Some(1));
    }

    /// A zero span with no timestamps is reported, not swallowed into a
    /// spanless sample.
    #[test]
    fn a_zero_span_without_timestamps_is_refused() {
        assert!(Sample::new(vec![0u8], None, None, Some(0), false).is_err());
        assert!(Sample::from_raw(vec![0u8], None, None, Some(0)).is_err());
    }

    /// A timed span the source stated as zero stays that stated span.
    #[test]
    fn a_stated_zero_span_is_kept_on_a_timed_sample() {
        let timing = SampleTiming::timed_with_duration(0, 0, 0);
        assert_eq!(timing.dts(), Some(0));
        assert_eq!(timing.duration(), None);
    }

    /// Rescaling a span is a checked conversion: it never clamps, and the
    /// same timescale is the identity.
    #[test]
    fn rescaling_a_span_is_checked() {
        let from = Timescale::try_new(90_000).expect("90 kHz");
        let sample = Sample::timed(vec![0u8], 1, 1, NonZeroU32::new(90_000));
        let same = sample
            .clone()
            .rescale_timescale(from, from)
            .expect("the identity rescale");
        assert_eq!(same.timing.and_then(|t| t.duration()), Some(90_000));
        let to = Timescale::try_new(1_000).expect("1 kHz");
        let rescaled = sample
            .rescale_timescale(from, to)
            .expect("a representable span");
        assert_eq!(rescaled.timing.and_then(|t| t.duration()), Some(1_000));
    }
}

#[cfg(all(test, feature = "motion-imagery-metadata"))]
mod misb_tests {
    use broadcast_core::damage::DamageKind;
    use bytes::Bytes;

    use super::Sample;

    const OTHER_KEY: [u8; 16] = [
        0x06, 0x0E, 0x2B, 0x34, 0x02, 0x0B, 0x01, 0x01, 0x0E, 0x01, 0x03, 0x02, 0x01, 0x00, 0x00,
        0x00,
    ];

    fn timed(bytes: Vec<u8>) -> Sample {
        Sample::timed(Bytes::from(bytes), 0, 0, None)
    }

    fn local_set_value() -> Vec<u8> {
        let mut value = vec![0x02, 0x08];
        value.extend_from_slice(&1_245_257_585_099_653u64.to_be_bytes());
        value.extend_from_slice(&[0x03, 0x04, b'T', b'E', b'S', b'T']);
        value
    }

    fn klv(key: &[u8; 16], value: &[u8]) -> Vec<u8> {
        let mut packet = key.to_vec();
        packet.push(u8::try_from(value.len()).expect("a short test value"));
        packet.extend_from_slice(value);
        packet
    }

    #[test]
    fn other_payloads_are_not_claimed() {
        assert!(timed(vec![0u8; 32]).misb().is_none());
        assert!(timed(klv(&OTHER_KEY, &local_set_value())).misb().is_none());
    }

    #[test]
    fn a_different_version_of_the_st0601_key_is_still_claimed() {
        let mut key = super::MISB_0601_KEY;
        key[super::MISB_KEY_VERSION_INDEX] = 0x02;
        let sample = timed(klv(&key, &local_set_value()));
        let result = sample.misb();
        assert!(result.is_some(), "version is the one free byte");
    }

    #[test]
    fn a_framed_local_set_value_is_claimed() {
        let sample = timed(local_set_value());
        let result = sample.misb();
        assert!(matches!(result, Some(Ok(_))));
    }

    #[test]
    fn a_fake_value_prefix_that_does_not_frame_is_not_claimed() {
        assert!(timed(vec![0x02, 0x08, 0, 0, 0]).misb().is_none());
        let mut truncated = local_set_value();
        truncated.truncate(super::MISB_TIMESTAMP_ITEM_LEN + 1);
        assert!(timed(truncated).misb().is_none());
    }

    #[test]
    fn an_unframeable_st0601_packet_is_damage_not_a_panic() {
        let mut packet = klv(&super::MISB_0601_KEY, &local_set_value());
        packet[16] = 0x40;
        let sample = timed(packet);
        let result = sample.misb();
        assert!(
            matches!(result, Some(Err(ref damage)) if damage.kind() == DamageKind::MetadataUninterpreted),
            "the ST 0601 key was found but its length was not: {result:?}"
        );
    }

    #[test]
    fn the_st0601_packet_is_found_after_another_klv_unit() {
        let mut packet = klv(&OTHER_KEY, b"X");
        packet.extend_from_slice(&klv(&super::MISB_0601_KEY, &local_set_value()));
        assert!(matches!(timed(packet).misb(), Some(Ok(_))));
    }
}
