//! The read half: parse one period's playlist into typed segments and plan a
//! catch-up playlist over the archive plus the live Trunk's tail.
//!
//! [`parse_period_playlist`] is the only reader of the format. It cuts a torn
//! tail line (a crash can leave one), parses the rest through
//! [`broadcast_hls::MediaPlaylist::parse_with_options`] with the timing tag
//! declared segment-scoped, and validates every archive invariant: the marker
//! tag matches the file, every segment's URI is the period's own media file,
//! its byte range is explicit, it carries at most one timing tag (a segment
//! without one is read as untimed and counted in
//! [`PeriodPlaylist::untimed_segments`]) and its sequence is continuous, and no segment carries a gap, a key or a part. A failure
//! makes that one period unreadable; it never affects another period.

use std::time::Duration;

use broadcast_core::range::ByteRange;
use broadcast_core::stage::Instant;
use broadcast_core::timescale::{Rounding, Timescale, rescale};
use broadcast_hls::{MediaPlaylist, ParseDiagnosticKind, ParseOptions};
use media_plane::ids::SegmentSeq;

use crate::format;
use crate::{ArchiveContainer, PeriodNum};

/// The byte range at `offset` for `length` bytes, or `None` for a zero length:
/// an archive never records an empty range.
pub(crate) fn span(offset: u64, length: u64) -> Option<ByteRange> {
    (length > 0).then(|| ByteRange::new(offset, length))
}

/// One archived segment, with the exact values it was written with and the
/// byte ranges that locate it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct ArchivedSegment {
    /// The archive sequence number (`EXT-X-MEDIA-SEQUENCE + index`).
    pub seq: SegmentSeq,
    /// The segment's start on the Trunk's timeline.
    pub start: Instant,
    /// The segment's exact duration.
    pub duration: Duration,
    /// Whether `#EXT-X-DISCONTINUITY` precedes this segment.
    pub discontinuous: bool,
    /// The period this segment's bytes live in.
    pub period: PeriodNum,
    /// The segment's bytes within the period's media file.
    pub span: ByteRange,
    /// The period's init bytes (fMP4 only), located within the same media
    /// file.
    pub init: Option<ByteRange>,
    /// The wall-clock time the segment was recorded with, if the host
    /// supplied one.
    pub wall: Option<jiff::Timestamp>,
    /// Whether the playlist recorded this segment's Trunk timing. An untimed
    /// segment's duration is its `EXTINF` and its start follows the
    /// previous segment's end (the first one starts at zero).
    pub timed: bool,
}

/// One programme boundary an archive playlist records.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ArchivedProgramme {
    /// The period holding the boundary.
    pub period: PeriodNum,
    /// The sequence number of the segment the `EXT-X-DATERANGE` is attached
    /// to (the observed boundary).
    pub first_seq: SegmentSeq,
    /// The DVB service id.
    pub service_id: u16,
    /// The DVB event id.
    pub event_id: u16,
    /// The programme title, when the event carried one.
    pub title: Option<String>,
    /// The announced start time, when decodable.
    pub scheduled_start: Option<jiff::Timestamp>,
    /// The announced duration, when decodable.
    pub planned: Option<Duration>,
}

/// One period's parsed playlist.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct PeriodPlaylist {
    /// Every complete segment record, in playlist order.
    pub segments: Vec<ArchivedSegment>,
    /// Every programme boundary the playlist records.
    pub programmes: Vec<ArchivedProgramme>,
    /// Whether the playlist ends with `#EXT-X-ENDLIST`.
    pub closed: bool,
    /// Bytes discarded from the tail: trailing NULs plus an incomplete final
    /// line.
    pub torn_bytes: usize,
    /// Incomplete final records discarded (a record whose URI line never
    /// landed): zero or one.
    pub torn_records: usize,
    /// Segments the playlist carries no timing tag for, read as untimed (see
    /// [`ArchivedSegment::timed`]).
    pub untimed_segments: usize,
    /// How many segments flagged discontinuous every older period of the
    /// archive carried (the marker's `DISCONTINUITIES`), including those of
    /// periods since evicted. `None` for a version 1 archive, which wrote no
    /// count: the reader rebuilds it from the older periods.
    pub discontinuities_before: Option<u64>,
}

impl PeriodPlaylist {
    /// How many of this period's own segments are flagged discontinuous.
    #[must_use]
    pub fn discontinuities(&self) -> u64 {
        discontinuous_in(&self.segments)
    }

    /// The segment numbered `seq`. Sequence numbers are contiguous within a
    /// period.
    #[must_use]
    pub fn segment(&self, seq: SegmentSeq) -> Option<&ArchivedSegment> {
        let first = self.segments.first()?.seq;
        let index = seq.value().checked_sub(first.value())?;
        self.segments.get(usize::try_from(index).ok()?)
    }

    /// The period's summary, `None` while it holds no segment.
    #[must_use]
    pub fn summary(&self) -> Option<PeriodSummary> {
        PeriodSummary::of(&self.segments)
    }

    /// The summary of the segments numbered `from` and above, `None` when
    /// there is none.
    #[must_use]
    pub fn summary_from(&self, from: SegmentSeq) -> Option<PeriodSummary> {
        let start = self.segments.partition_point(|s| s.seq < from);
        PeriodSummary::of(self.segments.get(start..)?)
    }
}

fn discontinuous_in(segments: &[ArchivedSegment]) -> u64 {
    u64::try_from(segments.iter().filter(|s| s.discontinuous).count()).unwrap_or(u64::MAX)
}

/// What a catch-up playlist's header and window need to know of a run of one
/// period's segments, in a fixed size.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct PeriodSummary {
    /// The period.
    pub period: PeriodNum,
    /// The first segment's sequence number.
    pub first: SegmentSeq,
    /// The last segment's sequence number.
    pub last: SegmentSeq,
    /// The duration of all the segments together.
    pub duration: Duration,
    /// The last segment's duration.
    pub last_duration: Duration,
    /// The longest segment's duration.
    pub longest: Duration,
    /// The duration of one segment that `EXTINF` writes with a fraction, if
    /// any does (it decides the playlist's `EXT-X-VERSION`).
    pub fractional: Option<Duration>,
    /// How many of the segments are flagged discontinuous.
    pub discontinuities: u64,
    /// The first init a segment names (fMP4).
    pub init: Option<ByteRange>,
}

impl PeriodSummary {
    fn of(segments: &[ArchivedSegment]) -> Option<Self> {
        let (first, last) = (segments.first()?, segments.last()?);
        Some(Self {
            period: first.period,
            first: first.seq,
            last: last.seq,
            duration: segments
                .iter()
                .map(|s| s.duration)
                .fold(Duration::ZERO, Duration::saturating_add),
            last_duration: last.duration,
            longest: segments
                .iter()
                .map(|s| s.duration)
                .max()
                .unwrap_or_default(),
            fractional: segments
                .iter()
                .map(|s| s.duration)
                .find(|duration| duration.subsec_nanos() != 0 && has_fraction(*duration)),
            discontinuities: discontinuous_in(segments),
            init: segments.iter().find_map(|s| s.init),
        })
    }

    /// Whether `seq` is one of the segments summarised.
    #[must_use]
    pub fn contains(&self, seq: SegmentSeq) -> bool {
        (self.first..=self.last).contains(&seq)
    }

    /// How many segments are summarised.
    #[must_use]
    pub fn segments(&self) -> u64 {
        u64::from(self.last.value().saturating_sub(self.first.value())).saturating_add(1)
    }
}

fn has_fraction(duration: Duration) -> bool {
    MediaPlaylist {
        segments: vec![broadcast_hls::MediaSegment {
            duration: broadcast_hls::DecimalSeconds::from_duration(duration),
            ..Default::default()
        }],
        ..Default::default()
    }
    .computed_version()
    .is_some()
}

/// A tag an archive period never carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum UnsupportedTag {
    /// `#EXT-X-GAP` — the archive never records a gap segment.
    Gap,
    /// `#EXT-X-KEY` — the archive is unencrypted.
    Key,
    /// `#EXT-X-PART` / an open LL-HLS segment.
    Parts,
}

impl UnsupportedTag {
    /// The spec token of the tag.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::Gap => "EXT-X-GAP",
            Self::Key => "EXT-X-KEY",
            Self::Parts => "EXT-X-PART",
        }
    }
}

broadcast_core::impl_spec_display!(UnsupportedTag);

/// Why one period's playlist is not a readable archive period.
#[derive(Debug, Clone, thiserror::Error)]
#[non_exhaustive]
pub enum PlaylistError {
    /// `broadcast-hls` rejected the playlist text.
    #[error(transparent)]
    Hls(#[from] broadcast_hls::Error),
    /// The archive marker tag is missing (or the file is not UTF-8 text).
    #[error("not an archive period playlist")]
    NotAnArchive,
    /// The marker names a format version this reader does not know.
    #[error("unsupported archive format version {found}")]
    #[non_exhaustive]
    UnsupportedVersion {
        /// The version the marker names.
        found: u64,
    },
    /// The marker's container is not the one being read.
    #[error("the archive marker names a different container")]
    ContainerMismatch,
    /// The marker's period number is not the file's.
    #[error("archive marker names period {tag}, but the file is period {file}")]
    #[non_exhaustive]
    PeriodMismatch {
        /// The marker's period number.
        tag: u32,
        /// The file's period number.
        file: u32,
    },
    /// A segment carries more than one timing tag.
    #[error("segment {index} has more than one timing tag")]
    #[non_exhaustive]
    DuplicateTiming {
        /// The segment's playlist index.
        index: usize,
    },
    /// A segment's timing `SEQ` does not match its playlist position.
    #[error("segment {index}'s timing sequence number does not match its playlist position")]
    #[non_exhaustive]
    SequenceMismatch {
        /// The segment's playlist index.
        index: usize,
    },
    /// A segment's timing tag is present but malformed (a non-zero
    /// `TIMESCALE` is required).
    #[error("segment {index}'s timing tag is malformed")]
    #[non_exhaustive]
    MalformedTiming {
        /// The segment's playlist index.
        index: usize,
    },
    /// A segment's URI is not the period's own media file.
    #[error("segment {index}'s URI is not this period's media file")]
    #[non_exhaustive]
    ForeignUri {
        /// The segment's playlist index.
        index: usize,
    },
    /// A segment has no explicit byte-range offset (or a zero length).
    #[error("segment {index} has no explicit byte range")]
    #[non_exhaustive]
    MissingOffset {
        /// The segment's playlist index.
        index: usize,
    },
    /// A segment's byte range is not after the previous one.
    #[error("segment {index}'s byte range overlaps or precedes the previous segment")]
    #[non_exhaustive]
    Overlap {
        /// The segment's playlist index.
        index: usize,
    },
    /// An fMP4 segment carries no `EXT-X-MAP` byte range.
    #[error("segment {index} has no EXT-X-MAP byte range")]
    #[non_exhaustive]
    MissingMap {
        /// The segment's playlist index.
        index: usize,
    },
    /// The playlist carries a tag the archive never writes.
    #[error("segment {index} carries an unsupported tag: {tag}")]
    #[non_exhaustive]
    Unsupported {
        /// The segment's playlist index.
        index: usize,
        /// The tag.
        tag: UnsupportedTag,
    },
    /// A media segment follows `#EXT-X-ENDLIST` (RFC 8216 §4.3.3.4 closes the
    /// playlist).
    #[error("a media segment follows EXT-X-ENDLIST")]
    RecordAfterEndlist,
    /// `#EXT-X-ENDLIST` appears more than once (RFC 8216 §4.3.3.4).
    #[error("EXT-X-ENDLIST appears more than once")]
    DuplicateEndlist,
    /// The playlist file disappeared between listing and reading (a racing
    /// eviction), distinct from corruption.
    #[error("period playlist not found")]
    NotFound,
    /// Reading the playlist failed with an I/O error.
    #[error("io: {kind}")]
    #[non_exhaustive]
    Io {
        /// The error kind.
        kind: std::io::ErrorKind,
    },
    /// The playlist file exceeded the named byte limit it is read under.
    #[error("{limit_name} exceeds the configured limit of {limit_bytes} bytes")]
    #[non_exhaustive]
    TooLarge {
        /// Name of the document being read.
        limit_name: &'static str,
        /// The ceiling it exceeded, in bytes.
        limit_bytes: u64,
    },
}

/// Why reading an archived segment's bytes failed.
#[derive(Debug, Clone, thiserror::Error)]
#[non_exhaustive]
pub enum ReadError {
    /// The period's media file no longer exists (retention evicted it).
    #[error("archived period {period} was evicted")]
    #[non_exhaustive]
    Gone {
        /// The period.
        period: PeriodNum,
    },
    /// The recorded byte range is not backed by the media file.
    #[error("{span} is beyond the {file_len}-byte period file")]
    #[non_exhaustive]
    RangeBeyondFile {
        /// The recorded range.
        span: ByteRange,
        /// The media file's real length.
        file_len: u64,
    },
    /// The requested range covers no bytes; an archive records none.
    #[error("{span} covers no bytes")]
    #[non_exhaustive]
    EmptyRange {
        /// The requested range.
        span: ByteRange,
    },
    /// The period's playlist is unreadable.
    #[error(transparent)]
    Playlist(#[from] PlaylistError),
    /// An fMP4 recovery scan failed.
    #[error(transparent)]
    Recover(#[from] crate::recover::RecoverError),
    /// The floor rebuilt for a damaged period does not fit the 32-bit
    /// sequence space, so no restart number above it exists.
    #[error(
        "the floor of damaged period {period} ({counted} counted) is beyond the sequence space: {cause}"
    )]
    #[non_exhaustive]
    FloorBeyondSequenceSpace {
        /// The damaged period.
        period: PeriodNum,
        /// The count the floor was built from.
        counted: u64,
        /// Why the playlist was rejected.
        cause: Box<PlaylistError>,
    },
    /// An I/O error, by kind.
    #[error("io: {kind}")]
    #[non_exhaustive]
    Io {
        /// The error kind.
        kind: std::io::ErrorKind,
    },
}

impl ReadError {
    /// Builds [`Self::Gone`].
    #[must_use]
    pub fn gone(period: PeriodNum) -> Self {
        Self::Gone { period }
    }

    /// Builds [`Self::RangeBeyondFile`].
    #[must_use]
    pub fn range_beyond_file(span: ByteRange, file_len: u64) -> Self {
        Self::RangeBeyondFile { span, file_len }
    }
}

impl ArchivedSegment {
    /// A segment with a continuous timeline, no init and no wall time.
    #[must_use]
    pub fn new(
        seq: SegmentSeq,
        start: Instant,
        duration: Duration,
        period: PeriodNum,
        span: ByteRange,
    ) -> Self {
        Self {
            seq,
            start,
            duration,
            discontinuous: false,
            period,
            span,
            init: None,
            wall: None,
            timed: true,
        }
    }

    /// Set whether a discontinuity precedes the segment.
    #[must_use]
    pub fn with_discontinuous(mut self, discontinuous: bool) -> Self {
        self.discontinuous = discontinuous;
        self
    }

    /// Set the period's init span (fMP4).
    #[must_use]
    pub fn with_init(mut self, init: Option<ByteRange>) -> Self {
        self.init = init;
        self
    }

    /// Set the wall-clock time the segment was recorded with.
    #[must_use]
    pub fn with_wall(mut self, wall: Option<jiff::Timestamp>) -> Self {
        self.wall = wall;
        self
    }
}

/// One archived segment, or a live Tail segment, in a catch-up playlist.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct CatchupSegment<G> {
    /// The segment's sequence number.
    pub seq: SegmentSeq,
    /// Its exact duration.
    pub duration: Duration,
    /// Whether a discontinuity precedes it.
    pub discontinuous: bool,
    /// The init that decodes it.
    pub init: Option<InitRef<G>>,
}

impl<G> CatchupSegment<G> {
    /// A catch-up segment with a continuous timeline and no init.
    #[must_use]
    pub fn new(seq: SegmentSeq, duration: Duration) -> Self {
        Self {
            seq,
            duration,
            discontinuous: false,
            init: None,
        }
    }

    /// Set whether a discontinuity precedes the segment.
    #[must_use]
    pub fn with_discontinuous(mut self, discontinuous: bool) -> Self {
        self.discontinuous = discontinuous;
        self
    }

    /// Set the init reference.
    #[must_use]
    pub fn with_init(mut self, init: Option<InitRef<G>>) -> Self {
        self.init = init;
        self
    }
}

impl<G> From<&ArchivedSegment> for CatchupSegment<G> {
    fn from(s: &ArchivedSegment) -> Self {
        Self {
            seq: s.seq,
            duration: s.duration,
            discontinuous: s.discontinuous,
            init: s.init.map(|span| InitRef::Archived {
                period: s.period,
                span,
            }),
        }
    }
}

/// What the caller's catch-up playlist names each of its resources by, on
/// top of the segment list: the relative URI a segment is listed under and
/// the `#EXT-X-MAP` URI for an init.
///
/// Both are the caller's, because the URIs are routes of the caller's own
/// HTTP surface (a `/catchup/…` path, a query naming the program) that this
/// crate neither knows nor ranges over.
pub trait CatchupUris<G> {
    /// The URI a segment is listed under (RFC 8216bis §4.4.3). Called once
    /// per segment, in window order.
    fn segment(&self, seq: SegmentSeq, duration: Duration) -> String;

    /// The `#EXT-X-MAP` URI for a segment's init (RFC 8216bis §4.4.4.5).
    /// `None` for a segment with no map: a container whose segments are
    /// self-initialising (a MPEG-2 TS period), or an init with no URI of its
    /// own (an archived period whose archive keeps no init file).
    fn map(&self, init: InitRef<G>) -> Option<String>;
}

/// What a catch-up playlist covers, which decides its playlist type and
/// whether it is closed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum CatchupKind {
    /// The archive plus the live tail: an open playlist that is never closed.
    Live {
        /// Whether anything can remove the playlist's leading segments (a
        /// window, or archive retention). `EXT-X-PLAYLIST-TYPE` is then left
        /// off, which RFC 8216 §6.2.2 requires of a playlist that removes
        /// segments; otherwise it is `EVENT`.
        removes_leading: bool,
        /// The Discontinuity Sequence Number of the playlist's first segment
        /// (RFC 8216bis §6.2.2): how many discontinuities the segments removed
        /// ahead of it carried: [`ArchiveScan::leading_discontinuities`] plus
        /// [`Windowed::dropped_discontinuities`]. Written as
        /// `#EXT-X-DISCONTINUITY-SEQUENCE` whenever leading segments can be
        /// removed, even at zero (Apple authoring 8.17).
        discontinuity_sequence: u64,
    },
    /// One archived period.
    Period {
        /// Whether the period takes no more records (see
        /// `FsArchive::period_is_closed`): `VOD` with `#EXT-X-ENDLIST`, else
        /// `EVENT`.
        closed: bool,
    },
}

impl CatchupKind {
    fn playlist_type(self) -> Option<broadcast_hls::PlaylistType> {
        match self {
            Self::Live {
                removes_leading: true,
                ..
            } => None,
            Self::Live { .. } | Self::Period { closed: false } => {
                Some(broadcast_hls::PlaylistType::Event)
            }
            Self::Period { closed: true } => Some(broadcast_hls::PlaylistType::Vod),
        }
    }

    fn endlist(self) -> bool {
        matches!(self, Self::Period { closed: true })
    }

    fn discontinuity_sequence(self) -> u64 {
        match self {
            Self::Live {
                discontinuity_sequence,
                ..
            } => discontinuity_sequence,
            Self::Period { .. } => 0,
        }
    }

    fn always_emits_discontinuity_sequence(self) -> bool {
        matches!(
            self,
            Self::Live {
                removes_leading: true,
                ..
            }
        )
    }
}

/// The minimum `#EXT-X-TARGETDURATION` (RFC 8216bis §4.4.3.1: a positive
/// integer number of seconds), used when the playlist is empty or every
/// duration rounds to zero.
const MIN_TARGET_DURATION_SECS: u32 = 1;

/// The `#EXT-X-MEDIA-SEQUENCE` of an empty playlist (RFC 8216bis §4.4.3.2:
/// the first segment's number is 0 when the tag is absent).
const DEFAULT_MEDIA_SEQUENCE: u64 = 0;

/// Render `segments` (already ordered and windowed) as a Media Playlist.
///
/// This is a standard playlist: every segment is one `#EXTINF` record under
/// the URI [`CatchupUris::segment`] gives, carrying the init run it
/// belongs to as an `#EXT-X-MAP` wherever that run changes, so an archived
/// run is never decoded with a later run's init. The archive's own period
/// playlists are another format ([`parse_period_playlist`]); this is the
/// playlist a catch-up route serves.
///
/// # Errors
///
/// [`broadcast_hls::Error`] when the playlist cannot be rendered (a URI that
/// cannot be an attribute value).
pub fn render_catchup<G: Copy>(
    segments: &[CatchupSegment<G>],
    uris: &impl CatchupUris<G>,
    kind: CatchupKind,
) -> Result<String, broadcast_hls::Error> {
    let max_duration = segments
        .iter()
        .map(|s| s.duration.as_secs_f64())
        .fold(0.0_f64, f64::max);
    let playlist = MediaPlaylist {
        target_duration: target_duration_secs(max_duration),
        msn: broadcast_hls::MediaSequence::new(first_media_sequence(segments.first())),
        segments: hls_segments(segments, uris),
        endlist: kind.endlist(),
        playlist_type: kind.playlist_type(),
        discontinuity_sequence: kind.discontinuity_sequence(),
        always_emit_discontinuity_sequence: kind.always_emits_discontinuity_sequence(),
        ..Default::default()
    };
    playlist.to_m3u8()
}

fn target_duration_secs(max_duration: f64) -> u32 {
    max_duration
        .ceil()
        .clamp(f64::from(MIN_TARGET_DURATION_SECS), f64::from(u32::MAX)) as u32
}

fn first_media_sequence<G>(first: Option<&CatchupSegment<G>>) -> u64 {
    first.map_or(DEFAULT_MEDIA_SEQUENCE, |s| u64::from(s.seq.value()))
}

fn hls_segments<G: Copy>(
    segments: &[CatchupSegment<G>],
    uris: &impl CatchupUris<G>,
) -> Vec<broadcast_hls::MediaSegment> {
    segments
        .iter()
        .map(|s| broadcast_hls::MediaSegment {
            uri: uris.segment(s.seq, s.duration),
            duration: broadcast_hls::DecimalSeconds::from_duration(s.duration),
            discontinuous: s.discontinuous,
            map: s
                .init
                .and_then(|init| uris.map(init))
                .map(|uri| broadcast_hls::MapTag {
                    uri,
                    byte_range: None,
                    extra_attrs: Vec::new(),
                })
                .map(broadcast_hls::SharedMap::new),
            ..Default::default()
        })
        .collect()
}

/// What a streamed catch-up playlist's header needs from every segment, so
/// the header can be written before the segments that follow it.
///
/// Feed it each chunk of the playlist once ([`CatchupSummary::observe`]),
/// then build a [`CatchupWriter`] from it.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct CatchupSummary {
    max_duration: f64,
    first_seq: Option<SegmentSeq>,
    version: u8,
    segments: u64,
}

impl CatchupSummary {
    /// A summary of no segments.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Fold one chunk, in playlist order, into the summary.
    ///
    /// # Errors
    ///
    /// [`broadcast_hls::Error`] for a URI that cannot be an attribute value.
    pub fn observe<G: Copy>(
        &mut self,
        chunk: &[CatchupSegment<G>],
        uris: &impl CatchupUris<G>,
    ) -> Result<(), broadcast_hls::Error> {
        if self.first_seq.is_none() {
            self.first_seq = chunk.first().map(|s| s.seq);
        }
        self.max_duration = chunk
            .iter()
            .map(|s| s.duration.as_secs_f64())
            .fold(self.max_duration, f64::max);
        self.segments = self
            .segments
            .saturating_add(u64::try_from(chunk.len()).unwrap_or(u64::MAX));
        let probe = MediaPlaylist {
            segments: hls_segments(chunk, uris),
            ..Default::default()
        };
        self.version = self.version.max(probe.computed_version().unwrap_or(0));
        Ok(())
    }

    /// Fold the next period into the summary without its segments, as
    /// [`Self::observe`] over all of them does.
    ///
    /// # Errors
    ///
    /// As [`Self::observe`].
    pub fn observe_period<G: Copy>(
        &mut self,
        period: &PeriodSummary,
        uris: &impl CatchupUris<G>,
    ) -> Result<(), broadcast_hls::Error> {
        let segments = self.segments.saturating_add(period.segments());
        let sample = |duration| {
            CatchupSegment::new(period.first, duration).with_init(period.init.map(|span| {
                InitRef::Archived {
                    period: period.period,
                    span,
                }
            }))
        };
        let mut samples = vec![sample(period.longest)];
        samples.extend(period.fractional.map(sample));
        self.observe(&samples, uris)?;
        self.segments = segments;
        Ok(())
    }

    /// How many segments were observed.
    #[must_use]
    pub fn segments(&self) -> u64 {
        self.segments
    }
}

/// Writes a catch-up playlist one chunk at a time, byte for byte what
/// [`render_catchup`] renders over the same segments, holding only the
/// previous chunk's last segment.
#[derive(Debug)]
pub struct CatchupWriter {
    frame: MediaPlaylist,
    previous: Option<broadcast_hls::MediaSegment>,
}

impl CatchupWriter {
    /// A writer for the playlist `summary` describes.
    #[must_use]
    pub fn new(summary: &CatchupSummary, kind: CatchupKind) -> Self {
        Self {
            frame: MediaPlaylist {
                target_duration: target_duration_secs(summary.max_duration),
                msn: broadcast_hls::MediaSequence::new(
                    summary
                        .first_seq
                        .map_or(DEFAULT_MEDIA_SEQUENCE, |seq| u64::from(seq.value())),
                ),
                version: summary.version,
                endlist: kind.endlist(),
                playlist_type: kind.playlist_type(),
                discontinuity_sequence: kind.discontinuity_sequence(),
                always_emit_discontinuity_sequence: kind.always_emits_discontinuity_sequence(),
                ..Default::default()
            },
            previous: None,
        }
    }

    /// The playlist's header, to be written first.
    ///
    /// # Errors
    ///
    /// [`broadcast_hls::Error`] when a header field cannot be rendered.
    pub fn header(&self) -> Result<String, broadcast_hls::Error> {
        self.frame.render_header()
    }

    /// The records of `chunk`, the next segments in playlist order.
    ///
    /// # Errors
    ///
    /// [`broadcast_hls::Error`] for a URI that cannot be an attribute value.
    pub fn chunk<G: Copy>(
        &mut self,
        chunk: &[CatchupSegment<G>],
        uris: &impl CatchupUris<G>,
    ) -> Result<String, broadcast_hls::Error> {
        let skip = usize::from(self.previous.is_some());
        let mut segments: Vec<broadcast_hls::MediaSegment> =
            self.previous.take().into_iter().collect();
        segments.extend(hls_segments(chunk, uris));
        let window = MediaPlaylist {
            segments,
            ..self.frame.clone()
        };
        let mut out = String::new();
        for index in skip..window.segments.len() {
            out.push_str(&window.render_segment(index)?);
        }
        self.previous = window.segments.last().cloned();
        Ok(out)
    }

    /// The playlist's trailer, to be written last.
    ///
    /// # Errors
    ///
    /// [`broadcast_hls::Error`] when a trailer field cannot be rendered.
    pub fn end(&self) -> Result<String, broadcast_hls::Error> {
        self.frame.render_endlist()
    }
}

/// Folds the archive's periods, in period order, and then the live tail into
/// catch-up segments one chunk at a time, deciding exactly what
/// [`merge`] decides over the whole lists: a sequence number an earlier
/// period already claimed is a [`SeqConflict`] and dropped, the live tail
/// keeps only numbers above the archive's highest, and every segment that
/// does not follow its predecessor is discontinuous. It holds a few numbers,
/// never a segment.
///
/// A second fold built with [`CatchupFold::bounded_to`] stops at the highest
/// archived sequence number the first one saw, so an archive that grew
/// between two passes never lists a segment the header did not account for.
#[derive(Debug, Default)]
pub struct CatchupFold {
    from: Option<SegmentSeq>,
    limit: Option<SegmentSeq>,
    high_water: Option<(SegmentSeq, PeriodNum)>,
    previous: Option<SegmentSeq>,
    conflicts: Vec<SeqConflict>,
}

impl CatchupFold {
    /// A fold with no upper bound.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// A fold that ignores archived sequence numbers above `limit`.
    #[must_use]
    pub fn bounded_to(limit: Option<SegmentSeq>) -> Self {
        Self {
            limit,
            ..Self::default()
        }
    }

    /// List no segment numbered below `from`: they are folded, so the first
    /// one listed is marked as [`window`] marks it, and left out.
    #[must_use]
    pub fn starting_at(mut self, from: Option<SegmentSeq>) -> Self {
        self.from = from;
        self
    }

    /// Fold a period that lists nothing.
    pub fn skip(&mut self, period: &PeriodSummary) {
        if self.high_water.is_none_or(|(seq, _)| period.last > seq) {
            self.high_water = Some((period.last, period.period));
            self.previous = Some(period.last);
        }
    }

    /// The highest archived sequence number folded so far.
    #[must_use]
    pub fn archive_max(&self) -> Option<SegmentSeq> {
        self.high_water.map(|(seq, _)| seq)
    }

    /// The sequence numbers dropped because an earlier period held them.
    #[must_use]
    pub fn conflicts(&self) -> &[SeqConflict] {
        &self.conflicts
    }

    /// Fold one period's segments.
    pub fn archived<G>(&mut self, segments: &[ArchivedSegment]) -> Vec<CatchupSegment<G>> {
        let mut out = Vec::with_capacity(segments.len());
        for segment in segments {
            if self.limit.is_some_and(|limit| segment.seq > limit) {
                continue;
            }
            if let Some((seq, kept)) = self.high_water
                && segment.seq <= seq
            {
                self.conflicts
                    .push(SeqConflict::new(segment.seq, kept, segment.period));
                continue;
            }
            self.high_water = Some((segment.seq, segment.period));
            let followed = self.follow(CatchupSegment::from(segment));
            if self.lists(segment.seq) {
                out.push(followed);
            }
        }
        out
    }

    /// Fold the live tail, after every period.
    pub fn live<G: Copy>(&mut self, live: &[LiveSegment<G>]) -> Vec<CatchupSegment<G>> {
        let archive_max = self.archive_max();
        let mut out = Vec::new();
        for segment in live
            .iter()
            .filter(|s| archive_max.is_none_or(|max| s.seq > max))
        {
            let followed = self.follow(CatchupSegment {
                seq: segment.seq,
                duration: segment.duration,
                discontinuous: segment.discontinuous,
                init: Some(InitRef::Live(segment.init)),
            });
            if self.lists(segment.seq) {
                out.push(followed);
            }
        }
        out
    }

    fn lists(&self, seq: SegmentSeq) -> bool {
        self.from.is_none_or(|from| seq >= from)
    }

    fn follow<G>(&mut self, mut segment: CatchupSegment<G>) -> CatchupSegment<G> {
        if self
            .previous
            .is_some_and(|prev| segment.seq != prev.saturating_next())
        {
            segment.discontinuous = true;
        }
        self.previous = Some(segment.seq);
        segment
    }
}

/// Where a catch-up segment's init comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum InitRef<G> {
    /// The init at the head of archive period `N`, at `span` in its media
    /// file.
    Archived {
        /// The period.
        period: PeriodNum,
        /// The init's bytes within the period's media file.
        span: ByteRange,
    },
    /// The live origin's init generation `G`.
    Live(G),
}

/// One still-live segment the host supplies for the merge.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct LiveSegment<G> {
    /// The segment's sequence number.
    pub seq: SegmentSeq,
    /// Its exact duration.
    pub duration: Duration,
    /// Whether a discontinuity precedes it.
    pub discontinuous: bool,
    /// The live init generation that decodes it.
    pub init: G,
}

impl<G> LiveSegment<G> {
    /// A live tail segment with a continuous timeline.
    #[must_use]
    pub fn new(seq: SegmentSeq, duration: Duration, init: G) -> Self {
        Self {
            seq,
            duration,
            discontinuous: false,
            init,
        }
    }

    /// A live tail segment the Trunk numbers `trunk_seq`, listed under its
    /// archive sequence number ([`crate::writer::archive_seq`] with
    /// `seq_offset`, the number the recorder writes it under). `None` when
    /// that number does not fit the archive's `u32` range: the recorder
    /// refuses such a segment too, so it has no archive number to list.
    #[must_use]
    pub fn from_trunk(
        seq_offset: u64,
        trunk_seq: SegmentSeq,
        duration: Duration,
        init: G,
    ) -> Option<Self> {
        let seq = crate::writer::archive_seq(trunk_seq, seq_offset).ok()?;
        Some(Self::new(seq, duration, init))
    }

    /// Set whether a discontinuity precedes the segment.
    #[must_use]
    pub fn with_discontinuous(mut self, discontinuous: bool) -> Self {
        self.discontinuous = discontinuous;
        self
    }
}

/// The result of reading an archive directory.
#[derive(Debug, Default)]
#[non_exhaustive]
pub struct ArchiveScan {
    /// Every readable segment, ascending by sequence number.
    pub segments: Vec<ArchivedSegment>,
    /// Periods that could not be read, with the reason.
    pub unreadable: Vec<(PeriodNum, PlaylistError)>,
    /// Sequence numbers more than one period claimed. Only the earliest
    /// period's record is in `segments`; each later claim is reported here.
    pub conflicts: Vec<SeqConflict>,
    /// How many segments flagged discontinuous came before the first read
    /// period's own, in periods this scan did not read or that were evicted
    /// (the first read period's marker count): the base of the Discontinuity
    /// Sequence Number of a playlist built from `segments`.
    pub leading_discontinuities: u64,
    /// Periods whose marker carries no count (a version 1 archive) and whose
    /// base was rebuilt from the older periods instead.
    pub rebuilt_bases: Vec<PeriodNum>,
}

/// One sequence number claimed by two periods (a store that reported a
/// playlist creation failed after it had landed). The earlier period's
/// record is kept; the later one is dropped from the scan.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct SeqConflict {
    /// The archive sequence number.
    pub seq: SegmentSeq,
    /// The period whose record was kept.
    pub kept: PeriodNum,
    /// The period whose record was dropped.
    pub dropped: PeriodNum,
}

impl SeqConflict {
    /// A conflict over `seq` between the `kept` and `dropped` periods.
    #[must_use]
    pub fn new(seq: SegmentSeq, kept: PeriodNum, dropped: PeriodNum) -> Self {
        Self { seq, kept, dropped }
    }
}

fn endlist_line() -> Result<String, broadcast_hls::Error> {
    let rendered = MediaPlaylist {
        endlist: true,
        ..MediaPlaylist::default()
    }
    .render_endlist()?;
    Ok(rendered.trim_end_matches('\n').to_owned())
}

fn endlist_violation(text: &str, endlist: &str) -> Option<PlaylistError> {
    let mut ended = false;
    for line in text.lines() {
        if line == endlist {
            if ended {
                return Some(PlaylistError::DuplicateEndlist);
            }
            ended = true;
        } else if ended && !line.trim().is_empty() && !line.starts_with('#') {
            return Some(PlaylistError::RecordAfterEndlist);
        }
    }
    None
}

/// Convert `ticks` at `timescale` to whole nanoseconds.
fn ticks_to_nanos(ticks: u64, timescale: u64) -> Option<u64> {
    let from = Timescale::new(u32::try_from(timescale).ok()?)?;
    let nanos = rescale(
        i128::from(ticks),
        from,
        Timescale::NANOS,
        Rounding::TowardZero,
    );
    u64::try_from(nanos).ok()
}

/// Check that `span` is backed by a file of `file_len` bytes.
///
/// # Errors
///
/// [`ReadError::EmptyRange`] for a range covering no bytes;
/// [`ReadError::EmptyRange`] for a range covering no bytes;
/// [`ReadError::RangeBeyondFile`] when the range's end overflows or lies past
/// the file.
pub fn checked_range(span: ByteRange, file_len: u64) -> Result<ByteRange, ReadError> {
    if span.is_empty() {
        return Err(ReadError::EmptyRange { span });
    }
    if span.end().is_none_or(|end| end > file_len) {
        return Err(ReadError::RangeBeyondFile { span, file_len });
    }
    Ok(span)
}

/// Parse and validate one period's playlist.
///
/// # Errors
///
/// [`PlaylistError`] naming the first invariant the file breaks. Any error
/// makes this one period unreadable, never another period.
pub fn parse_period_playlist(
    period: PeriodNum,
    container: ArchiveContainer,
    bytes: &[u8],
    limits: &broadcast_hls::limits::Limits,
) -> Result<PeriodPlaylist, PlaylistError> {
    let mut end = bytes.len();
    while end > 0 && bytes[end - 1] == 0 {
        end -= 1;
    }
    let trimmed_nuls = bytes.len() - end;
    let body = &bytes[..end];
    let (complete, torn_line) = match body.iter().rposition(|&b| b == b'\n') {
        Some(last) => {
            let cut = last + 1;
            (&body[..cut], body.len() - cut)
        }
        None => (&body[..0], body.len()),
    };
    let torn_bytes = trimmed_nuls + torn_line;
    let text = std::str::from_utf8(complete).map_err(|_| PlaylistError::NotAnArchive)?;
    if let Some(violation) = endlist_violation(text, &endlist_line()?) {
        return Err(violation);
    }
    let options = ParseOptions::default()
        .with_segment_scoped_tag(broadcast_hls::CustomTagName::new(format::TIMING_TAG_NAME)?);
    let playlist = MediaPlaylist::parse_with_options(text, limits, &options)?;

    let marker = playlist
        .extra_tags
        .iter()
        .find_map(|line| format::parse_marker(line))
        .ok_or(PlaylistError::NotAnArchive)?;
    if !(format::OLDEST_READABLE_FORMAT_VERSION..=format::ARCHIVE_FORMAT_VERSION)
        .contains(&marker.version)
    {
        return Err(PlaylistError::UnsupportedVersion {
            found: marker.version,
        });
    }
    if marker.container != container {
        return Err(PlaylistError::ContainerMismatch);
    }
    if marker.period != period.value() {
        return Err(PlaylistError::PeriodMismatch {
            tag: marker.period,
            file: period.value(),
        });
    }

    let mut torn_records = usize::from(playlist.open_segment.is_some());
    if playlist
        .diagnostics
        .iter()
        .any(|d| d.kind == ParseDiagnosticKind::DanglingSegmentTags)
    {
        torn_records = 1;
    }
    let keys = playlist.segment_keys()?;
    if let Some(index) = keys.iter().position(Option::is_some) {
        return Err(PlaylistError::Unsupported {
            index,
            tag: UnsupportedTag::Key,
        });
    }

    let media_name = crate::layout::media_file_name(period, container);
    let mut segments = Vec::with_capacity(playlist.segments.len());
    let mut programmes = Vec::new();
    let mut previous_end = None;
    let mut previous_timing: Option<(Instant, Duration)> = None;
    let mut untimed_segments = 0usize;
    for (index, segment) in playlist.segments.iter().enumerate() {
        let position = playlist
            .msn
            .value()
            .checked_add(u64::try_from(index).unwrap_or(u64::MAX))
            .ok_or(PlaylistError::SequenceMismatch { index })?;
        let seq = u32::try_from(position).map_err(|_| PlaylistError::SequenceMismatch { index })?;
        if segment.uri != media_name {
            return Err(PlaylistError::ForeignUri { index });
        }
        if segment.gap {
            return Err(PlaylistError::Unsupported {
                index,
                tag: UnsupportedTag::Gap,
            });
        }
        if !segment.parts.is_empty() {
            return Err(PlaylistError::Unsupported {
                index,
                tag: UnsupportedTag::Parts,
            });
        }
        let byte_range = segment
            .byte_range
            .as_ref()
            .and_then(|range| span(range.offset?, range.length))
            .ok_or(PlaylistError::MissingOffset { index })?;
        if let Some(end) = previous_end
            && byte_range.offset() < end
        {
            return Err(PlaylistError::Overlap { index });
        }
        previous_end = Some(byte_range.offset().saturating_add(byte_range.len()));

        let timing_tags = segment
            .pre_tags
            .iter()
            .filter(|tag| format::is_timing_tag(tag))
            .count();
        if timing_tags > 1 {
            return Err(PlaylistError::DuplicateTiming { index });
        }
        let (start, duration, timed) = if timing_tags == 0 {
            let duration = Duration::try_from_secs_f64(segment.duration.get())
                .map_err(|_| PlaylistError::MalformedTiming { index })?;
            let start = previous_timing.map_or(Instant::ZERO, |(start, duration)| {
                start.saturating_add(duration)
            });
            (start, duration, false)
        } else {
            let timing = segment
                .pre_tags
                .iter()
                .find_map(|tag| format::parse_timing(tag))
                .ok_or(PlaylistError::MalformedTiming { index })?;
            if timing.seq != position {
                return Err(PlaylistError::SequenceMismatch { index });
            }
            let nanos = ticks_to_nanos(timing.dts, timing.timescale)
                .ok_or(PlaylistError::MalformedTiming { index })?;
            let duration = ticks_to_nanos(timing.dur, timing.timescale)
                .map(Duration::from_nanos)
                .ok_or(PlaylistError::MalformedTiming { index })?;
            (Instant::from_nanos(nanos), duration, true)
        };
        previous_timing = Some((start, duration));
        untimed_segments += usize::from(!timed);
        let init = if container == ArchiveContainer::Fmp4 {
            let map = segment
                .map
                .as_ref()
                .ok_or(PlaylistError::MissingMap { index })?;
            let range = map
                .byte_range
                .as_ref()
                .ok_or(PlaylistError::MissingMap { index })?;
            let offset = range.offset.ok_or(PlaylistError::MissingMap { index })?;
            Some(span(offset, range.length).ok_or(PlaylistError::MissingMap { index })?)
        } else {
            None
        };
        for tag in &segment.pre_tags {
            if let Some(programme) = format::parse_programme(tag) {
                programmes.push(ArchivedProgramme {
                    period,
                    first_seq: SegmentSeq::new(seq),
                    service_id: programme.service_id,
                    event_id: programme.event_id,
                    title: programme.title,
                    scheduled_start: programme.scheduled_start,
                    planned: programme.planned,
                });
            }
        }
        segments.push(ArchivedSegment {
            seq: SegmentSeq::new(seq),
            start,
            duration,
            discontinuous: segment.discontinuous,
            period,
            span: byte_range,
            init,
            wall: segment.program_date_time.map(|pdt| pdt.timestamp()),
            timed,
        });
    }
    Ok(PeriodPlaylist {
        segments,
        programmes,
        closed: playlist.endlist,
        torn_bytes,
        torn_records,
        untimed_segments,
        discontinuities_before: marker.discontinuities_before,
    })
}

/// Merge the archive with the live Trunk's still-unarchived closed tail into
/// one ascending sequence. `live` is filtered to sequence numbers strictly
/// greater than the archive's highest, so a segment the live window still
/// holds and the archive already wrote never appears twice. Every segment
/// whose sequence number does not follow its predecessor's (lost ring
/// entries, an evicted period, the archive-to-live boundary) is marked
/// discontinuous.
pub fn merge<G: Copy>(
    archived: &[ArchivedSegment],
    live: &[LiveSegment<G>],
) -> Vec<CatchupSegment<G>> {
    let mut fold = CatchupFold::new();
    let mut combined = fold.archived(archived);
    combined.extend(fold.live(live));
    combined
}

/// A [`window`] of a segment sequence.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Windowed<G> {
    /// The segments inside the window, ascending.
    pub segments: Vec<CatchupSegment<G>>,
    /// How many of the segments the window cut off carried a discontinuity:
    /// the value for [`CatchupKind::Live`]'s `discontinuity_sequence`, counted
    /// over the segments handed to [`window`].
    pub dropped_discontinuities: u64,
}

/// Restrict an ascending sequence to the trailing window of `window` before
/// the last segment's start, measured by walking back over the segments'
/// durations (a segment's own start restarts after every reconnect, so it
/// cannot anchor the window). `None` or a zero window returns everything.
pub fn window<G: Copy>(segments: &[CatchupSegment<G>], window: Option<Duration>) -> Windowed<G> {
    let Some(window) = window.filter(|w| !w.is_zero()) else {
        return Windowed {
            segments: segments.to_vec(),
            dropped_discontinuities: 0,
        };
    };
    let Some((_edge, earlier)) = segments.split_last() else {
        return Windowed {
            segments: Vec::new(),
            dropped_discontinuities: 0,
        };
    };
    let mut keep_from = segments.len() - 1;
    let mut distance = Duration::ZERO;
    for (index, segment) in earlier.iter().enumerate().rev() {
        distance = distance.saturating_add(segment.duration);
        if distance > window {
            break;
        }
        keep_from = index;
    }
    let dropped = segments[..keep_from]
        .iter()
        .filter(|s| s.discontinuous)
        .count();
    Windowed {
        segments: segments[keep_from..].to_vec(),
        dropped_discontinuities: u64::try_from(dropped).unwrap_or(u64::MAX),
    }
}

#[cfg(test)]
mod stream_tests {
    use super::*;

    const PERIODS: u32 = 400;
    const PER_PERIOD: u32 = 25;

    struct Uris;

    impl CatchupUris<u32> for Uris {
        fn segment(&self, seq: SegmentSeq, _duration: Duration) -> String {
            format!("seg-{seq}.m4s")
        }

        fn map(&self, init: InitRef<u32>) -> Option<String> {
            match init {
                InitRef::Archived { period, .. } => Some(format!("init-p{period}.mp4")),
                InitRef::Live(generation) => Some(format!("init-{generation}.mp4")),
            }
        }
    }

    fn period_segments(period: u32) -> Vec<ArchivedSegment> {
        let span = ByteRange::new(0, 1);
        (0..PER_PERIOD)
            .map(|i| {
                let seq = period * PER_PERIOD + i;
                ArchivedSegment {
                    seq: SegmentSeq::new(seq),
                    start: Instant::ZERO,
                    duration: Duration::from_millis(2000 + u64::from(seq % 7) * 100),
                    discontinuous: i == 0 && period.is_multiple_of(5),
                    period: PeriodNum::new(period),
                    span,
                    init: Some(span),
                    wall: None,
                    timed: true,
                }
            })
            .collect()
    }

    fn live() -> Vec<LiveSegment<u32>> {
        let first = PERIODS * PER_PERIOD - 2;
        (0..6)
            .map(|i| LiveSegment::new(SegmentSeq::new(first + i), Duration::from_secs(3), 9))
            .collect()
    }

    fn walk(
        bound: Option<SegmentSeq>,
        live: &[LiveSegment<u32>],
        emit: &mut dyn FnMut(&[CatchupSegment<u32>]),
    ) -> (Option<SegmentSeq>, usize) {
        let mut fold = CatchupFold::bounded_to(bound);
        let mut peak = 0usize;
        for period in 0..PERIODS {
            let chunk = fold.archived::<u32>(&period_segments(period));
            peak = peak.max(chunk.len());
            emit(&chunk);
        }
        let tail = fold.live(live);
        peak = peak.max(tail.len());
        emit(&tail);
        (fold.archive_max(), peak)
    }

    #[test]
    fn the_streamed_playlist_is_the_whole_playlist_and_holds_one_period() {
        let kind = CatchupKind::Live {
            removes_leading: false,
            discontinuity_sequence: 0,
        };
        let live = live();
        let all: Vec<ArchivedSegment> = (0..PERIODS).flat_map(period_segments).collect();
        let whole = render_catchup(&merge(&all, &live), &Uris, kind).expect("whole");

        let mut summary = CatchupSummary::new();
        let (max, _) = walk(None, &live, &mut |chunk| {
            summary.observe(chunk, &Uris).expect("observe");
        });
        let mut writer = CatchupWriter::new(&summary, kind);
        let mut streamed = writer.header().expect("header");
        let (_, peak) = walk(max, &live, &mut |chunk| {
            streamed.push_str(&writer.chunk(chunk, &Uris).expect("chunk"));
        });
        streamed.push_str(&writer.end().expect("end"));

        assert_eq!(streamed, whole);
        assert_eq!(peak, PER_PERIOD as usize);
        assert_eq!(summary.segments(), u64::from(PERIODS * PER_PERIOD) + 4);
    }

    #[test]
    fn a_period_that_repeats_a_sequence_number_is_a_conflict_not_a_segment() {
        let mut fold = CatchupFold::new();
        let first = fold.archived::<u32>(&period_segments(0));
        let mut again = period_segments(1);
        again[0].seq = SegmentSeq::new(PER_PERIOD - 1);
        let second = fold.archived::<u32>(&again);
        assert_eq!(first.len(), PER_PERIOD as usize);
        assert_eq!(second.len(), PER_PERIOD as usize - 1);
        assert_eq!(fold.conflicts().len(), 1);
    }
}
