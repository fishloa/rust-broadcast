//! The access-unit reassembly shared by the NAL-unit payload formats (H.264
//! RFC 6184, H.265 RFC 7798): single-unit packets, aggregates, fragmentation
//! runs, sequence gaps, marker and timestamp boundaries.
//!
//! Each format supplies a function that parses one payload into a
//! [`PayloadStep`]; everything about unit boundaries, loss and the damage
//! report lives here once.

use super::boundary::{UnitBoundaries, UnitHead, UnitStart};
use super::{Reassembly, unit_dropped};
use crate::error::Result;
use crate::header::RtpPacket;
use alloc::vec::Vec;
use broadcast_core::Parse;
use broadcast_core::damage::{Damage, DamageKind, MediaTimeRange, Severity};
use broadcast_core::timescale::Timescale;

/// The smallest block the system allocator hands out for a NAL unit's bytes: 16 on macOS
/// (`malloc_size` of a one-byte request), 32 for a glibc chunk (`MINSIZE`, `malloc.c`), the
/// larger of the two.
const ALLOCATOR_MIN_BLOCK: usize = 32;

/// What one NAL unit of an access unit costs in memory beyond its bytes: the `Vec` that holds
/// it ([`AccessUnit::nals`](super::h264::AccessUnit::nals) is a `Vec<Vec<u8>>`) and the allocator's
/// smallest block. A reader that bounds the memory an access unit takes counts this for each
/// unit it will hold, so an aggregate of tiny units is not taken for its wire size.
pub const NAL_UNIT_OVERHEAD: usize = size_of::<Vec<u8>>() + ALLOCATOR_MIN_BLOCK;

/// The header of a fragmented NAL unit: one octet (H.264) or two (H.265).
#[derive(Debug, Clone, Copy)]
pub(crate) enum FragHeader {
    /// A one-octet NAL unit header.
    One(u8),
    /// A two-octet NAL unit header.
    Two([u8; super::h265::NAL_HEADER_LEN]),
}

impl FragHeader {
    fn append_to(self, out: &mut Vec<u8>) {
        match self {
            Self::One(octet) => out.push(octet),
            Self::Two(octets) => out.extend_from_slice(&octets),
        }
    }
}

/// What one payload contributes to the access unit under construction.
#[derive(Debug)]
pub(crate) enum PayloadStep<'a> {
    /// NAL units, each complete, in order.
    Nals(Vec<Vec<u8>>),
    /// The start of a fragmented NAL unit.
    FragmentStart {
        /// The NAL unit's own header.
        header: FragHeader,
        /// The first fragment's bytes.
        body: &'a [u8],
        /// Whether the fragment also ends the NAL unit.
        ends: bool,
    },
    /// A continuation of the open fragmented NAL unit.
    Fragment {
        /// The fragment's bytes.
        body: &'a [u8],
        /// Whether the fragment ends the NAL unit.
        ends: bool,
    },
    /// The payload is not one this format decodes (the format has reported
    /// why): the whole access unit of its timestamp is discarded.
    Unsupported,
}

/// The packet facts a payload parser sees.
#[derive(Debug, Clone, Copy)]
pub(crate) struct ParseContext<'a> {
    /// Position of the packet in the input.
    pub(crate) index: usize,
    /// RTP payload, never empty.
    pub(crate) payload: &'a [u8],
}

/// The first bit of a slice header: `first_slice_segment_in_pic_flag` (ITU-T
/// H.265 §7.3.6.1), and in H.264 (§7.3.3) the whole `ue(v)` code of a
/// `first_mb_in_slice` of 0.
const FIRST_SLICE_MASK: u8 = 0x80;

/// The place of a slice in its picture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SlicePlace {
    /// The picture's first.
    First,
    /// Another one.
    Later,
    /// The NAL unit ends before its slice header.
    Unreadable,
}

/// The place of the slice whose header starts at `header`.
pub(crate) fn slice_place(header: &[u8]) -> SlicePlace {
    match header.first() {
        Some(octet) if octet & FIRST_SLICE_MASK != 0 => SlicePlace::First,
        Some(_) => SlicePlace::Later,
        None => SlicePlace::Unreadable,
    }
}

/// What a NAL unit is to the picture of its access unit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NalRole {
    /// One of its slices.
    Slice(SlicePlace),
    /// Something that goes before the slices: a delimiter, a parameter set, SEI.
    BeforeSlices,
    /// Anything else.
    Other,
}

impl NalRole {
    fn slice(self) -> Option<SlicePlace> {
        match self {
            Self::Slice(place) => Some(place),
            _ => None,
        }
    }
}

/// How many of `nals` are the first slice of a picture.
fn pictures<'a>(nals: impl Iterator<Item = &'a [u8]>, role: fn(&[u8]) -> NalRole) -> usize {
    nals.filter(|nal| role(nal) == NalRole::Slice(SlicePlace::First))
        .count()
}

/// Whether any unit of `packets` holds more than one picture.
fn has_units_of_two_pictures<T>(packets: &[Vec<u8>], format: &NalFormat<T>) -> Result<bool> {
    let mut unit = None;
    let mut count = 0;
    for (index, packet) in packets.iter().enumerate() {
        let hdr = RtpPacket::parse(packet)?;
        if hdr.payload.is_empty() {
            continue;
        }
        if unit != Some(hdr.timestamp) {
            (unit, count) = (Some(hdr.timestamp), 0);
        }
        let context = ParseContext {
            index,
            payload: hdr.payload,
        };
        count += match (format.parse_payload)(&context, &mut Vec::new())? {
            PayloadStep::Nals(nals) => pictures(nals.iter().map(Vec::as_slice), format.role),
            PayloadStep::FragmentStart { header, body, .. } => {
                let mut nal = Vec::new();
                header.append_to(&mut nal);
                nal.extend(body.first());
                pictures(core::iter::once(nal.as_slice()), format.role)
            }
            PayloadStep::Fragment { .. } | PayloadStep::Unsupported => 0,
        };
        if count > 1 {
            return Ok(true);
        }
        if hdr.marker {
            unit = None;
        }
    }
    Ok(false)
}

/// Whether the input has units of two pictures, found by one scan of it the
/// first time a unit needs to know.
struct FieldScan<'a, T> {
    packets: &'a [Vec<u8>],
    format: &'a NalFormat<T>,
    has_pairs: Option<bool>,
}

impl<T> FieldScan<'_, T> {
    fn has_pairs(&mut self) -> Result<bool> {
        if let Some(known) = self.has_pairs {
            return Ok(known);
        }
        let found =
            self.format.pairs_fields && has_units_of_two_pictures(self.packets, self.format)?;
        self.has_pairs = Some(found);
        Ok(found)
    }
}

/// Whether a unit whose NAL units are `nals` is delivered, given what is known
/// of its start ([`super::boundary`]). `has_field_pairs`: whether the input has
/// units of two pictures, asked only when it matters.
fn is_delivered(
    head: UnitHead,
    nals: &[Vec<u8>],
    role: fn(&[u8]) -> NalRole,
    has_field_pairs: impl FnOnce() -> Result<bool>,
) -> Result<bool> {
    let mut slices = nals.iter().filter_map(|nal| role(nal).slice());
    let has_its_start = match head {
        UnitHead::Whole => return Ok(true),
        UnitHead::Lost => return Ok(false),
        UnitHead::First => {
            let mut slices = slices.peekable();
            let is_opened = nals
                .first()
                .is_some_and(|nal| role(nal) == NalRole::BeforeSlices);
            // In any order the slices of one picture can come; not so where a
            // unit holds two.
            return Ok(match slices.peek() {
                Some(SlicePlace::Later) if !is_opened => {
                    slices.any(|place| place != SlicePlace::Later) && !has_field_pairs()?
                }
                _ => true,
            });
        }
        UnitHead::Delimited => true,
        UnitHead::Unproven => match slices.next() {
            Some(place) => place == SlicePlace::First,
            None => nals.iter().any(|nal| role(nal) == NalRole::BeforeSlices),
        },
    };
    let one_picture = pictures(nals.iter().map(Vec::as_slice), role) == 1;
    Ok(has_its_start && !(one_picture && has_field_pairs()?))
}

/// What the shared reassembly needs to know of one payload format.
pub(crate) struct NalFormat<T> {
    /// The report label of a unit lost to a sequence gap.
    pub(crate) gap_what: &'static str,
    /// The payload's place in its unit.
    pub(crate) unit_start: fn(&[u8]) -> UnitStart,
    /// One payload's contribution to its unit.
    pub(crate) parse_payload: PayloadParser,
    /// What a NAL unit is to its picture.
    pub(crate) role: fn(&[u8]) -> NalRole,
    /// Whether one unit can hold two pictures, the fields of a frame.
    pub(crate) pairs_fields: bool,
    /// The access unit of a timestamp and its NAL units, and whether its start
    /// is known or taken to be there.
    pub(crate) make_unit: fn(u32, Vec<Vec<u8>>, bool) -> T,
}

type PayloadParser = for<'a> fn(&ParseContext<'a>, &mut Vec<Damage>) -> Result<PayloadStep<'a>>;

const UNFINISHED_WHAT: &str = "access unit with an incomplete run of fragmentation units";
const GAP_ONLY_WHAT: &str = "RTP packet run (lost)";
const UNPROVEN_WHAT: &str =
    "access unit delivered from its first slice (what precedes it may be lost)";

/// The clock of both NAL-unit payload formats (RFC 6184 §8.1, RFC 7798 §7.1),
/// so a report can name a unit by its RTP timestamp.
const VIDEO_CLOCK: Timescale = broadcast_core::timescale!(90_000);

fn named_unit_dropped(what: &'static str, index: usize, timestamp: u32) -> Damage {
    unit_dropped(what, index).with_media_time(MediaTimeRange::at(VIDEO_CLOCK, i64::from(timestamp)))
}

/// The unit under construction.
#[derive(Default)]
struct OpenUnit {
    /// What is known of its start; `None` while nothing of it has arrived.
    head: Option<UnitHead>,
    /// Where its first packet is in the input.
    first: usize,
    timestamp: Option<u32>,
    nals: Vec<Vec<u8>>,
    /// The NAL unit whose fragments are arriving.
    fragments: Option<Vec<u8>>,
}

impl OpenUnit {
    fn has_media(&self) -> bool {
        !self.nals.is_empty() || self.fragments.is_some()
    }

    /// The timestamp to report when the unit is discarded; `None` when it held
    /// nothing.
    fn discard(&mut self) -> Option<u32> {
        let held = core::mem::take(self);
        held.timestamp.filter(|_| held.has_media())
    }

    /// Add one payload. `false` when it breaks a run of fragmentation units, so
    /// a NAL unit is missing its start, middle or end.
    fn add(&mut self, step: PayloadStep<'_>) -> bool {
        let ends = match (step, self.fragments.as_mut()) {
            (PayloadStep::Nals(nals), None) => {
                self.nals.extend(nals);
                false
            }
            (PayloadStep::FragmentStart { header, body, ends }, None) => {
                let mut nal = Vec::with_capacity(size_of::<FragHeader>() + body.len());
                header.append_to(&mut nal);
                nal.extend_from_slice(body);
                self.fragments = Some(nal);
                ends
            }
            (PayloadStep::Fragment { body, ends }, Some(nal)) => {
                nal.extend_from_slice(body);
                ends
            }
            _ => return false,
        };
        if ends {
            self.nals.extend(self.fragments.take());
        }
        true
    }
}

/// Reassemble access units from whole RTP packets in sequence order.
///
/// `boundaries` says what is known before the first packet. A unit ends at a
/// marker bit or a timestamp change. A unit a sequence gap damaged is discarded
/// whole and reported by its timestamp, and so is the unit after a gap unless
/// its slices are all there; [`super::boundary`] has the rule. One delivered
/// though something before its slices may be missing is reported at a lower
/// severity. Every gap gives at least one report, at the packet that revealed
/// it. A packet with an empty
/// payload is received, not lost: it advances the sequence tracking and
/// carries no media. A unit whose fragments do not form whole NAL units is
/// discarded and reported the same way.
pub(crate) fn reassemble_with<T>(
    packets: &[Vec<u8>],
    mut boundaries: UnitBoundaries,
    format: &NalFormat<T>,
) -> Result<Reassembly<T>> {
    let mut damage: Vec<Damage> = Vec::new();
    let mut units: Vec<T> = Vec::new();
    let mut open = OpenUnit::default();
    let mut last_seq: Option<u16> = None;
    let mut discarded_ts: Option<u32> = None;
    let mut unreported_gap: Option<usize> = None;
    let mut scan = FieldScan {
        packets,
        format,
        has_pairs: None,
    };

    for (index, pkt) in packets.iter().enumerate() {
        let hdr = RtpPacket::parse(pkt)?;
        let payload = hdr.payload;
        let timestamp = hdr.timestamp;
        let sequence = hdr.sequence_number.get();
        let lost = last_seq.map_or(0, |last| sequence.wrapping_sub(last.wrapping_add(1)));
        last_seq = Some(sequence);
        if lost != 0 {
            boundaries.lost(lost, None);
            if let Some(at) = unreported_gap.take() {
                damage.push(unit_dropped(GAP_ONLY_WHAT, at));
            }
            match open.discard() {
                Some(cut) => {
                    damage.push(named_unit_dropped(format.gap_what, index, cut));
                    discarded_ts = Some(cut);
                }
                None => unreported_gap = Some(index),
            }
        }
        if payload.is_empty() {
            continue;
        }
        let head = boundaries.received(timestamp, hdr.marker, (format.unit_start)(payload));
        if head == UnitHead::Lost && discarded_ts != Some(timestamp) {
            damage.push(named_unit_dropped(format.gap_what, index, timestamp));
            discarded_ts = Some(timestamp);
            unreported_gap = unreported_gap.filter(|&at| at != index);
        }
        if let Some(at) = unreported_gap.take() {
            damage.push(unit_dropped(GAP_ONLY_WHAT, at));
        }
        if open.timestamp.is_some_and(|ts| ts != timestamp) {
            close(&mut open, index, &mut scan, &mut units, &mut damage)?;
        }
        if discarded_ts == Some(timestamp) {
            continue;
        }
        if open.head.is_none() {
            (open.head, open.first) = (Some(head), index);
        }
        open.timestamp = Some(timestamp);
        let step = (format.parse_payload)(&ParseContext { index, payload }, &mut damage)?;
        if matches!(step, PayloadStep::Unsupported) {
            open = OpenUnit::default();
            discarded_ts = Some(timestamp);
            continue;
        }
        if !open.add(step) {
            open = OpenUnit::default();
            damage.push(named_unit_dropped(UNFINISHED_WHAT, index, timestamp));
            discarded_ts = Some(timestamp);
            continue;
        }
        if hdr.marker && open.fragments.is_none() {
            close(&mut open, index, &mut scan, &mut units, &mut damage)?;
        }
    }
    let last = packets.len().saturating_sub(1);
    if let Some(at) = unreported_gap {
        damage.push(unit_dropped(GAP_ONLY_WHAT, at));
    }
    if boundaries.end_is_missing()
        && let Some(cut) = open.discard()
    {
        damage.push(named_unit_dropped(format.gap_what, last, cut));
    }
    close(&mut open, last, &mut scan, &mut units, &mut damage)?;
    Ok(Reassembly { units, damage })
}

/// End the open unit: delivered when its NAL units are complete, else reported.
fn close<T>(
    open: &mut OpenUnit,
    index: usize,
    scan: &mut FieldScan<'_, T>,
    units: &mut Vec<T>,
    damage: &mut Vec<Damage>,
) -> Result<()> {
    let ended = core::mem::take(open);
    let Some(timestamp) = ended.timestamp else {
        return Ok(());
    };
    if ended.fragments.is_some() {
        damage.push(named_unit_dropped(UNFINISHED_WHAT, index, timestamp));
    } else if !ended.nals.is_empty() {
        let head = ended.head.unwrap_or(UnitHead::Whole);
        let format = scan.format;
        let has_field_pairs = || scan.has_pairs();
        let nals = &ended.nals;
        if !is_delivered(head, nals, format.role, has_field_pairs)? {
            damage.push(named_unit_dropped(format.gap_what, ended.first, timestamp));
            return Ok(());
        }
        let unproven = head == UnitHead::Unproven;
        if unproven {
            damage.push(
                Damage::new(
                    DamageKind::MediaUnitDamaged,
                    Severity::Informational,
                    UNPROVEN_WHAT,
                )
                .with_ordinal(ended.first as u64)
                .with_media_time(MediaTimeRange::at(VIDEO_CLOCK, i64::from(timestamp))),
            );
        }
        units.push((format.make_unit)(timestamp, ended.nals, !unproven));
    }
    Ok(())
}
