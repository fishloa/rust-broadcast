//! One track taken out of a multiplexed fragmented movie, ISO/IEC
//! 14496-12:2026 §8.8.
//!
//! A CMAF track file and a DASH `Representation` hold one track, while an HLS
//! media playlist may carry audio and video in one segment. [`init_for_track`]
//! and [`segment_for_track`] derive the single-track form of the same media:
//! the samples, their times and their protection are the source's, only the
//! boxes that describe the other tracks go and the offsets that crossed them
//! are restated.

use alloc::vec::Vec;
use core::ops::Range;

use broadcast_core::ids::TrackId;
use broadcast_core::len::need_in;
use broadcast_core::{ParseWith, Serialize};

use crate::box_support::ChildOrder;
use crate::box_types::{BOX_HEADER_MIN_SIZE, BoxHeader, BoxIter, BoxType};
use crate::cenc::{SAIO, SampleAuxInfoOffsetsBox};
use crate::error::{Error, Result};
use crate::frag_offsets::{MdatRange, mdat_ranges, sample_bytes_budget, sample_ranges_in_run};
use crate::init_segment::MovieBox;
use crate::limits::Limits;
use crate::movie_fragment::{
    MoofChild, MovieFragmentBox, TFHD_DEFAULT_BASE_IS_MOOF, TrackFragmentBox, TrafChild,
};
use crate::writer::{self, EmptyTrack, FragmentOptions, fragmented_segment_parts};

/// The initialization segment of `track` alone: `init` without the `trak`,
/// `trex` and `trep` of every other track.
///
/// # Errors
/// [`Error::InvalidInput`] when `init` holds no such track, and any error of
/// parsing or writing its `moov`.
pub fn init_for_track(init: &[u8], track: TrackId, limits: &Limits) -> Result<Vec<u8>> {
    let mut out = Vec::with_capacity(init.len());
    let mut found = false;
    for item in BoxIter::new(init) {
        let item = item?;
        if !item.header.box_type.is(b"moov") {
            out.extend_from_slice(item.bytes);
            continue;
        }
        let mut movie = MovieBox::parse_with(item.bytes, limits)?;
        movie.tracks.retain(|t| t.tkhd.track_id == track);
        found |= !movie.tracks.is_empty();
        movie.order = ChildOrder::default();
        if let Some(extends) = &mut movie.mvex {
            extends.trex.retain(|t| t.track_id == track);
            extends.trep.retain(|t| t.track_id() == track.value());
            extends.order = ChildOrder::default();
        }
        movie.serialize_append(&mut out)?;
    }
    if !found {
        return Err(Error::InvalidInput(
            "the initialization segment holds no such track",
        ));
    }
    Ok(out)
}

/// The media segment (or part of one) of `track` alone.
///
/// Every `moof` keeps the fragments of `track` and is followed by one `mdat`
/// with their samples; a `moof` with none is left out with its data. A `sidx`
/// or `ssix` goes, because it states sizes of the multiplexed segment; every
/// other box (`styp`, `emsg`, `prft`) stays in its place.
///
/// A segment whose fragments have no sample of the track holds no fragment, or
/// with `empty` the one that states the track empty for that time, in the place
/// of the first `moof`.
///
/// # Errors
/// Any error of parsing the fragments or of locating their samples.
pub fn segment_for_track(
    segment: &[u8],
    track: TrackId,
    limits: &Limits,
    empty: Option<EmptyTrack>,
) -> Result<Vec<u8>> {
    let mdats = mdat_ranges(segment);
    let mut out = Vec::new();
    let mut held = false;
    let mut left_out = None;
    for piece in pieces(segment, limits)? {
        match piece {
            Piece::Other(bytes) => out.extend_from_slice(bytes),
            Piece::Fragment { moof, offset } => {
                let Some(fragment) = TrackFragment::select(segment, &mdats, &moof, offset, track)?
                else {
                    left_out.get_or_insert((out.len(), moof.mfhd.sequence_number));
                    continue;
                };
                held = true;
                fragment.moof.serialize_append(&mut out)?;
                let header =
                    BoxHeader::for_payload(BoxType::from_bytes(*b"mdat"), None, fragment.data_len);
                header.serialize_append(&mut out)?;
                for range in fragment.data {
                    out.extend_from_slice(&segment[range]);
                }
            }
        }
    }
    if let (false, Some(empty), Some((at, sequence_number))) = (held, empty, left_out) {
        let options = FragmentOptions {
            sequence_number,
            styp: None,
            events: &[],
            layout: None,
            position: 0,
        };
        let fragment = fragmented_segment_parts(&[writer::TrackFragment::Empty(empty)], &options)?;
        out.splice(at..at, fragment.bytes);
    }
    Ok(out)
}

/// The size in bytes of what [`segment_for_track`] makes of `segment` for each
/// track it has samples of, in the order the tracks first appear.
///
/// # Errors
/// As [`segment_for_track`].
pub fn segment_track_sizes(segment: &[u8], limits: &Limits) -> Result<Vec<(TrackId, u64)>> {
    Ok(segment_track_spans(segment, limits)?
        .into_iter()
        .filter(|(_, span)| span.bytes > 0)
        .map(|(track, span)| (track, span.bytes))
        .collect())
}

/// Where one track's samples of a segment start, how long they last, in the
/// track's timescale, and how many bytes they take on their own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct TrackSpan {
    /// The `tfdt` of the track's first fragment (§8.8.12).
    pub start: u64,
    /// The earliest presentation time of any sample of the track: its decode time and
    /// composition offset (§8.6.1.3), which is later than `start` when pictures are
    /// reordered. `start` when the track has no sample.
    pub shown: u64,
    /// The sum of the durations of every sample of the track (§8.8.8).
    pub duration: u64,
    /// The size of what [`segment_for_track`] makes of the segment for the track, `0` when the
    /// track has no sample in it.
    pub bytes: u64,
}

/// The [`TrackSpan`] of each track `segment` has a fragment of, in the order
/// the tracks first appear.
///
/// # Errors
/// As [`segment_for_track`].
pub fn segment_track_spans(segment: &[u8], limits: &Limits) -> Result<Vec<(TrackId, TrackSpan)>> {
    let mdats = mdat_ranges(segment);
    let mut shared = 0u64;
    let mut spans: Vec<(TrackId, TrackSpan)> = Vec::new();
    for piece in pieces(segment, limits)? {
        match piece {
            Piece::Other(bytes) => shared += bytes.len() as u64,
            Piece::Fragment { moof, offset } => {
                let mut seen: Vec<TrackId> = Vec::new();
                for traf in &moof.traf {
                    let track = traf.tfhd.track_id;
                    let default = u64::from(traf.tfhd.default_sample_duration.unwrap_or(0));
                    let decoded = traf.tfdt.map_or(0, |tfdt| tfdt.base_media_decode_time());
                    let (mut lasting, mut shown) = (0u64, None::<u64>);
                    for sample in traf.trun.iter().flat_map(|run| &run.samples) {
                        let at = decoded.saturating_add(lasting);
                        let offset = sample.sample_composition_time_offset.unwrap_or(0);
                        let when = at.saturating_add_signed(offset);
                        shown = Some(shown.map_or(when, |earliest| earliest.min(when)));
                        lasting += sample.sample_duration.map_or(default, u64::from);
                    }
                    let at = match spans.iter().position(|(id, _)| *id == track) {
                        Some(at) => {
                            let span = &mut spans[at].1;
                            span.shown = shown.map_or(span.shown, |first| span.shown.min(first));
                            at
                        }
                        None => {
                            spans.push((
                                track,
                                TrackSpan {
                                    start: decoded,
                                    shown: shown.unwrap_or(decoded),
                                    duration: 0,
                                    bytes: 0,
                                },
                            ));
                            spans.len() - 1
                        }
                    };
                    spans[at].1.duration += lasting;
                    if seen.contains(&track) {
                        continue;
                    }
                    seen.push(track);
                    if let Some(fragment) =
                        TrackFragment::select(segment, &mdats, &moof, offset, track)?
                    {
                        spans[at].1.bytes += fragment.moof.serialized_len() as u64
                            + BOX_HEADER_MIN_SIZE as u64
                            + fragment.data_len;
                    }
                }
            }
        }
    }
    for (_, span) in &mut spans {
        if span.bytes > 0 {
            span.bytes += shared;
        }
    }
    Ok(spans)
}

enum Piece<'a> {
    Fragment {
        moof: MovieFragmentBox,
        offset: usize,
    },
    Other(&'a [u8]),
}

fn pieces<'a>(segment: &'a [u8], limits: &Limits) -> Result<Vec<Piece<'a>>> {
    let mut zero_width = limits.max_zero_width_trun_samples;
    let mut out = Vec::new();
    for item in BoxIter::new(segment) {
        let item = item?;
        let kind = item.header.box_type;
        if kind.is(b"moof") {
            out.push(Piece::Fragment {
                moof: MovieFragmentBox::parse_body_limited(
                    item.payload(),
                    &mut zero_width,
                    limits,
                )?,
                offset: item.start,
            });
        } else if !(kind.is(b"mdat") || kind.is(b"sidx") || kind.is(b"ssix")) {
            out.push(Piece::Other(item.bytes));
        }
    }
    Ok(out)
}

/// One `moof` reduced to one track, and where its samples lie in the source.
struct TrackFragment {
    moof: MovieFragmentBox,
    data: Vec<Range<usize>>,
    data_len: u64,
}

impl TrackFragment {
    /// `None` when `moof` has no sample of `track`.
    fn select(
        segment: &[u8],
        mdats: &[MdatRange],
        moof: &MovieFragmentBox,
        offset: usize,
        track: TrackId,
    ) -> Result<Option<Self>> {
        let mut resolved = 0;
        let samples = sample_ranges_in_run(
            offset as u64,
            moof,
            track,
            mdats,
            sample_bytes_budget(segment.len() as u64),
            &mut resolved,
        )?;
        if samples.is_empty() {
            return Ok(None);
        }
        let mut data: Vec<Range<usize>> = Vec::new();
        let mut data_len = 0u64;
        for sample in &samples {
            let start = to_usize(sample.start)?;
            let end = to_usize(sample.end)?;
            need_in(segment, end, "sample of the selected track")?;
            data_len += sample.end - sample.start;
            match data.last_mut() {
                Some(last) if last.end == start => last.end = end,
                _ => data.push(start..end),
            }
        }

        let mut kept = MovieFragmentBox::new(moof.mfhd, Vec::new());
        let mut source_at = BOX_HEADER_MIN_SIZE;
        let mut moves = Vec::new();
        for child in moof.child_order_for_rewrite() {
            match child {
                MoofChild::Mfhd => {
                    source_at += moof.mfhd.serialized_len();
                    kept.order.push(MoofChild::Mfhd);
                }
                MoofChild::Traf(index) => {
                    let Some(traf) = moof.traf.get(index) else {
                        continue;
                    };
                    if traf.tfhd.track_id == track {
                        kept.order.push(MoofChild::Traf(kept.traf.len()));
                        moves.push(source_at..source_at + traf.serialized_len());
                        kept.traf.push(moof_relative(traf.clone()));
                    }
                    source_at += traf.serialized_len();
                }
                MoofChild::Opaque(other) => {
                    source_at += other.serialized_len();
                    kept.order.push(MoofChild::Opaque(other));
                }
            }
        }
        place_runs(&mut kept, samples.iter().map(|s| s.end - s.start))?;
        move_auxiliary_offsets(&mut kept, &moves, offset)?;
        Ok(Some(Self {
            moof: kept,
            data,
            data_len,
        }))
    }
}

fn to_usize(value: u64) -> Result<usize> {
    usize::try_from(value).map_err(|_| Error::InvalidInput("offset outside the address space"))
}

fn moof_relative(mut traf: TrackFragmentBox) -> TrackFragmentBox {
    traf.tfhd.base_data_offset = None;
    traf.tfhd.flags |= TFHD_DEFAULT_BASE_IS_MOOF;
    if let Some(first) = traf.trun.first_mut() {
        first.data_offset = Some(0);
    }
    traf
}

fn place_runs(moof: &mut MovieFragmentBox, mut sizes: impl Iterator<Item = u64>) -> Result<()> {
    let mut at = (moof.serialized_len() + BOX_HEADER_MIN_SIZE) as u64;
    for run in moof.traf.iter_mut().flat_map(|traf| traf.trun.iter_mut()) {
        if run.data_offset.is_some() {
            run.data_offset =
                Some(i32::try_from(at).map_err(|_| Error::fragment_too_large(i32::MAX as u64))?);
        }
        at += sizes.by_ref().take(run.samples.len()).sum::<u64>();
    }
    Ok(())
}

/// Restate each `saio` for where its track fragment now lies. The offsets point
/// into the `senc` of the same fragment and count from the first byte of the
/// `moof`, or from the start of the file when the source stated an absolute
/// base (§8.7.9.3).
fn move_auxiliary_offsets(
    moof: &mut MovieFragmentBox,
    sources: &[Range<usize>],
    moof_offset: usize,
) -> Result<()> {
    let mut at = BOX_HEADER_MIN_SIZE;
    let mut starts = Vec::with_capacity(moof.traf.len());
    for child in moof.child_order_for_rewrite() {
        at += match child {
            MoofChild::Mfhd => moof.mfhd.serialized_len(),
            MoofChild::Opaque(other) => other.serialized_len(),
            MoofChild::Traf(index) => {
                starts.push(at);
                moof.traf.get(index).map_or(0, Serialize::serialized_len)
            }
        };
    }
    for ((traf, source), start) in moof.traf.iter_mut().zip(sources).zip(starts) {
        let end = start + traf.serialized_len();
        for child in &mut traf.order {
            let TrafChild::Opaque(child) = child else {
                continue;
            };
            if child.box_type != SAIO {
                continue;
            }
            let mut bytes = Vec::new();
            child.serialize_append(&mut bytes)?;
            let mut offsets = SampleAuxInfoOffsetsBox::parse_box(&bytes)?;
            for offset in &mut offsets.offsets {
                let stated = to_usize(*offset)?;
                let from_moof = if source.contains(&stated) {
                    stated
                } else {
                    stated.wrapping_sub(moof_offset)
                };
                if !source.contains(&from_moof) {
                    return Err(Error::InvalidInput(
                        "saio points outside its own track fragment",
                    ));
                }
                *offset = (end - (source.end - from_moof)) as u64;
            }
            bytes.clear();
            offsets.serialize_append(&mut bytes)?;
            child.data = bytes.split_off(BOX_HEADER_MIN_SIZE);
        }
    }
    Ok(())
}
