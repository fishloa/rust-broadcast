//! Probe a container and select the [`transmux`] demuxer a file playout
//! uses: the container is identified by [`container_probe`] over a bounded
//! prefix ([`probe_prefix`]) and the verdict selects the demuxer
//! ([`select_demuxer`]); a file is never fed to a guessed one. The playout
//! itself is `crate::file_stream::StreamingFileSession`.

use std::path::PathBuf;
use std::time::Duration;

use broadcast_core::timescale::{Rounding, Timescale, rescale_u64};
use container_probe::{Format, IsobmffLayout, Probe};
use thiserror::Error;

/// A failure while reading/probing/demuxing/publishing one file pass.
///
/// Every failure is a **distinct, structured variant** — never one catch-all
/// string — so a caller can match on failure *kind* (the same discipline as
/// a host's own error type, which wraps this one). No variant carries a credential.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum FileReaderError {
    /// The file could not be read from disk (missing, permissions, I/O).
    #[error("failed to read file {path:?}: {source}")]
    #[non_exhaustive]
    Read {
        /// The path that failed to read.
        path: PathBuf,
        /// The underlying I/O error.
        #[source]
        source: std::io::Error,
    },
    /// The probe found two or more container candidates too close to call —
    /// the file is never fed to a guessed demuxer.
    #[error("container ambiguous — candidates: {candidates:?}")]
    #[non_exhaustive]
    AmbiguousProbe {
        /// The tied candidates, best first (from [`Probe::Ambiguous`]).
        candidates: Vec<String>,
    },
    /// The probe could not conclude from the bytes it was given, and asked for
    /// more than the file contains.
    ///
    /// `container-probe` takes a slice with no end-of-file signal, so it
    /// answers `Insufficient` whenever a longer buffer *could* decide — which
    /// for a 0-byte or near-empty file is honest but not actionable. This
    /// reader always probes the WHOLE file, so there are no more bytes to
    /// supply: the file is simply too short to identify.
    #[error(
        "file is too short to identify: {file_bytes} bytes, and the probe needs at least {need_at_least}"
    )]
    #[non_exhaustive]
    FileTooShortToIdentify {
        /// The minimum buffer length the probe asked for.
        need_at_least: usize,
        /// How many bytes the file actually holds.
        file_bytes: usize,
    },
    /// The probe found no known container at all.
    #[error("unknown/unsupported container")]
    UnknownProbe,
    /// The file is ISOBMFF but which layout (fragmented vs progressive) the
    /// probe could not settle — never guessed.
    #[error("ISOBMFF layout undetermined — cannot pick a demuxer without guessing")]
    UndeterminedLayout,
    /// An identified container [`transmux`] cannot demux as a playout source.
    #[error("format {format} is identified but not supported as a playout source")]
    #[non_exhaustive]
    UnsupportedFormat {
        /// The identified container/stream format.
        format: &'static str,
    },
    /// The chosen demuxer failed to demux the file bytes.
    #[error("demux failed: {0}")]
    Demux(#[from] transmux::Error),
    /// The streaming FLV demuxer rejected the fed bytes — a distinct error
    /// from the whole-buffer demuxers' [`Self::Demux`], because a streaming
    /// feed surfaces its container errors through [`transmux::flv::FlvError`]
    /// rather than [`transmux::Error`].
    #[error("flv demux failed: {0}")]
    Flv(#[from] transmux::flv::FlvError),
    /// The configured [`Trunk`](crate::trunk::Trunk) had already given up its [`TrunkWriter`](crate::trunk::TrunkWriter) — a
    /// `Trunk` has exactly one sample/event writer, so a second file reader
    /// over one `Arc<Trunk>` (or a caller that took the writer itself) cannot
    /// publish. Never a panic.
    #[error("the configured trunk's writer is already claimed")]
    WriterUnavailable,
    /// The configured [`Self::Read`] path is not a regular file — a character
    /// device, FIFO, socket, or directory cannot be played as a bounded media
    /// file (and an unbounded read here would grow until the process dies).
    #[error("path {path:?} is not a regular file (kind: {kind})")]
    #[non_exhaustive]
    NotARegularFile {
        /// The path that is not a regular file.
        path: PathBuf,
        /// The file-type label the metadata reported.
        kind: &'static str,
    },
    /// The file was a different container when a looping reader re-probed it
    /// for the next pass — a streaming session drives one demuxer for its
    /// whole run and cannot switch containers mid-run.
    #[error("file {path:?} changed container between passes")]
    #[non_exhaustive]
    FileChangedContainer {
        /// The path whose container changed.
        path: PathBuf,
    },
    /// The file demuxed into zero timed (PTS-carrying) samples — nothing can
    /// be paced, looped, or written, so the source fails rather than spinning
    /// a no-op publish loop forever.
    #[error("file yielded no playable (timed) samples")]
    NoPlayableSamples,
    /// Advancing the per-track loop offset (or applying it to a sample's
    /// PTS/DTS) would overflow `i64` — a file with absurdly large `stts`
    /// deltas cannot be replayed, so the source fails instead of wrapping to
    /// a backwards timestamp.
    #[error("loop offset overflow applying per-track PTS offset")]
    OffsetOverflow,
    /// A sample's presentation time (or the pacing baseline derived from it)
    /// is not representable as a wall-clock [`Duration`] — non-finite,
    /// negative (after the file-start anchor is subtracted), or overflowing a
    /// 64-bit [`std::time::Instant`]. Reachable from a version-1 `tfdt`
    /// `baseMediaDecodeTime` (64-bit) with a small timescale; surfaced as a
    /// structured error rather than a [`Duration::from_secs_f64`] /
    /// `Instant::checked_add` panic.
    #[error("sample pacing time is not representable as a wall-clock duration: {value}")]
    #[non_exhaustive]
    PacingOverflow { value: f64 },
    /// The run was cancelled (its spawned reader was dropped) before it
    /// finished — SP1.4: dropping the owner cancels rather than detaches.
    #[error("file reader cancelled")]
    Cancelled,
    /// The caller fed an input shape the container's demuxer cannot consume:
    /// a sequential chunk to the seekable MP4 stage, or a byte range to a
    /// forward-only TS/FLV demuxer.
    #[error("{container} playout cannot consume a {input} file input")]
    #[non_exhaustive]
    WrongInput {
        /// The container's own label.
        container: &'static str,
        /// The fed input's label.
        input: &'static str,
    },
}

impl FileReaderError {
    /// Builds [`Self::AmbiguousProbe`].
    #[must_use]
    pub fn ambiguous_probe(candidates: Vec<String>) -> Self {
        Self::AmbiguousProbe { candidates }
    }

    /// Builds [`Self::FileChangedContainer`].
    #[must_use]
    pub fn file_changed_container(path: PathBuf) -> Self {
        Self::FileChangedContainer { path }
    }

    /// Builds [`Self::FileTooShortToIdentify`].
    #[must_use]
    pub fn file_too_short_to_identify(need_at_least: usize, file_bytes: usize) -> Self {
        Self::FileTooShortToIdentify {
            need_at_least,
            file_bytes,
        }
    }

    /// Builds [`Self::NotARegularFile`].
    #[must_use]
    pub fn not_aregular_file(path: PathBuf, kind: &'static str) -> Self {
        Self::NotARegularFile { path, kind }
    }

    /// Builds [`Self::PacingOverflow`].
    #[must_use]
    pub fn pacing_overflow(value: f64) -> Self {
        Self::PacingOverflow { value }
    }

    /// Builds [`Self::Read`].
    #[must_use]
    pub fn read(path: PathBuf, source: std::io::Error) -> Self {
        Self::Read { path, source }
    }

    /// Builds [`Self::UnsupportedFormat`].
    #[must_use]
    pub fn unsupported_format(format: &'static str) -> Self {
        Self::UnsupportedFormat { format }
    }
}

/// Where one replayable pass ends and the next begins, so a loop can continue the timeline.
#[derive(Debug, Clone, Copy)]
pub struct PassRange {
    /// The track's file span = last sample's relative ticks (0-based).
    pub span_ticks: i64,
    /// One frame duration in the track's timescale (avoids a zero-length or
    /// whole-file-length loop boundary).
    pub frame_ticks: i64,
    /// The track's file span (`span_ticks / timescale`) — the cross-track
    /// pacing baseline advances by one pass's worth of *wall time* per loop,
    /// exactly as the PTS offsets advance by `span_ticks + frame_ticks` per
    /// track.
    pub span: Duration,
    /// One frame duration (`frame_ticks / timescale`).
    pub frame: Duration,
}

/// The [`transmux`] demuxer the reader selects for a probed container — the
/// observable half of the design-spec selection table, exposed so the
/// format-selection tests can assert the **exact** demuxer (or the exact
/// rejection) without reimplementing the mapping.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DemuxerKind {
    /// MPEG-2 TS → [`transmux::StreamingTsDemux`].
    StreamingTs,
    /// Fragmented ISOBMFF (CMAF/fMP4) → [`Mp4Demux`](transmux::mp4_demux::Mp4Demux),
    /// driven by the streaming file session.
    Fmp4,
    /// Progressive ISOBMFF → [`Mp4Demux`](transmux::mp4_demux::Mp4Demux),
    /// driven by the streaming file session.
    Progressive,
    /// ISOBMFF whose fragmented/progressive layout the bounded probe could
    /// not settle (a large progressive file's `mdat` runs past the prefix) →
    /// [`Mp4Demux`](transmux::mp4_demux::Mp4Demux), which decides the layout
    /// itself while reading.
    Mp4,
    /// Matroska / WebM → [`MatroskaDemux`](transmux::matroska_demux::MatroskaDemux),
    /// driven by the streaming file session.
    Webm,
    /// MPEG-1/2 Program Stream → [`StreamingPsDemux`](transmux::StreamingPsDemux).
    Ps,
    /// FLV → [`transmux::StreamingFlvDemux`].
    StreamingFlv,
}

impl DemuxerKind {
    /// Stable label for this demuxer.
    pub fn name(&self) -> &'static str {
        match self {
            DemuxerKind::StreamingTs => "StreamingTs",
            DemuxerKind::Fmp4 => "Fmp4",
            DemuxerKind::Progressive => "Progressive",
            DemuxerKind::Mp4 => "Mp4",
            DemuxerKind::Webm => "Webm",
            DemuxerKind::Ps => "Ps",
            DemuxerKind::StreamingFlv => "StreamingFlv",
        }
    }
}

broadcast_core::impl_spec_display!(DemuxerKind);

/// Map a probed container to the [`transmux`] demuxer the reader uses, exactly
/// per the design spec's selection table. `format`/`detail` are taken from a
/// [`container_probe::Probe`]; the ISOBMFF layout is read from the probe's own
/// [`container_probe::Detail`] — never re-derived here.
///
/// Returns [`Err`] only for the "identified but unsupported as a playout
/// source" formats. An `Ambiguous`/`Insufficient`/`Unknown` verdict cannot
/// reach here — those are rejected earlier — so each error carries a
/// distinct [`FileReaderError`].
pub fn select_demuxer(
    format: Format,
    detail: container_probe::Detail,
) -> Result<DemuxerKind, FileReaderError> {
    match format {
        Format::MpegTs => Ok(DemuxerKind::StreamingTs),
        // Only ISOBMFF needs the probe's layout detail to pick a demuxer —
        // the fragmented vs progressive shapes demux differently.
        Format::Isobmff => {
            let layout = match detail {
                container_probe::Detail::Isobmff { layout, .. } => layout,
                // The probe always reports `Detail::Isobmff` for a `Format::Isobmff`
                // verdict; a missing detail means we cannot trust the layout —
                // fail rather than guess.
                _ => return Err(FileReaderError::UndeterminedLayout),
            };
            match layout {
                IsobmffLayout::Fragmented => Ok(DemuxerKind::Fmp4),
                IsobmffLayout::Progressive => Ok(DemuxerKind::Progressive),
                // One stage reads both layouts, so an unsettled layout (a
                // progressive `mdat` longer than the probe prefix) needs no
                // guess: `Mp4Demux` finds `moov` and the sample source itself.
                IsobmffLayout::Unknown => Ok(DemuxerKind::Mp4),
                // Any future layout cannot name a demuxer yet — never guess.
                _ => Err(FileReaderError::UndeterminedLayout),
            }
        }
        Format::Matroska | Format::WebM => Ok(DemuxerKind::Webm),
        Format::MpegPs => Ok(DemuxerKind::Ps),
        Format::Flv => Ok(DemuxerKind::StreamingFlv),
        Format::Mxf => Err(FileReaderError::UnsupportedFormat { format: "Mxf" }),
        Format::Wav => Err(FileReaderError::UnsupportedFormat { format: "Wav" }),
        Format::Ogg => Err(FileReaderError::UnsupportedFormat { format: "Ogg" }),
        Format::Asf => Err(FileReaderError::UnsupportedFormat { format: "Asf" }),
        Format::AdtsAac => Err(FileReaderError::UnsupportedFormat { format: "AdtsAac" }),
        Format::Mp3 => Err(FileReaderError::UnsupportedFormat { format: "Mp3" }),
        Format::AnnexB => Err(FileReaderError::UnsupportedFormat { format: "AnnexB" }),
        // The probe only reports the formats it knows; this is a defensive
        // catch-all for a future `Format` with no mapped demuxer.
        other => Err(FileReaderError::UnsupportedFormat {
            format: other.name(),
        }),
    }
}

/// One step of the bounded-prefix probe loop, returned by [`probe_prefix`].
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProbeStep {
    /// Read the file's first `prefix_len` bytes and call again.
    NeedPrefix {
        /// How many leading bytes to hand to the next [`probe_prefix`] call.
        prefix_len: usize,
    },
    /// The container is identified and its playout demuxer selected.
    Identified(DemuxerKind),
}

impl ProbeStep {
    /// Stable label for this probe step.
    pub fn name(&self) -> &'static str {
        match self {
            ProbeStep::NeedPrefix { .. } => "need-prefix",
            ProbeStep::Identified(_) => "identified",
        }
    }
}

broadcast_core::impl_spec_display!(ProbeStep);

/// Identify a file from a bounded leading prefix instead of the whole file.
///
/// `prefix` is the file's first `prefix.len()` bytes and `file_len` its total
/// length. The caller starts from [`container_probe::DEFAULT_BUDGET`] bytes and
/// follows each [`ProbeStep::NeedPrefix`] until the demuxer is identified,
/// `max_prefix` (the caller's cap on how much of a file it reads to identify
/// it) is reached, or the file itself is exhausted.
///
/// # Errors
/// [`FileReaderError::AmbiguousProbe`] for a near-tie, [`FileReaderError::FileTooShortToIdentify`]
/// when `Insufficient` persists at the cap, [`FileReaderError::UnknownProbe`]
/// for any other verdict, and whatever [`select_demuxer`] rejects.
pub fn probe_prefix(
    prefix: &[u8],
    file_len: u64,
    max_prefix: usize,
) -> Result<ProbeStep, FileReaderError> {
    match container_probe::probe_with_budget(prefix, prefix.len()) {
        Probe::Identified { format, detail, .. } => {
            Ok(ProbeStep::Identified(select_demuxer(format, detail)?))
        }
        Probe::Ambiguous { candidates, .. } => Err(FileReaderError::AmbiguousProbe {
            candidates: candidates
                .iter()
                .map(|candidate| candidate.format.name().to_string())
                .collect(),
        }),
        Probe::Insufficient { need_at_least, .. } => {
            let limit = usize::try_from(file_len)
                .unwrap_or(usize::MAX)
                .min(max_prefix);
            if prefix.len() >= limit {
                return Err(FileReaderError::FileTooShortToIdentify {
                    need_at_least,
                    file_bytes: prefix.len(),
                });
            }
            let next = need_at_least.max(prefix.len() + 1).min(limit);
            Ok(ProbeStep::NeedPrefix { prefix_len: next })
        }
        _ => Err(FileReaderError::UnknownProbe),
    }
}

/// Window size for walking consecutive presentation-timestamp pairs.
pub const ADJACENT_PAIR_LEN: usize = 2;

/// Convert a non-negative seconds value into a wall-clock [`Duration`] without
/// panicking — `Duration::from_secs_f64` panics on a non-finite, negative, or
/// overflowing input, and `pts as f64 / timescale` is unbounded for a
/// version-1 `tfdt` 64-bit `baseMediaDecodeTime` with a small timescale.
///
/// Returns [`FileReaderError::PacingOverflow`] rather than allow any of those
/// panics to reach a paced run.
pub fn secs_to_duration(value: f64) -> Result<Duration, FileReaderError> {
    Duration::try_from_secs_f64(value).map_err(|_| FileReaderError::PacingOverflow { value })
}

/// Convert a non-negative media-timescale tick count to a wall-clock
/// [`Duration`] (`ticks / timescale`), rounded to the nearest nanosecond.
pub fn ticks_to_duration(ticks: i64, timescale: Timescale) -> Duration {
    Duration::from_nanos(rescale_u64(
        u64::try_from(ticks).unwrap_or(0),
        timescale,
        Timescale::NANOS,
        Rounding::Nearest,
    ))
}

/// Advance each track's accumulated PTS offset by `span + one frame` so the
/// next pass continues on the same monotonic timeline.
///
/// Returns `Err(OffsetOverflow)` if any track's accumulated offset would
/// exceed `i64::MAX` — a file with absurdly large `stts` deltas fails cleanly
/// rather than wrapping to a negative offset and replaying backwards.
pub fn advance_offsets(offsets: &mut [i64], ranges: &[PassRange]) -> Result<(), FileReaderError> {
    for (o, r) in offsets.iter_mut().zip(ranges) {
        let step = r.span_ticks.checked_add(r.frame_ticks);
        let Some(step) = step else {
            return Err(FileReaderError::OffsetOverflow);
        };
        let Some(next) = o.checked_add(step) else {
            return Err(FileReaderError::OffsetOverflow);
        };
        *o = next;
    }
    Ok(())
}
