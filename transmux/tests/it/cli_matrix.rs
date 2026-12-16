//! The CLI matrix: every input container the `transmux` binary demuxes against
//! every output it writes, on real committed fixtures.
//!
//! Each cell is one of three things, stated in [`ROWS`]:
//!
//! - [`Cell::Ok`]: the run succeeds and the output is READ BACK through the
//!   demuxer of its own container and compared with the input's samples (track
//!   count and codecs, sample count, coded payloads once parameter-set and
//!   access-unit-delimiter NAL units are set aside, sync flags, and timestamps
//!   within the coarsest timescale either side uses).
//! - [`Cell::Refused`]: the run fails with the typed error the cell names, for
//!   the reason the cell states.
//! - [`Cell::Defect`]: a known defect with its issue number. The cell is run
//!   and must still fail, so a fixed defect cannot stay marked.
//!
//! The table is exhaustive over [`Container::ALL`] and [`OutputFormat::ALL`]:
//! `every_container_has_a_row` and `every_output_format_has_a_column` fail when
//! either enum grows without a row or a column here.
//!
//! RTP and RTMP are not inputs of the `transmux` binary (they are network
//! sessions, `rtp-packet` and `rtmp-runtime`); they are out of this matrix and
//! are proved through their session rigs (`rtmp_spoke_equivalence`,
//! `rtmp_ingest_fixture`, `rtp_stream`). RTMP is likewise not an output: a push
//! is a connection to a server, not a file, so it stays `transmux::RtmpMuxStage`
//! and `multimux`'s RTMP push.
//!
//! The second test, `cli_matrix_outside_tools_agree`, has an independent
//! reader (`ffprobe`, plus Apple's `mediastreamvalidator` for the HLS outputs
//! where it is installed) read every successful output and agree with
//! `ffprobe`'s reading of the input. It skips loudly without the tool and
//! hard-fails under `REQUIRE_FFPROBE=1` (or `REQUIRE_EXTERNAL_TOOLS=1`).
#![cfg(feature = "cli")]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;

use broadcast_core::ids::TrackId;
use broadcast_core::stage::{Instant, Stage};
use serde_json::Value;
use test_harness::cli_run::{Output, run_bytes, run_bytes_forward, run_bytes_with};
use test_harness::collect::{self, CollectMode, Collected, CollectedTrack};
use transmux::CodecConfig;
use transmux::UnitLossPolicy;
use transmux::cli::{CliError, Container, Opts, OutputFormat, detect_container};
use transmux::error::Error;
use transmux::flv::FlvError;
use transmux::mux_stage::MuxInput;

#[derive(Clone, Copy)]
struct OutputKind {
    name: &'static str,
    format: OutputFormat,
    low_latency: bool,
}

const fn out(name: &'static str, format: OutputFormat) -> OutputKind {
    OutputKind {
        name,
        format,
        low_latency: false,
    }
}

const OUTPUTS: [OutputKind; 11] = [
    out("cmaf", OutputFormat::Cmaf),
    out("hls", OutputFormat::Hls),
    out("ts-hls", OutputFormat::TsHls),
    out("dash", OutputFormat::Dash),
    OutputKind {
        name: "dash-ll",
        format: OutputFormat::Dash,
        low_latency: true,
    },
    out("ts", OutputFormat::Ts),
    out("progressive", OutputFormat::Progressive),
    out("mkv", OutputFormat::Mkv),
    out("flv", OutputFormat::Flv),
    out("smooth", OutputFormat::Smooth),
    out("ll-hls", OutputFormat::LlHls),
];

#[derive(Clone, Copy)]
enum Refusal {
    Ts(&'static str),
    Mkv(&'static str),
    Flv(&'static str),
    Smooth(&'static str),
}

impl Refusal {
    fn matches(&self, error: &CliError) -> bool {
        match (self, error) {
            (Refusal::Ts(want), CliError::Transmux(Error::UnsupportedTsCodec { codec, .. })) => {
                codec == want
            }
            (Refusal::Mkv(want), CliError::Transmux(Error::UnsupportedMkvCodec { codec, .. })) => {
                codec == want
            }
            (Refusal::Flv(want), CliError::Flv(FlvError::UnsupportedCodec { codec, .. })) => {
                codec == want
            }
            (
                Refusal::Smooth(want),
                CliError::Transmux(Error::UnsupportedSmoothCodec { codec, .. }),
            ) => codec == want,
            _ => false,
        }
    }

    fn describe(&self) -> String {
        match self {
            Refusal::Ts(codec) => format!("{codec} has no MPEG-2 TS carriage"),
            Refusal::Mkv(codec) => format!("{codec} has no Matroska CodecID in this crate"),
            Refusal::Flv(codec) => format!("FLV has no Annex E or E-RTMP carriage for {codec}"),
            Refusal::Smooth(codec) => {
                format!("Smooth Streaming carries H.264, AAC-LC and stpp/wvtt only, not {codec}")
            }
        }
    }
}

#[derive(Clone, Copy)]
enum Cell {
    Ok,
    Refused(Refusal),
    Defect(u32, &'static str),
}

use Cell::Ok as OK;
use broadcast_core::ParseWith;

const fn ts(codec: &'static str) -> Cell {
    Cell::Refused(Refusal::Ts(codec))
}
const fn mkv(codec: &'static str) -> Cell {
    Cell::Refused(Refusal::Mkv(codec))
}
const fn flv(codec: &'static str) -> Cell {
    Cell::Refused(Refusal::Flv(codec))
}
const fn smooth(codec: &'static str) -> Cell {
    Cell::Refused(Refusal::Smooth(codec))
}

struct Row {
    fixture: &'static str,
    container: Container,
    cells: [Cell; OUTPUTS.len()],
}

/// Cells are in [`OUTPUTS`] order: cmaf, hls, ts-hls, dash, dash-ll, ts,
/// progressive, mkv, flv, smooth, ll-hls.
const ROWS: &[Row] = &[
    Row {
        fixture: "ts/h264-aac.ts",
        container: Container::MpegTs,
        cells: [OK, OK, OK, OK, OK, OK, OK, OK, OK, OK, OK],
    },
    Row {
        fixture: "ts/dolby/ac3.ts",
        container: Container::MpegTs,
        cells: [OK, OK, OK, OK, OK, OK, OK, OK, OK, smooth("AC-3"), OK],
    },
    Row {
        fixture: "ts/hevc/main.ts",
        container: Container::MpegTs,
        cells: [OK, OK, OK, OK, OK, OK, OK, OK, OK, smooth("HEVC"), OK],
    },
    Row {
        fixture: "ts/legacy/mpeg2-mp2.ts",
        container: Container::MpegTs,
        cells: [
            OK,
            OK,
            OK,
            OK,
            OK,
            OK,
            OK,
            mkv("MPEG-2 Video"),
            flv("MPEG-2 Video"),
            smooth("MPEG-2 Video"),
            OK,
        ],
    },
    Row {
        fixture: "mp4/cmaf/av-frag.mp4",
        container: Container::Mp4,
        cells: [OK, OK, OK, OK, OK, OK, OK, OK, OK, OK, OK],
    },
    Row {
        fixture: "mp4/progressive/av-prog.mp4",
        container: Container::Mp4,
        cells: [OK, OK, OK, OK, OK, OK, OK, OK, OK, OK, OK],
    },
    Row {
        fixture: "mp4/frag/vp9.frag.mp4",
        container: Container::Mp4,
        cells: [
            OK,
            OK,
            ts("VP9"),
            OK,
            OK,
            ts("VP9"),
            OK,
            OK,
            OK,
            smooth("VP9"),
            OK,
        ],
    },
    Row {
        fixture: "ps/h264-ac3.ps",
        container: Container::MpegPs,
        cells: [OK, OK, OK, OK, OK, OK, OK, OK, OK, smooth("AC-3"), OK],
    },
    Row {
        fixture: "ps/ffmpeg-mpeg2video-mp2.ps",
        container: Container::MpegPs,
        cells: [
            OK,
            OK,
            OK,
            OK,
            OK,
            OK,
            OK,
            mkv("MPEG-2 Video"),
            flv("MPEG-2 Video"),
            smooth("MPEG-2 Video"),
            OK,
        ],
    },
    Row {
        fixture: "mkv/h264-aac.mkv",
        container: Container::WebM,
        cells: [OK, OK, OK, OK, OK, OK, OK, OK, OK, OK, OK],
    },
    Row {
        fixture: "mkv/vp9-opus.webm",
        container: Container::WebM,
        cells: [
            OK,
            OK,
            ts("VP9"),
            OK,
            OK,
            ts("VP9"),
            OK,
            OK,
            OK,
            smooth("VP9"),
            OK,
        ],
    },
    Row {
        fixture: "mp4/av1.mp4",
        container: Container::Mp4,
        cells: [
            OK,
            OK,
            ts("AV1"),
            OK,
            OK,
            ts("AV1"),
            OK,
            OK,
            OK,
            smooth("AV1"),
            OK,
        ],
    },
    Row {
        fixture: "mp4/opus.mp4",
        container: Container::Mp4,
        cells: [
            OK,
            OK,
            ts("Opus"),
            OK,
            OK,
            ts("Opus"),
            OK,
            OK,
            OK,
            smooth("Opus"),
            OK,
        ],
    },
    Row {
        fixture: "mp4/flac.mp4",
        container: Container::Mp4,
        cells: [
            OK,
            OK,
            ts("FLAC"),
            OK,
            OK,
            ts("FLAC"),
            OK,
            mkv("FLAC"),
            OK,
            smooth("FLAC"),
            OK,
        ],
    },
    Row {
        fixture: "mp4/hevc-main.mp4",
        container: Container::Mp4,
        cells: [OK, OK, OK, OK, OK, OK, OK, OK, OK, smooth("HEVC"), OK],
    },
    Row {
        fixture: "flv/av.flv",
        container: Container::Flv,
        cells: [OK, OK, OK, OK, OK, OK, OK, OK, OK, OK, OK],
    },
];

/// Cells whose row says `Ok` but which are known to fail, with the issue.
/// Each must stop verifying before its mark is removed
/// (`cli_matrix_outside_tools_agree` fails on a mark that no longer bites).
const DEFECTS: &[(&str, &str, u32, &str)] = &[];

fn read(fixture: &str) -> Vec<u8> {
    std::fs::read(test_fixtures::path(fixture))
        .unwrap_or_else(|error| panic!("read fixture {fixture}: {error}"))
}

fn opts(kind: OutputKind) -> Opts {
    Opts {
        format: kind.format,
        segment_duration: 1,
        low_latency: kind.low_latency,
        ..Opts::default()
    }
}

#[test]
fn every_container_has_a_row() {
    for container in Container::ALL {
        assert!(
            ROWS.iter().any(|row| row.container == *container),
            "no matrix row for the {container} input"
        );
    }
    for row in ROWS {
        let bytes = read(row.fixture);
        assert_eq!(
            detect_container(&bytes).expect("detect"),
            row.container,
            "{} is declared as {}",
            row.fixture,
            row.container
        );
    }
}

#[test]
fn every_output_format_has_a_column() {
    for format in OutputFormat::ALL {
        assert!(
            OUTPUTS.iter().any(|kind| kind.format == *format),
            "no matrix column for the {format} output"
        );
    }
}

fn is_av(track: &&CollectedTrack) -> bool {
    track.spec.config.is_video() || track.spec.config.is_audio()
}

fn collect_input(container: Container, bytes: &[u8]) -> Collected {
    match container {
        Container::MpegTs => collect::media_from_ts(bytes).expect("demux TS"),
        Container::Mp4 => collect::media_from_mp4(bytes, CollectMode::Seekable).expect("demux MP4"),
        Container::MpegPs => collect::media_from_ps(bytes, 1 << 16).expect("demux PS"),
        Container::WebM => {
            collect::media_from_matroska(bytes, CollectMode::Seekable).expect("demux Matroska")
        }
        Container::Flv => collect::media_from_flv(bytes).expect("demux FLV"),
        other => panic!("{other} is a new input container: give collect_input a reader"),
    }
}

struct Back {
    media: Collected,
    offsets_secs: Vec<f64>,
}

impl Back {
    fn plain(media: Collected) -> Self {
        let offsets_secs = vec![0.0; media.tracks.len()];
        Self {
            media,
            offsets_secs,
        }
    }
}

type Files = [(String, Vec<u8>)];

fn file<'a>(segments: &'a Files, name: &str) -> Result<&'a [u8], String> {
    segments
        .iter()
        .find(|(candidate, _)| candidate == name)
        .map(|(_, bytes)| bytes.as_slice())
        .ok_or_else(|| format!("the output names {name} but did not write it"))
}

fn parse_playlist(text: &str) -> Result<broadcast_hls::MediaPlaylist, String> {
    let playlist = broadcast_hls::MediaPlaylist::parse(text, &test_harness::limits::hls())
        .map_err(|error| format!("the playlist does not parse: {error}"))?;
    if !playlist.endlist || playlist.segments.is_empty() {
        return Err("the playlist has no segments or no ENDLIST".into());
    }
    Ok(playlist)
}

fn playlist_secs(playlist: &broadcast_hls::MediaPlaylist) -> f64 {
    playlist
        .segments
        .iter()
        .map(|segment| segment.duration.get())
        .sum()
}

fn mp4_of(init: &[u8], pieces: &[&[u8]]) -> Result<Collected, String> {
    let mut joined = init.to_vec();
    for piece in pieces {
        joined.extend_from_slice(piece);
    }
    collect::media_from_mp4(&joined, CollectMode::Seekable)
        .map_err(|error| format!("the fragments do not demux: {error}"))
}

fn read_back(kind: OutputKind, output: &Output) -> Result<Back, String> {
    read_back_bounded(kind, output, None)
}

/// [`read_back`] for an input whose damage leaves its anchor with no
/// presentation-ordered boundary inside the part target: the segmenter then
/// cuts at the next one and reports the part as `PART_TARGET_UNFIT`, so a
/// part may last up to `longest_part` (seconds), never more.
fn read_back_bounded(
    kind: OutputKind,
    output: &Output,
    longest_part: Option<f64>,
) -> Result<Back, String> {
    match (kind.format, output) {
        (OutputFormat::Cmaf, Output::Bytes(bytes)) => {
            collect::media_from_mp4(bytes, CollectMode::Seekable)
                .map(Back::plain)
                .map_err(|error| format!("MP4 read-back: {error}"))
        }
        (OutputFormat::Progressive, Output::Bytes(bytes)) => {
            collect::media_from_mp4(bytes, CollectMode::Seekable)
                .map(Back::plain)
                .map_err(|error| format!("MP4 read-back: {error}"))
        }
        (OutputFormat::Ts, Output::Bytes(bytes)) => collect::media_from_ts(bytes)
            .map(Back::plain)
            .map_err(|error| format!("TS read-back: {error}")),
        (OutputFormat::Mkv, Output::Bytes(bytes)) => {
            collect::media_from_matroska(bytes, CollectMode::Seekable)
                .map(Back::plain)
                .map_err(|error| format!("Matroska read-back: {error}"))
        }
        (OutputFormat::Flv, Output::Bytes(bytes)) => collect::media_from_flv(bytes)
            .map(Back::plain)
            .map_err(|error| format!("FLV read-back: {error}")),
        (OutputFormat::Hls, Output::Manifest { text, segments }) => {
            let playlist = parse_playlist(text)?;
            let init = file(segments, "init.mp4")?;
            let pieces = playlist
                .segments
                .iter()
                .map(|segment| file(segments, &segment.uri))
                .collect::<Result<Vec<_>, _>>()?;
            let media = mp4_of(init, &pieces)?;
            check_playlist_span(&media, &playlist)?;
            Ok(Back::plain(media))
        }
        (OutputFormat::TsHls, Output::Manifest { text, segments }) => {
            let playlist = parse_playlist(text)?;
            let mut joined = Vec::new();
            for segment in &playlist.segments {
                joined.extend_from_slice(file(segments, &segment.uri)?);
            }
            let media = collect::media_from_ts(&joined)
                .map_err(|error| format!("TS segment read-back: {error}"))?;
            check_playlist_span(&media, &playlist)?;
            Ok(Back::plain(media))
        }
        (OutputFormat::LlHls, Output::Manifest { text, segments }) => {
            read_back_ll_hls(text, segments, longest_part)
        }
        (OutputFormat::Dash, Output::Manifest { text, segments }) => {
            let mpd =
                broadcast_dash::Mpd::parse_with(text.as_bytes(), &test_harness::limits::dash())
                    .map_err(|error| format!("the MPD does not parse: {error}"))?;
            let streams = dash_streams(segments)?;
            let back = read_back_streams(streams)?;
            check_dash_timeline(&mpd, &back.media)?;
            check_dash_starts(&mpd, &back.media)?;
            check_dash_addresses(&mpd, segments)?;
            Ok(back)
        }
        (OutputFormat::Smooth, Output::Manifest { text, segments }) => {
            read_back_streams(smooth_streams(text, segments)?)
        }
        _ => Err(format!(
            "{} produced an output of the wrong shape",
            kind.name
        )),
    }
}

/// What the MPD states must cover what the files hold, in the MPD's own
/// timeline (the `tfdt` timeline the Representations share; ISO/IEC 23009-1
/// §5.3.1.2: `mediaPresentationDuration` is the duration of the whole
/// presentation): every sample of every track lies inside `[0, stated)`, where
/// a sample occupies its presentation time (decode time plus composition
/// offset) to that plus its duration, so a reordered video track's end is later
/// than its last decode time. The stated duration exceeds the latest end by no
/// more than the millisecond it is rounded to. No outside tool is needed to see
/// a duration that ends before a track does.
fn check_dash_timeline(mpd: &broadcast_dash::Mpd, media: &Collected) -> Result<(), String> {
    const ROUNDING_SECS: f64 = 0.001;
    let stated = mpd
        .media_presentation_duration
        .ok_or("the MPD states no mediaPresentationDuration")?
        .as_secs_f64();
    let mut longest = 0.0f64;
    for track in &media.tracks {
        let span = track
            .samples
            .iter()
            .filter_map(|sample| {
                let timing = sample.timing?;
                let start = timing.pts().into_iter().chain(timing.dts()).max()?;
                Some((start + i64::from(timing.duration().unwrap_or(0))) as f64)
            })
            .fold(0.0, f64::max)
            / f64::from(track.spec.timescale.get());
        if stated + 1e-9 < span {
            return Err(format!(
                "mediaPresentationDuration {stated} s is below the {} track's span {span} s",
                track.spec.config.name()
            ));
        }
        longest = longest.max(span);
    }
    if stated > longest + ROUNDING_SECS {
        return Err(format!(
            "mediaPresentationDuration {stated} s overstates the longest track's span {longest} s"
        ));
    }
    Ok(())
}

/// Each Representation states the media time its first segment starts at as
/// the first `S@t` of its `SegmentTimeline` (ISO/IEC 23009-1:2026 §5.3.9.6,
/// `private/specs-verified/dash/23009-1-2026/05-3-9-6-segment-timeline.md`:
/// `S@t` minus `@presentationTimeOffset` is the MPD start time), which is the
/// decode time its first fragment's `tfdt` holds. A `$Number$` template with a
/// `@duration` places segment 1 at the Period's start, so a Representation that
/// starts later states a timeline instead.
/// `SegmentTemplate@tolerance` when absent, in percent of `@duration`
/// (ISO/IEC 23009-1:2026 Table 19).
const DASH_DEFAULT_TOLERANCE_PERCENT: f32 = 50.0;

fn check_dash_starts(mpd: &broadcast_dash::Mpd, media: &Collected) -> Result<(), String> {
    let mut reps: Vec<&broadcast_dash::Representation> = mpd
        .periods
        .iter()
        .take(1)
        .flat_map(|period| &period.adaptation_sets)
        .flat_map(|set| &set.representations)
        .collect();
    reps.sort_by_key(|rep| rep.id.parse::<u32>().unwrap_or(0));
    if reps.len() != media.tracks.len() {
        return Err(format!(
            "the MPD has {} Representations, the files {} tracks",
            reps.len(),
            media.tracks.len()
        ));
    }
    for (rep, track) in reps.iter().zip(&media.tracks) {
        let template = rep
            .segment
            .template
            .as_ref()
            .ok_or("a Representation has no SegmentTemplate")?;
        let offset = template.multi.base.presentation_time_offset.unwrap_or(0);
        let tfdt = track.start_decode_time;
        let stated = match &template.multi.timeline {
            Some(timeline) => timeline
                .entries
                .first()
                .and_then(|entry| entry.t)
                .unwrap_or(0),
            None => {
                let nominal = template
                    .multi
                    .duration
                    .ok_or("a $Number$ template states no @duration")?;
                let tolerance = template
                    .multi
                    .tolerance
                    .unwrap_or(DASH_DEFAULT_TOLERANCE_PERCENT)
                    .min(DASH_DEFAULT_TOLERANCE_PERCENT);
                if tfdt.abs_diff(offset) as f32 * 100.0 > nominal as f32 * tolerance {
                    return Err(format!(
                        "Representation {} addresses by $Number$ with no timeline but starts at tfdt {tfdt}, beyond @tolerance of its {nominal}-tick segments (presentationTimeOffset {offset})",
                        rep.id
                    ));
                }
                continue;
            }
        };
        if stated != tfdt {
            return Err(format!(
                "Representation {}: the first S@t is {stated} but the first fragment's tfdt is {tfdt}",
                rep.id
            ));
        }
    }
    Ok(())
}

/// Every segment address a reader derives from the MPD alone was written, and
/// every written media segment is one of them. For `$Number$` addressing with
/// `@duration` (ISO/IEC 23009-1:2022 5th edition, 5.3.9.5.3,
/// `private/specs-verified/dash/23009-1/05-3-9-5-segment-information-derivation.md`)
/// the Period's duration (here `Period@duration`, else
/// `MPD@mediaPresentationDuration`) divided by `@duration` and rounded up
/// gives the count nominally derived, numbered from `@startNumber`;
/// `@endNumber` names the last valid number and a larger one is not valid.
fn check_dash_addresses(mpd: &broadcast_dash::Mpd, segments: &Files) -> Result<(), String> {
    const NANOS_PER_SEC: u128 = 1_000_000_000;
    let mut derived_all: Vec<String> = Vec::new();
    for period in &mpd.periods {
        let period_nanos = period
            .duration
            .or(mpd.media_presentation_duration)
            .ok_or("the MPD states no Period duration")?
            .as_nanos();
        for set in &period.adaptation_sets {
            for rep in &set.representations {
                let template = rep
                    .segment
                    .template
                    .as_ref()
                    .ok_or("a Representation has no SegmentTemplate")?;
                let multi = &template.multi;
                if let Some(timeline) = &multi.timeline {
                    let media = template
                        .media
                        .as_deref()
                        .ok_or("a template has no @media")?;
                    let mut number = multi.start_number.unwrap_or(1);
                    let mut time = 0u64;
                    for entry in &timeline.entries {
                        time = entry.t.unwrap_or(time);
                        let duration = entry.d.ok_or("a timeline entry states no @d")?;
                        let repeats = u64::try_from(entry.r.max(0)).map_err(|e| e.to_string())?;
                        for _ in 0..=repeats {
                            derived_all.push(
                                broadcast_dash::template::substitute(
                                    media,
                                    &rep.id,
                                    Some(number),
                                    Some(time),
                                    rep.bandwidth,
                                )
                                .map_err(|e| format!("{media}: {e:?}"))?,
                            );
                            number += 1;
                            time += duration;
                        }
                    }
                    continue;
                }
                let duration = multi.duration.ok_or("a template states no @duration")?;
                let scale = u128::from(
                    multi
                        .base
                        .timescale
                        .ok_or("a template states no @timescale")?
                        .get(),
                );
                let nominal = (period_nanos * scale).div_ceil(u128::from(duration) * NANOS_PER_SEC);
                let first = multi.start_number.unwrap_or(1);
                let nominal_last = first + u64::try_from(nominal).map_err(|e| e.to_string())? - 1;
                let last = multi
                    .end_number
                    .map_or(nominal_last, |end| end.min(nominal_last));
                let media = template
                    .media
                    .as_deref()
                    .ok_or("a template has no @media")?;
                for number in first..=last {
                    derived_all.push(
                        broadcast_dash::template::substitute(
                            media,
                            &rep.id,
                            Some(number),
                            None,
                            rep.bandwidth,
                        )
                        .map_err(|e| format!("{media}: {e:?}"))?,
                    );
                }
            }
        }
    }
    for name in &derived_all {
        if !segments.iter().any(|(written, _)| written == name) {
            return Err(format!(
                "the MPD derives segment {name}, which was not written"
            ));
        }
    }
    for (written, _) in segments {
        let is_media = written.starts_with("chunk-");
        if is_media && !derived_all.contains(written) {
            return Err(format!(
                "the segment {written} was written, but the MPD derives no such address"
            ));
        }
    }
    Ok(())
}

fn track_times(track: &CollectedTrack, offset: f64) -> Vec<f64> {
    let scale = f64::from(track.spec.timescale.get());
    track
        .samples
        .iter()
        .map(|sample| {
            let timing = sample.timing;
            let ticks = timing
                .and_then(|timing| timing.pts().or(timing.dts()))
                .unwrap_or(0);
            ticks as f64 / scale + offset
        })
        .collect()
}

/// The track a playlist states its durations from. RFC 8216bis, Media Segment
/// formats, general rules (`private/specs-verified/hls/ietf/rfc8216bis-media-segment-formats.md`
/// section 1): a segment of several media types states the durations of one
/// type, preferring video over audio over subtitles.
fn preferred_tracks(media: &Collected) -> Vec<&CollectedTrack> {
    let video: Vec<_> = media
        .tracks
        .iter()
        .filter(|track| track.spec.config.is_video())
        .collect();
    if !video.is_empty() {
        return video;
    }
    media
        .tracks
        .iter()
        .filter(|track| track.spec.config.is_audio())
        .collect()
}

fn presentation_secs(track: &CollectedTrack) -> f64 {
    let scale = f64::from(track.spec.timescale.get());
    let ticks: u64 = track
        .samples
        .iter()
        .map(|sample| {
            u64::from(
                sample
                    .timing
                    .and_then(|timing| timing.duration())
                    .unwrap_or(0),
            )
        })
        .sum();
    ticks as f64 / scale
}

fn frame_secs(track: &CollectedTrack) -> f64 {
    let scale = f64::from(track.spec.timescale.get());
    let longest = track
        .samples
        .iter()
        .filter_map(|sample| sample.timing.and_then(|timing| timing.duration()))
        .max()
        .unwrap_or(0);
    f64::from(longest) / scale
}

/// The playlist states, in total, the presentation duration of the preferred
/// media type's samples, within one frame of it: Apple's HLS Authoring
/// Specification item 8.1 asks the `EXTINF` sum of any contiguous group of
/// segments to be within one video frame duration of the content's actual
/// duration (`private/specs-verified/hls/apple/hls-authoring-spec.md`). The
/// span is the sum of sample durations, never first-to-last timestamp: a
/// timeline break (`EXT-X-DISCONTINUITY`) restarts the timestamps and the
/// jump is not content, and the last sample before a break has no successor
/// to state its duration, so each unbroken run is allowed its own frame.
/// Several tracks of the preferred type: the playlist follows the first of
/// them, so it must equal one.
fn check_playlist_span(
    media: &Collected,
    playlist: &broadcast_hls::MediaPlaylist,
) -> Result<(), String> {
    let playlist_secs = playlist_secs(playlist);
    let runs = 1 + playlist
        .segments
        .iter()
        .filter(|segment| segment.discontinuous)
        .count();
    let preferred = preferred_tracks(media);
    if preferred.is_empty() {
        return Ok(());
    }
    let fits = |track: &&CollectedTrack| {
        (presentation_secs(track) - playlist_secs).abs() <= frame_secs(track) * runs as f64
    };
    if preferred.iter().any(fits) {
        return Ok(());
    }
    let spans: Vec<String> = preferred
        .iter()
        .map(|track| format!("{:.3}", presentation_secs(track)))
        .collect();
    Err(format!(
        "the playlist's EXTINF total is {playlist_secs:.3} s but the preferred media type's samples last {} s",
        spans.join(" / ")
    ))
}

/// Each playlist duration is written with three decimals; a segment's parts
/// add up to it within that rounding.
const PART_TILING_TOLERANCE_SECS: f64 = 0.0015;

fn read_back_ll_hls(
    text: &str,
    segments: &Files,
    longest_part: Option<f64>,
) -> Result<Back, String> {
    let playlist = parse_playlist(text)?;
    if playlist.low_latency.is_none() {
        return Err("the playlist carries no EXT-X-PART-INF / SERVER-CONTROL".into());
    }
    let init = file(segments, "init.mp4")?;
    let mut whole = Vec::new();
    let mut parts = Vec::new();
    for segment in &playlist.segments {
        if segment.parts.is_empty() {
            return Err(format!("{} lists no parts", segment.uri));
        }
        let tiled: f64 = segment.parts.iter().map(|part| part.duration.get()).sum();
        if (tiled - segment.duration.get()).abs() > PART_TILING_TOLERANCE_SECS {
            return Err(format!(
                "{}: its parts last {tiled:.3} s but its EXTINF is {:.3} s",
                segment.uri,
                segment.duration.get()
            ));
        }
        let part_target = playlist
            .low_latency
            .as_ref()
            .and_then(|ll| ll.part_target)
            .ok_or("the playlist states no PART-TARGET")?
            .get();
        let ceiling = longest_part.map_or(part_target, |longest| longest.max(part_target));
        if let Some(long) = segment
            .parts
            .iter()
            .find(|part| part.duration.get() > ceiling)
        {
            return Err(format!(
                "{} lasts {} s, over {ceiling} s (PART-TARGET {part_target} s)",
                long.uri,
                long.duration.get()
            ));
        }
        let whole_bytes = file(segments, &segment.uri)?;
        let mut concat = Vec::new();
        for part in &segment.parts {
            let bytes = file(segments, &part.uri)?;
            concat.extend_from_slice(bytes);
            parts.push(bytes);
        }
        if concat != whole_bytes {
            return Err(format!(
                "{} is not the concatenation of its parts",
                segment.uri
            ));
        }
        whole.push(whole_bytes);
    }
    let from_segments = mp4_of(init, &whole)?;
    let from_parts = mp4_of(init, &parts)?;
    let zeros = |media: &Collected| vec![0.0; media.tracks.len()];
    compare(
        &from_parts,
        &zeros(&from_parts),
        &from_segments,
        &zeros(&from_segments),
        "the parts",
        "the whole segments",
    )?;
    check_playlist_span(&from_segments, &playlist)?;
    Ok(Back::plain(from_segments))
}

struct Stream {
    init: Vec<u8>,
    fragments: Vec<Vec<u8>>,
    offset_secs: f64,
}

impl Stream {
    fn joined(&self) -> Vec<u8> {
        let mut bytes = self.init.clone();
        for fragment in &self.fragments {
            bytes.extend_from_slice(fragment);
        }
        bytes
    }
}

fn dash_streams(segments: &Files) -> Result<Vec<Stream>, String> {
    let mut ids: Vec<u32> = segments
        .iter()
        .filter_map(|(name, _)| {
            name.strip_prefix("init-stream")?
                .strip_suffix(".m4s")?
                .parse()
                .ok()
        })
        .collect();
    ids.sort_unstable();
    if ids.is_empty() {
        return Err("the segments name no Representation".into());
    }
    ids.into_iter()
        .map(|id| {
            let mut chunks: Vec<(u32, Vec<u8>)> = segments
                .iter()
                .filter_map(|(name, bytes)| {
                    let n = name
                        .strip_prefix(&format!("chunk-stream{id}-"))?
                        .strip_suffix(".m4s")?
                        .parse()
                        .ok()?;
                    Some((n, bytes.clone()))
                })
                .collect();
            chunks.sort_by_key(|(n, _)| *n);
            Ok(Stream {
                init: file(segments, &format!("init-stream{id}.m4s"))?.to_vec(),
                fragments: chunks.into_iter().map(|(_, bytes)| bytes).collect(),
                offset_secs: 0.0,
            })
        })
        .collect()
}

/// The `track_ID` a fragment's `tfhd` names.
fn fragment_track_id(fragment: &[u8]) -> Option<u32> {
    let at = fragment.windows(4).position(|w| w == b"tfhd")? + 8;
    Some(u32::from_be_bytes(
        fragment.get(at..at + 4)?.try_into().ok()?,
    ))
}

fn smooth_streams(text: &str, segments: &Files) -> Result<Vec<Stream>, String> {
    use broadcast_smooth::{SMOOTH_DEFAULT_TIMESCALE, SMOOTH_TIMESCALE, SmoothManifest};

    let limits = test_harness::limits::smooth_limits();
    let manifest = SmoothManifest::parse(text, limits.clone())
        .map_err(|error| format!("the manifest does not parse: {error}"))?;
    let mut streams = Vec::new();
    for stream in &manifest.streams {
        let quality = stream
            .qualities
            .first()
            .ok_or("a StreamIndex has no QualityLevel")?;
        let name = stream
            .name
            .clone()
            .unwrap_or_else(|| stream.stream_type.name().to_string());
        let chunks = stream
            .enumerate_chunks(limits.max_chunk_run)
            .map_err(|error| format!("{name}: {error}"))?;
        if stream.chunks.map(|advertised| advertised as usize) != Some(chunks.len()) {
            return Err(format!("{name}: Chunks disagrees with the c list"));
        }
        let pattern = broadcast_smooth::FragmentUrlPattern::parse(&stream.url)
            .map_err(|error| format!("{name}: the manifest's Url breaks the grammar: {error}"))?;
        let first = chunks.first().ok_or("a StreamIndex has no chunk")?.0;
        let first_path = stream.resolve_fragment_url(quality, first);
        let first_bytes = file(segments, &first_path)?;
        let id = fragment_track_id(first_bytes)
            .ok_or_else(|| format!("{name}: the first fragment has no tfhd"))?;
        let spec = transmux::track_spec_from_quality_level(
            TrackId::new(id),
            SMOOTH_DEFAULT_TIMESCALE,
            stream.stream_type,
            quality,
        )
        .map_err(|error| format!("{name}: {error}"))?;
        let init =
            transmux::build_init_segment(core::slice::from_ref(&spec), SMOOTH_DEFAULT_TIMESCALE)
                .map_err(|error| format!("{name}: {error}"))?;
        let mut fragments = Vec::new();
        for (start, _) in &chunks {
            let path = stream.resolve_fragment_url(quality, *start);
            if path != pattern.expand(quality, *start) {
                return Err(format!("{name}: the two expansions disagree on {path}"));
            }
            fragments.push(
                file(segments, &path)
                    .map_err(|error| {
                        format!("{name}: the manifest's fragment URL {path} names no file: {error}")
                    })?
                    .to_vec(),
            );
        }
        streams.push(Stream {
            init,
            fragments,
            offset_secs: first as f64 / SMOOTH_TIMESCALE as f64,
        });
    }
    Ok(streams)
}

fn read_back_streams(streams: Vec<Stream>) -> Result<Back, String> {
    let mut tracks = Vec::new();
    let mut offsets = Vec::new();
    let mut movie = None;
    for stream in &streams {
        let pieces: Vec<&[u8]> = stream.fragments.iter().map(Vec::as_slice).collect();
        let media = mp4_of(&stream.init, &pieces)?;
        movie.get_or_insert(media.movie_timescale);
        for track in media.tracks {
            offsets.push(stream.offset_secs);
            tracks.push(track);
        }
    }
    Ok(Back {
        media: Collected::new(tracks, movie.ok_or("no stream")?),
        offsets_secs: offsets,
    })
}

fn base_secs(media: &Collected, offsets: &[f64]) -> f64 {
    media
        .tracks
        .iter()
        .zip(offsets)
        .filter(|(track, _)| is_av(track))
        .flat_map(|(track, offset)| track_times(track, *offset))
        .fold(f64::INFINITY, f64::min)
}

const AVC_NAL_SLICE: u8 = 1;
const AVC_NAL_IDR: u8 = 5;
const AVC_NAL_TYPE_MASK: u8 = 0x1f;
const HEVC_NAL_TYPE_SHIFT: u8 = 1;
const HEVC_NAL_TYPE_MASK: u8 = 0x3f;
const HEVC_FIRST_NON_VCL: u8 = 32;
const NAL_LENGTH_BYTES: usize = 4;

fn nal_kept(config: &CodecConfig, header: u8) -> bool {
    match config {
        CodecConfig::Avc { .. } => {
            matches!(header & AVC_NAL_TYPE_MASK, AVC_NAL_SLICE..=AVC_NAL_IDR)
        }
        CodecConfig::Hevc { .. } => {
            (header >> HEVC_NAL_TYPE_SHIFT) & HEVC_NAL_TYPE_MASK < HEVC_FIRST_NON_VCL
        }
        _ => true,
    }
}

fn slices_only(config: &CodecConfig, data: &[u8]) -> Result<Vec<u8>, String> {
    if !matches!(config, CodecConfig::Avc { .. } | CodecConfig::Hevc { .. }) {
        return Ok(data.to_vec());
    }
    let mut kept = Vec::new();
    let mut rest = data;
    while !rest.is_empty() {
        let (length, tail) = rest
            .split_at_checked(NAL_LENGTH_BYTES)
            .ok_or("a length-prefixed NAL is truncated")?;
        let length = u32::from_be_bytes([length[0], length[1], length[2], length[3]]) as usize;
        let (nal, tail) = tail
            .split_at_checked(length)
            .ok_or("a NAL overruns its sample")?;
        if nal.first().is_some_and(|header| nal_kept(config, *header)) {
            kept.extend_from_slice(&(length as u32).to_be_bytes());
            kept.extend_from_slice(nal);
        }
        rest = tail;
    }
    Ok(kept)
}

fn compare(
    src: &Collected,
    src_offsets: &[f64],
    dst: &Collected,
    dst_offsets: &[f64],
    src_name: &str,
    dst_name: &str,
) -> Result<(), String> {
    let pick = |media: &Collected, offsets: &[f64]| -> Vec<(CollectedTrack, f64)> {
        media
            .tracks
            .iter()
            .zip(offsets)
            .filter(|(track, _)| is_av(track))
            .map(|(track, offset)| (track.clone(), *offset))
            .collect()
    };
    let a = pick(src, src_offsets);
    let b = pick(dst, dst_offsets);
    if a.len() != b.len() {
        return Err(format!(
            "{src_name} has {} audio/video tracks, {dst_name} has {}",
            a.len(),
            b.len()
        ));
    }
    let a_base = base_secs(src, src_offsets);
    let b_base = base_secs(dst, dst_offsets);
    for (index, ((left, left_offset), (right, right_offset))) in a.iter().zip(&b).enumerate() {
        let label = format!("track {index} ({})", left.spec.config.name());
        if left.spec.config.name() != right.spec.config.name() {
            return Err(format!(
                "{label}: {src_name} is {}, {dst_name} is {}",
                left.spec.config.name(),
                right.spec.config.name()
            ));
        }
        if left.samples.len() != right.samples.len() {
            return Err(format!(
                "{label}: {src_name} has {} samples, {dst_name} has {}",
                left.samples.len(),
                right.samples.len()
            ));
        }
        let tolerance =
            2.0 / f64::from(left.spec.timescale.get().min(right.spec.timescale.get())) + 1e-6;
        let left_times = track_times(left, *left_offset);
        let right_times = track_times(right, *right_offset);
        for (n, (l, r)) in left.samples.iter().zip(&right.samples).enumerate() {
            let left_data = slices_only(&left.spec.config, &l.data)?;
            let right_data = slices_only(&right.spec.config, &r.data)?;
            if left_data != right_data {
                return Err(format!(
                    "{label}: sample {n} payload differs ({} bytes vs {} bytes)",
                    left_data.len(),
                    right_data.len()
                ));
            }
            if l.flags.is_sync != r.flags.is_sync {
                return Err(format!(
                    "{label}: sample {n} sync flag is {} in {src_name}, {} in {dst_name}",
                    l.flags.is_sync, r.flags.is_sync
                ));
            }
            let delta = ((left_times[n] - a_base) - (right_times[n] - b_base)).abs();
            if delta > tolerance {
                return Err(format!(
                    "{label}: sample {n} is {:.6} s in {src_name}, {:.6} s in {dst_name} \
                     (tolerance {tolerance:.6})",
                    left_times[n] - a_base,
                    right_times[n] - b_base
                ));
            }
        }
    }
    Ok(())
}

fn verify(row: &Row, kind: OutputKind, input: &[u8], output: &Output) -> Result<(), String> {
    let src = collect_input(row.container, input);
    let back = read_back(kind, output)?;
    let src_offsets = vec![0.0; src.tracks.len()];
    compare(
        &src,
        &src_offsets,
        &back.media,
        &back.offsets_secs,
        "the input",
        "the output",
    )
}

fn expected_cell(row: &Row, kind: OutputKind) -> Cell {
    if let Some((_, _, issue, why)) = DEFECTS
        .iter()
        .find(|(fixture, output, _, _)| *fixture == row.fixture && *output == kind.name)
    {
        return Cell::Defect(*issue, why);
    }
    let index = OUTPUTS
        .iter()
        .position(|candidate| candidate.name == kind.name)
        .expect("kind is one of OUTPUTS");
    row.cells[index]
}

#[test]
fn cli_matrix_roundtrip_every_cell() {
    let mut failures = Vec::new();
    let mut cells = 0;
    for row in ROWS {
        let input = read(row.fixture);
        for kind in OUTPUTS {
            cells += 1;
            let what = format!("{} -> {}", row.fixture, kind.name);
            let result = run_bytes(&input, &opts(kind));
            match (expected_cell(row, kind), result) {
                (Cell::Ok, Ok(output)) => {
                    if let Err(why) = verify(row, kind, &input, &output) {
                        failures.push(format!("{what}: read-back disagrees: {why}"));
                    }
                }
                (Cell::Ok, Err(error)) => failures.push(format!("{what}: refused: {error}")),
                (Cell::Refused(refusal), Err(error)) => {
                    if !refusal.matches(&error) {
                        failures.push(format!(
                            "{what}: expected a refusal ({}), got {error:?}",
                            refusal.describe()
                        ));
                    }
                }
                (Cell::Refused(refusal), Ok(_)) => failures.push(format!(
                    "{what}: succeeded, but the table says it is refused ({})",
                    refusal.describe()
                )),
                (Cell::Defect(..), _) => {}
            }
        }
    }
    assert_eq!(cells, ROWS.len() * OUTPUTS.len());
    assert!(
        failures.is_empty(),
        "{} of {cells} matrix cells failed:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

fn require_tools() -> bool {
    ["REQUIRE_FFPROBE", "REQUIRE_EXTERNAL_TOOLS"]
        .iter()
        .any(|name| std::env::var(name).as_deref() == Ok("1"))
}

fn scratch(name: &str) -> test_fixtures::process::Scratch {
    test_fixtures::process::scratch_dir(&format!("cli-matrix-tmp-{name}"))
}

fn ffprobe(path: &Path) -> Result<Value, String> {
    ffprobe_with(&test_fixtures::process::tool("ffprobe"), path)
}

fn ffprobe_with(program: &std::ffi::OsStr, path: &Path) -> Result<Value, String> {
    let output = Command::new(program)
        .args([
            "-v",
            "error",
            "-allowed_extensions",
            "ALL",
            "-show_format",
            "-show_streams",
            "-show_packets",
            "-of",
            "json",
        ])
        .arg(path)
        .output()
        .map_err(|error| format!("spawn ffprobe: {error}"))?;
    if !output.status.success() {
        return Err(format!(
            "ffprobe rejected {}: {}",
            path.display(),
            String::from_utf8_lossy(&output.stderr)
        ));
    }
    serde_json::from_slice(&output.stdout).map_err(|error| format!("ffprobe JSON: {error}"))
}

#[derive(Debug, PartialEq)]
struct StreamFacts {
    codec: String,
    packets: usize,
    keyframes: usize,
    width: Option<u64>,
    height: Option<u64>,
    span_secs_millis: Option<i64>,
    start_millis: Option<i64>,
    pts_millis: Vec<i64>,
}

const MILLIS_PER_SEC: f64 = 1000.0;

fn codec_alias(name: &str) -> String {
    match name {
        "mp2" => "mp3".to_string(),
        other => other.to_string(),
    }
}

/// The span of the packets' presentation times, or `None` when ffprobe reads
/// a packet without one (a Program Stream stamps only some pictures and
/// ffprobe leaves the rest unstamped, so its span is not the stream's).
fn packet_span_millis(packets: &[&Value]) -> Option<i64> {
    let times: Vec<f64> = packets
        .iter()
        .filter_map(|packet| packet["pts_time"].as_str()?.parse().ok())
        .collect();
    if times.len() != packets.len() {
        return None;
    }
    let first = times.iter().copied().fold(f64::INFINITY, f64::min);
    let last = times.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    Some(((last - first) * MILLIS_PER_SEC) as i64)
}

/// A stream's `start_millis` is its start as a listener meets it: a negative
/// start is the `CodecDelay` an Opus track's first Block precedes time zero by,
/// which a Matroska reader subtracts from the Block timestamp and the decoder
/// then discards (RFC 9559 §11.2: a frame with a negative timestamp is decoded
/// but not played; `private/specs-verified/ietf/specs/rfc9559_matroska.txt`).
/// Some ffprobe versions report that start as -7 ms and others as 0, so it is
/// clamped at zero; the pre-skip itself is compared where it is carried, as the
/// `Skip Samples` / `initial_padding` of each output
/// (`opus_pre_skip_survives_every_output`).
type Facts = BTreeMap<String, Vec<StreamFacts>>;

fn facts(probe: &Value) -> Facts {
    let streams = probe["streams"].as_array().cloned().unwrap_or_default();
    let packets = probe["packets"].as_array().cloned().unwrap_or_default();
    let mut by_type: Facts = BTreeMap::new();
    for stream in &streams {
        let kind = stream["codec_type"].as_str().unwrap_or("").to_string();
        if kind != "video" && kind != "audio" {
            continue;
        }
        let index = stream["index"].as_u64();
        let mine: Vec<&Value> = packets
            .iter()
            .filter(|packet| packet["stream_index"].as_u64() == index)
            .collect();
        by_type.entry(kind).or_default().push(StreamFacts {
            codec: codec_alias(stream["codec_name"].as_str().unwrap_or("")),
            packets: mine.len(),
            keyframes: mine
                .iter()
                .filter(|packet| packet["flags"].as_str().is_some_and(|f| f.starts_with('K')))
                .count(),
            width: stream["width"].as_u64(),
            height: stream["height"].as_u64(),
            span_secs_millis: packet_span_millis(&mine),
            start_millis: stream["start_time"]
                .as_str()
                .and_then(|time| time.parse::<f64>().ok())
                .map(|secs| ((secs * MILLIS_PER_SEC) as i64).max(0)),
            pts_millis: mine
                .iter()
                .filter_map(|packet| packet["pts_time"].as_str()?.parse::<f64>().ok())
                .map(|secs| (secs * MILLIS_PER_SEC).round() as i64)
                .collect(),
        });
    }
    by_type
}

fn write_output(dir: &Path, kind: OutputKind, output: &Output) -> PathBuf {
    match output {
        Output::Bytes(bytes) => {
            let path = dir.join(format!("out.{}", kind.name));
            std::fs::write(&path, bytes).expect("write output");
            path
        }
        Output::Manifest { text, segments } => {
            let name = match kind.format {
                OutputFormat::Dash => "out.mpd",
                OutputFormat::Smooth => "out.ismc",
                _ => "out.m3u8",
            };
            std::fs::write(dir.join(name), text).expect("write manifest");
            for (segment, bytes) in segments {
                let path = dir.join(segment);
                std::fs::create_dir_all(path.parent().expect("a file path has a parent"))
                    .expect("create segment directory");
                std::fs::write(path, bytes).expect("write segment");
            }
            dir.join(name)
        }
        _ => panic!("unexpected output shape"),
    }
}

type Shape = (String, usize, usize, Option<u64>, Option<u64>);

const SPAN_TOLERANCE_MILLIS: i64 = 150;
const START_TOLERANCE_MILLIS: i64 = 5;

/// Each stream's start time relative to the earliest stream's, in milliseconds,
/// in `facts` order (video streams first, then audio): the offset between the
/// tracks of one programme, which a rebase of each track to its own zero loses.
fn relative_starts(facts: &Facts) -> Option<Vec<i64>> {
    let starts: Vec<i64> = facts
        .values()
        .flatten()
        .map(|stream| stream.start_millis)
        .collect::<Option<_>>()?;
    let earliest = starts.iter().copied().min()?;
    Some(starts.iter().map(|start| start - earliest).collect())
}

fn check_starts(what: &str, src: &Facts, dst: &Facts) -> Result<(), String> {
    if let (Some(wanted), Some(found)) = (relative_starts(src), relative_starts(dst)) {
        let offsets = wanted.len() == found.len()
            && wanted
                .iter()
                .zip(&found)
                .all(|(want, got)| (want - got).abs() <= START_TOLERANCE_MILLIS);
        if !offsets {
            return Err(format!(
                "{what}: the streams start {found:?} ms after the earliest to ffprobe, the input's {wanted:?} ms"
            ));
        }
    }
    Ok(())
}

/// What FFmpeg's `dash` demuxer is expected to read of a presentation whose
/// tracks end at different times. It picks the representation whose last
/// delivered packet is earliest, and when that one has no more segments it
/// returns end of stream for the whole presentation. So the earliest-ending
/// track is read in full, and every other track is read in decode order up to
/// and including its first packet at or after that track's last timestamp.
/// FFmpeg's own `dash` muxer output of `mkv/h264-aac.mkv` reads back as 75 video
/// and 130 of 131 audio packets through the same demuxer, so this is the reader's
/// rule and not the output's. `src` is what the Representations hold, read one by
/// one (the timeline the demuxer sees; `streams_agree` proves it equals the
/// input); `dst` is what the demuxer delivers. At least the packets that rule
/// delivers must be there and none may be invented.
fn expect_dash_demuxed(what: &str, src: &Facts, dst: &Facts) -> Result<(), String> {
    let first_end = src
        .values()
        .flatten()
        .filter_map(|stream| stream.pts_millis.iter().copied().max())
        .min();
    for (kind, streams) in src {
        let found = dst.get(kind).map_or(&[][..], Vec::as_slice);
        if found.len() != streams.len() {
            return Err(format!(
                "{what}: ffprobe reads {} {kind} streams of the output, the input has {}",
                found.len(),
                streams.len()
            ));
        }
        for (index, (want, got)) in streams.iter().zip(found).enumerate() {
            let readable = first_end
                .and_then(|end| want.pts_millis.iter().position(|pts| *pts >= end))
                .map_or(want.packets, |position| (position + 1).max(1));
            let same =
                want.codec == got.codec && want.width == got.width && want.height == got.height;
            if !same
                || got.packets > want.packets
                || got.packets < readable
                || got.keyframes > want.keyframes
            {
                return Err(format!(
                    "{what}: ffprobe reads {kind} stream {index} of the output as {} packets ({} keyframes); the Representation holds {} and the demuxer delivers at least {readable}",
                    got.packets, got.keyframes, want.packets
                ));
            }
        }
    }
    check_starts(what, src, dst)
}

fn expect_facts(what: &str, src: &Facts, dst: &Facts) -> Result<(), String> {
    let strip = |facts: &Facts| -> BTreeMap<String, Vec<Shape>> {
        facts
            .iter()
            .map(|(kind, streams)| {
                (
                    kind.clone(),
                    streams
                        .iter()
                        .map(|s| (s.codec.clone(), s.packets, s.keyframes, s.width, s.height))
                        .collect(),
                )
            })
            .collect()
    };
    if strip(src) != strip(dst) {
        return Err(format!(
            "{what}: ffprobe reads the output as {dst:?} but the input as {src:?}"
        ));
    }
    check_starts(what, src, dst)?;
    for (kind, streams) in src {
        for (index, stream) in streams.iter().enumerate() {
            let Some(wanted) = stream.span_secs_millis else {
                continue;
            };
            let Some(other) = dst[kind][index].span_secs_millis else {
                return Err(format!(
                    "{what}: ffprobe reads a {kind} stream {index} packet of the output without a timestamp"
                ));
            };
            if (wanted - other).abs() > SPAN_TOLERANCE_MILLIS {
                return Err(format!(
                    "{what}: {kind} stream {index} spans {other} ms to ffprobe, the input's spans {wanted} ms"
                ));
            }
        }
    }
    Ok(())
}

/// Read each Representation on its own and compare with the input; returns what
/// the Representations hold, as ffprobe reads them.
fn streams_agree(what: &str, dir: &Path, streams: &[Stream], src: &Facts) -> Result<Facts, String> {
    let mut merged: Facts = BTreeMap::new();
    for (index, stream) in streams.iter().enumerate() {
        let path = dir.join(format!("stream-{index}.mp4"));
        std::fs::write(&path, stream.joined()).map_err(|error| error.to_string())?;
        for (kind, mut found) in facts(&ffprobe(&path)?) {
            for stream_facts in &mut found {
                stream_facts.start_millis = stream_facts
                    .start_millis
                    .map(|start| start + (stream.offset_secs * MILLIS_PER_SEC) as i64);
            }
            merged.entry(kind).or_default().extend(found);
        }
    }
    expect_facts(what, src, &merged)?;
    Ok(merged)
}

struct Tools {
    dash_ffprobe: Option<std::ffi::OsString>,
    msv: bool,
}

const MSV_RENDITION_REPORT_COMMENT: &str = "No rendition reports in low-latency playlist";

fn oracle_check(
    what: &str,
    kind: OutputKind,
    source_facts: &Facts,
    output: &Output,
    tools: &Tools,
) -> Result<(), String> {
    let dir = scratch(&what.replace(['/', ' ', '>'], "_"));
    let entry = write_output(&dir, kind, output);
    match (output, kind.format) {
        (Output::Manifest { text, segments }, OutputFormat::Smooth) => {
            streams_agree(what, &dir, &smooth_streams(text, segments)?, source_facts)?;
        }
        (Output::Manifest { segments, .. }, OutputFormat::Dash) => {
            let held = streams_agree(what, &dir, &dash_streams(segments)?, source_facts)?;
            if let Some(dash_ffprobe) = &tools.dash_ffprobe {
                expect_dash_demuxed(what, &held, &facts(&ffprobe_with(dash_ffprobe, &entry)?))?;
            }
        }
        _ => expect_facts(what, source_facts, &facts(&ffprobe(&entry)?))?,
    }
    if tools.msv
        && matches!(
            kind.format,
            OutputFormat::Hls | OutputFormat::TsHls | OutputFormat::LlHls
        )
    {
        let json = test_fixtures::process::msv::MsvRun::new(&dir, "out.m3u8")
            .timeout(std::time::Duration::from_secs(60))
            .deadline(std::time::Duration::from_secs(120))
            .run();
        let errors: Vec<_> = test_fixtures::process::msv::findings(&json)
            .into_iter()
            .filter(|(_, level, comment)| *level <= 1 && comment != MSV_RENDITION_REPORT_COMMENT)
            .collect();
        if !errors.is_empty() {
            return Err(format!("{what}: mediastreamvalidator: {errors:?}"));
        }
    }
    Ok(())
}

#[test]
fn cli_matrix_outside_tools_agree() {
    if !test_fixtures::process::tool_available("ffprobe", "-version") {
        assert!(!require_tools(), "REQUIRE_FFPROBE=1 but ffprobe is missing");
        eprintln!("SKIP cli_matrix_outside_tools_agree: ffprobe is not installed");
        return;
    }
    let tools = Tools {
        dash_ffprobe: test_fixtures::process::require_capability(
            test_fixtures::process::ffprobe_dash(),
            test_fixtures::process::REQUIRE_FFPROBE_DASH,
        ),
        msv: test_fixtures::process::msv::available(),
    };
    if !tools.msv {
        eprintln!(
            "NOTE cli_matrix: mediastreamvalidator is not installed (macOS-only), so the HLS validator check is not run"
        );
    }
    let mut failures = Vec::new();
    let mut checked = 0;
    let inputs = scratch("inputs");
    for row in ROWS {
        let input = read(row.fixture);
        let source_path = inputs.join(row.fixture.replace('/', "_"));
        std::fs::write(&source_path, &input).expect("write input");
        let source_facts = match ffprobe(&source_path) {
            Ok(probe) => facts(&probe),
            Err(why) => {
                failures.push(format!("{}: {why}", row.fixture));
                continue;
            }
        };
        for kind in OUTPUTS {
            let cell = expected_cell(row, kind);
            if matches!(cell, Cell::Refused(_)) {
                continue;
            }
            let what = format!("{} -> {}", row.fixture, kind.name);
            let found = run_bytes(&input, &opts(kind))
                .map_err(|error| format!("{what}: refused: {error}"))
                .and_then(|output| {
                    verify(row, kind, &input, &output)
                        .map_err(|why| format!("{what}: read-back disagrees: {why}"))?;
                    oracle_check(&what, kind, &source_facts, &output, &tools)
                });
            checked += 1;
            match (cell, found) {
                (Cell::Ok, Err(why)) => failures.push(why),
                (Cell::Defect(issue, why), Ok(())) => failures.push(format!(
                    "{what}: marked a known defect (#{issue}: {why}) but every check now passes; \
                     remove the mark"
                )),
                _ => {}
            }
        }
    }
    assert!(checked > 0, "no cell was checked");
    assert!(
        failures.is_empty(),
        "{} of {checked} outside-tool checks disagreed:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

#[test]
fn cli_matrix_stdout_carries_mkv_and_flv_and_refuses_manifests() {
    let input = read("ts/h264-aac.ts");
    let dir = scratch("stdout");
    let source = dir.join("in.ts");
    std::fs::write(&source, &input).expect("write input");
    let binary = env!("CARGO_BIN_EXE_transmux");
    let source_media = collect::media_from_ts(&input).expect("demux the input");
    for (format, magic) in [("mkv", &[0x1A, 0x45, 0xDF, 0xA3][..]), ("flv", b"FLV")] {
        let output = Command::new(binary)
            .arg(&source)
            .args(["-o", "-", "-f", format])
            .output()
            .expect("spawn transmux");
        assert!(
            output.status.success(),
            "{format} to stdout failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(
            output.stdout.starts_with(magic),
            "{format} to stdout opens with its magic"
        );
        let media = if format == "mkv" {
            collect::media_from_matroska(&output.stdout, CollectMode::Seekable)
                .expect("read the stdout Matroska")
        } else {
            collect::media_from_flv(&output.stdout).expect("read the stdout FLV")
        };
        assert_eq!(
            media.tracks.iter().filter(is_av).count(),
            source_media.tracks.iter().filter(is_av).count(),
            "{format} to stdout keeps every track"
        );
    }
    for format in ["smooth", "ll-hls"] {
        let output = Command::new(binary)
            .arg(&source)
            .args(["-o", "-", "-f", format])
            .output()
            .expect("spawn transmux");
        assert!(!output.status.success(), "{format} manifest to stdout");
        assert!(
            String::from_utf8_lossy(&output.stderr).contains("needs a file output path"),
            "{format} names the typed refusal: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

#[test]
fn cli_matrix_formats_are_chosen_by_extension_or_flag() {
    let input = read("ts/h264-aac.ts");
    let dir = scratch("extension");
    let source = dir.join("in.ts");
    std::fs::write(&source, &input).expect("write input");
    let binary = env!("CARGO_BIN_EXE_transmux");
    for (name, magic) in [
        ("out.mkv", &[0x1A, 0x45, 0xDF, 0xA3][..]),
        ("out.flv", b"FLV"),
    ] {
        let path = dir.join(name);
        let status = Command::new(binary)
            .arg(&source)
            .arg("-o")
            .arg(&path)
            .status()
            .expect("spawn transmux");
        assert!(status.success(), "{name} by extension");
        assert!(std::fs::read(&path).expect("output").starts_with(magic));
    }
    let manifest = dir.join("out.ismc");
    let status = Command::new(binary)
        .arg(&source)
        .arg("-o")
        .arg(&manifest)
        .status()
        .expect("spawn transmux");
    assert!(status.success(), "out.ismc by extension");
    assert!(
        std::fs::read_to_string(&manifest)
            .expect("manifest")
            .contains("SmoothStreamingMedia")
    );
    let playlist = dir.join("ll.m3u8");
    let status = Command::new(binary)
        .arg(&source)
        .arg("-o")
        .arg(&playlist)
        .args(["-f", "ll-hls", "--segment-duration", "1"])
        .status()
        .expect("spawn transmux");
    assert!(status.success(), "ll-hls by flag");
    assert!(
        std::fs::read_to_string(&playlist)
            .expect("playlist")
            .contains("#EXT-X-PART:")
    );
}

/// The Opus pre-skip (`CodecDelay` 6.5 ms, 312 samples at 48 kHz, in
/// `fixtures/mkv/vp9-opus.webm`) and its seek pre-roll reach every output that
/// can carry them: the Matroska output states them as `CodecDelay` and
/// `SeekPreRoll` (it wrote neither, so a reader played 312 samples of decoder
/// fill), the MP4 outputs in `dOps`. Read back through our own demuxers.
#[test]
fn opus_pre_skip_survives_every_output() {
    let input = read("mkv/vp9-opus.webm");
    let source = collect::media_from_matroska(&input, CollectMode::Seekable).expect("demux");
    let opus = |media: &Collected| {
        let track = media
            .tracks
            .iter()
            .find(|track| matches!(track.spec.config, CodecConfig::Opus { .. }))
            .expect("an Opus track");
        (
            track.spec.padding.initial(),
            track.spec.pre_roll.map(|p| p.samples()),
        )
    };
    let (want_padding, want_pre_roll) = opus(&source);
    assert!(want_padding > 0, "the fixture carries a pre-skip");
    for kind in OUTPUTS {
        let Ok(output) = run_bytes(&input, &opts(kind)) else {
            continue;
        };
        let back = match (kind.format, &output) {
            (OutputFormat::Mkv, Output::Bytes(bytes)) => {
                collect::media_from_matroska(bytes, CollectMode::Seekable).expect("read back")
            }
            (OutputFormat::Cmaf | OutputFormat::Progressive, Output::Bytes(bytes)) => {
                collect::media_from_mp4(bytes, CollectMode::Seekable).expect("read back")
            }
            _ => continue,
        };
        let (padding, pre_roll) = opus(&back);
        assert_eq!(padding, want_padding, "{}: the pre-skip", kind.name);
        if kind.format == OutputFormat::Mkv {
            assert_eq!(pre_roll, want_pre_roll, "{}: the seek pre-roll", kind.name);
        }
    }
}

/// How far one track of a staggered input starts after the other, in seconds.
const STAGGER_SECS: i64 = 1;

/// Which track of a staggered input starts late.
#[derive(Clone, Copy, Debug)]
enum Late {
    Video,
    Audio,
}

/// `ts/h264-aac.ts` re-muxed as fragmented MP4 with one track's timestamps
/// moved [`STAGGER_SECS`] later, so the other track starts first (audio leading
/// the video is what a TS capture often does).
fn staggered_input(late: Late) -> Vec<u8> {
    let mut media = collect::media_from_ts(&read("ts/h264-aac.ts")).expect("demux TS");
    for track in &mut media.tracks {
        let moves = match late {
            Late::Video => track.spec.config.is_video(),
            Late::Audio => track.spec.config.is_audio(),
        };
        if !moves {
            continue;
        }
        let delta = STAGGER_SECS * i64::from(track.spec.timescale.get());
        for sample in &mut track.samples {
            if let Some(timing) = sample.timing.as_mut() {
                timing.shift(delta);
            }
        }
    }
    collect::cmaf_from_media(&media, std::time::Duration::from_secs(1))
        .expect("segment the staggered media")
        .to_contiguous()
}

fn by_codec(media: &Collected, offsets: &[f64]) -> (Collected, Vec<f64>) {
    let mut paired: Vec<_> = media
        .tracks
        .iter()
        .cloned()
        .zip(offsets.iter().copied())
        .collect();
    paired.sort_by_key(|(track, _)| track.spec.config.name());
    let (tracks, offsets) = paired.into_iter().unzip();
    (Collected::new(tracks, media.movie_timescale), offsets)
}

fn verify_by_codec(kind: OutputKind, input: &[u8], output: &Output) -> Result<(), String> {
    let src = collect_input(Container::Mp4, input);
    let back = read_back(kind, output)?;
    let (src, src_offsets) = by_codec(&src, &vec![0.0; src.tracks.len()]);
    let (dst, dst_offsets) = by_codec(&back.media, &back.offsets_secs);
    compare(
        &src,
        &src_offsets,
        &dst,
        &dst_offsets,
        "the input",
        "the output",
    )
}

fn first_decode_secs(media: &Collected) -> Vec<(String, f64)> {
    media
        .tracks
        .iter()
        .filter(is_av)
        .filter_map(|track| {
            let dts = track.samples.first()?.timing?.dts()?;
            Some((
                track.spec.config.name().to_string(),
                dts as f64 / f64::from(track.spec.timescale.get()),
            ))
        })
        .collect()
}

#[test]
fn cli_matrix_staggered_starts_every_output_seekable_and_forward() {
    let mut failures = Vec::new();
    for late in [Late::Video, Late::Audio] {
        let input = staggered_input(late);
        let source = collect_input(Container::Mp4, &input);
        let starts = first_decode_secs(&source);
        let spread = starts.iter().map(|(_, s)| *s).fold(f64::MIN, f64::max)
            - starts.iter().map(|(_, s)| *s).fold(f64::MAX, f64::min);
        assert!(
            (spread - STAGGER_SECS as f64).abs() < 0.1,
            "{late:?}: the input staggers its tracks: {starts:?}"
        );
        for kind in OUTPUTS {
            let what = format!("staggered ({late:?}) -> {}", kind.name);
            let seekable = match run_bytes(&input, &opts(kind)) {
                Ok(output) => output,
                Err(error) => {
                    failures.push(format!("{what}: refused: {error}"));
                    continue;
                }
            };
            let judge = |what: &str, outcome: Result<(), String>, failures: &mut Vec<String>| {
                if let Err(why) = outcome {
                    failures.push(format!("{what}: read-back disagrees: {why}"));
                }
            };
            judge(
                &what,
                verify_by_codec(kind, &input, &seekable),
                &mut failures,
            );
            if kind.format == OutputFormat::Progressive {
                continue;
            }
            let forward = match run_bytes_forward(&input, &opts(kind)) {
                Ok(output) => output,
                Err(error) => {
                    failures.push(format!("{what} (forward): refused: {error}"));
                    continue;
                }
            };
            judge(
                &format!("{what} (forward)"),
                verify_by_codec(kind, &input, &forward),
                &mut failures,
            );
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// The sample bytes the forward CLI buffers before it starts the output
/// without waiting for every track's first sample (`FLV_TRACK_SETTLE_BYTES`).
const SETTLE_BUDGET_BYTES: usize = 1 << 20;

/// `ts/h264-aac.ts` with its video repeated until it holds more than the
/// forward CLI's settle budget before the audio's first sample: the audio
/// starts at two thirds of the video's span, a track that is silent while the
/// video fills the budget (a second language that comes on air late).
fn audio_after_the_budget_input() -> Vec<u8> {
    let mut media = collect::media_from_ts(&read("ts/h264-aac.ts")).expect("demux TS");
    let video = media
        .tracks
        .iter_mut()
        .find(|track| track.spec.config.is_video())
        .expect("a video track");
    let one_copy: Vec<_> = video.samples.clone();
    let copy_bytes: usize = one_copy.iter().map(|sample| sample.data.len()).sum();
    let first = one_copy[0].timing.and_then(|t| t.dts()).expect("a dts");
    let last = one_copy.last().expect("samples");
    let covered = last.timing.and_then(|t| t.dts()).expect("a dts") - first;
    let span = covered + covered / (one_copy.len() as i64 - 1);
    let copies = (3 * SETTLE_BUDGET_BYTES).div_ceil(copy_bytes);
    for copy in 1..copies {
        for sample in &one_copy {
            let mut sample = sample.clone();
            if let Some(timing) = sample.timing.as_mut() {
                timing.shift(span * copy as i64);
            }
            video.samples.push(sample);
        }
    }
    let video_scale = i64::from(video.spec.timescale.get());
    let late_secs = (span * copies as i64 * 2 / 3) as f64 / video_scale as f64;
    let audio = media
        .tracks
        .iter_mut()
        .find(|track| track.spec.config.is_audio())
        .expect("an audio track");
    let delta = (late_secs * f64::from(audio.spec.timescale.get())) as i64;
    for sample in &mut audio.samples {
        if let Some(timing) = sample.timing.as_mut() {
            timing.shift(delta);
        }
    }
    collect::cmaf_from_media(&media, std::time::Duration::from_secs(1))
        .expect("segment the late-audio media")
        .to_contiguous()
}

/// The forward CLI starts its output once the settle budget is spent even if a
/// track has not produced a sample; that track's first sample, arriving later,
/// is placed at its real offset from the origin, as the seekable read places
/// it.
#[test]
fn a_track_first_heard_after_the_settle_budget_keeps_its_offset() {
    let input = audio_after_the_budget_input();
    let source = collect_input(Container::Mp4, &input);
    let starts = first_decode_secs(&source);
    let spread = starts.iter().map(|(_, s)| *s).fold(f64::MIN, f64::max)
        - starts.iter().map(|(_, s)| *s).fold(f64::MAX, f64::min);
    assert!(spread > 1.0, "the input staggers its tracks: {starts:?}");
    let mut failures = Vec::new();
    for kind in OUTPUTS
        .iter()
        .filter(|kind| kind.format != OutputFormat::Progressive)
    {
        let what = format!("late audio -> {}", kind.name);
        for (how, run) in [
            ("seekable", run_bytes(&input, &opts(*kind))),
            ("forward", run_bytes_forward(&input, &opts(*kind))),
        ] {
            match run {
                Ok(output) => {
                    if let Err(why) = verify_by_codec(*kind, &input, &output) {
                        failures.push(format!("{what} ({how}): read-back disagrees: {why}"));
                    }
                }
                Err(error) => failures.push(format!("{what} ({how}): refused: {error}")),
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

fn decode_times_secs(track: &CollectedTrack) -> Vec<f64> {
    let scale = f64::from(track.spec.timescale.get());
    track
        .samples
        .iter()
        .filter_map(|sample| Some(sample.timing?.dts()? as f64 / scale))
        .collect()
}

/// Reading an input front to back (standard input) gives the output the
/// seekable read gives: the same tracks, payloads and relative times, and the
/// same first decode time per track.
#[test]
fn cli_matrix_forward_agrees_with_seekable() {
    let mut failures = Vec::new();
    for row in ROWS {
        let input = read(row.fixture);
        for kind in OUTPUTS {
            if kind.format == OutputFormat::Progressive
                || !matches!(expected_cell(row, kind), Cell::Ok)
            {
                continue;
            }
            let what = format!("{} -> {}", row.fixture, kind.name);
            let seekable = run_bytes(&input, &opts(kind)).expect("the table says it is Ok");
            let forward = match run_bytes_forward(&input, &opts(kind)) {
                Ok(output) => output,
                Err(CliError::Transmux(Error::UnsupportedFeature(why)))
                    if why.contains("moov after mdat") =>
                {
                    continue;
                }
                Err(error) => {
                    failures.push(format!("{what}: the forward read refused: {error}"));
                    continue;
                }
            };
            let (Ok(seek_back), Ok(fwd_back)) =
                (read_back(kind, &seekable), read_back(kind, &forward))
            else {
                failures.push(format!("{what}: an output does not read back"));
                continue;
            };
            let (seek_media, seek_offsets) = by_codec(&seek_back.media, &seek_back.offsets_secs);
            let (fwd_media, fwd_offsets) = by_codec(&fwd_back.media, &fwd_back.offsets_secs);
            if let Err(why) = compare(
                &seek_media,
                &seek_offsets,
                &fwd_media,
                &fwd_offsets,
                "the seekable output",
                "the forward output",
            ) {
                failures.push(format!("{what}: {why}"));
            }
            for (seek, fwd) in seek_media
                .tracks
                .iter()
                .zip(&fwd_media.tracks)
                .filter(|(t, _)| is_av(t))
            {
                let (a, b) = (decode_times_secs(seek), decode_times_secs(fwd));
                let delta =
                    (a.first().copied().unwrap_or(0.0) - b.first().copied().unwrap_or(0.0)).abs();
                if delta > START_TOLERANCE_MILLIS as f64 / MILLIS_PER_SEC {
                    failures.push(format!(
                        "{what}: the {} track starts at {:?} s seekable, {:?} s forward",
                        seek.spec.config.name(),
                        a.first(),
                        b.first()
                    ));
                }
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// A Matroska H.264 input with B-frames read forward derives negative decode
/// times for its first frames; the output starts at zero with decode times that
/// never decrease, as the seekable read gives.
#[test]
fn a_forward_matroska_with_b_frames_has_non_negative_ordered_decode_times() {
    let input = read("mkv/h264-aac.mkv");
    let source = collect_input(Container::WebM, &input);
    let video = source
        .tracks
        .iter()
        .find(|track| track.spec.config.is_video())
        .expect("a video track");
    assert!(
        video.samples.iter().any(|sample| {
            sample
                .timing
                .is_some_and(|timing| timing.pts() != timing.dts())
        }),
        "the fixture reorders its frames"
    );
    for kind in OUTPUTS.iter().filter(|kind| {
        matches!(
            kind.format,
            OutputFormat::Cmaf | OutputFormat::Mkv | OutputFormat::Ts
        )
    }) {
        let output = run_bytes_forward(&input, &opts(*kind)).expect("forward run");
        let back = read_back(*kind, &output).expect("read back");
        for track in back.media.tracks.iter().filter(is_av) {
            let times = decode_times_secs(track);
            assert!(
                times.first().is_some_and(|first| *first >= 0.0),
                "{}: {} starts at {:?}",
                kind.name,
                track.spec.config.name(),
                times.first()
            );
            assert!(
                times.windows(2).all(|pair| pair[0] <= pair[1]),
                "{}: {} decode times are not ordered",
                kind.name,
                track.spec.config.name()
            );
        }
    }
}

fn multi_audio_input() -> Vec<u8> {
    let mut media = collect::media_from_ts(&read("ts/h264-aac.ts")).expect("demux TS");
    let mut second = media
        .tracks
        .iter()
        .find(|track| track.spec.config.is_audio())
        .expect("an audio track")
        .clone();
    second.spec.track_id = TrackId::new(
        media
            .tracks
            .iter()
            .map(|track| track.spec.track_id.value())
            .max()
            .unwrap_or(0)
            + 1,
    );
    media.tracks.push(second);
    collect::cmaf_from_media(&media, std::time::Duration::from_secs(1))
        .expect("segment the media")
        .to_contiguous()
}

/// A capture played twice back to back: the seam is a real backward jump of the
/// timeline, which `StreamingTsDemux` raises as a discontinuity
/// (`cli_discontinuity.rs`).
fn broken_capture() -> Vec<u8> {
    let one = read("ts/h264-aac.ts");
    [one.as_slice(), one.as_slice()].concat()
}

/// Audio/video track count and codecs, and each track's sample count, agree.
fn same_shape(src: &Collected, dst: &Collected) -> Result<(), String> {
    let describe = |media: &Collected| {
        let mut shape: Vec<(&'static str, usize)> = media
            .tracks
            .iter()
            .filter(is_av)
            .map(|track| (track.spec.config.name(), track.samples.len()))
            .collect();
        shape.sort_unstable();
        shape
    };
    let (a, b) = (describe(src), describe(dst));
    if a == b {
        Ok(())
    } else {
        Err(format!("the input holds {a:?}, the output {b:?}"))
    }
}

type MatrixCase<'a> = (
    &'a str,
    Container,
    Vec<u8>,
    UnitLossPolicy,
    &'a [(&'a str, Cell)],
    Option<f64>,
);

/// `ts/m6-discontinuity.ts` delivered with its damaged units: a damaged
/// E-AC-3 unit presents out of order, so no presentation-ordered boundary
/// lies inside the 0.5 s part target and the longest part runs to the next
/// one, 576 ms after its start.
const LOSSY_LONGEST_PART_SECS: f64 = 0.576;

/// Inputs the plain table cannot hold: two audio tracks, timeline breaks, three
/// audio tracks, and a lossy capture with its damaged units delivered. Every
/// output reads back with every audio and video track and every sample, from
/// the seekable read and the forward read alike. FLV carries a further audio
/// track as an Enhanced RTMP multitrack message.
#[test]
fn cli_matrix_multi_audio_and_discontinuity_every_output() {
    let ac3_refusals = [("smooth", smooth("AC-3"))];
    let lossy_refusals = [("smooth", smooth("E-AC-3"))];
    let one = read("ts/lossless-synthetic.ts");
    let cases: [MatrixCase; 5] = [
        (
            "two audio tracks",
            Container::Mp4,
            multi_audio_input(),
            UnitLossPolicy::Drop,
            &[],
            None,
        ),
        (
            "a timeline break",
            Container::MpegTs,
            broken_capture(),
            UnitLossPolicy::Drop,
            &[],
            None,
        ),
        (
            "three audio tracks",
            Container::MpegTs,
            read("ts/lossless-synthetic.ts"),
            UnitLossPolicy::Drop,
            &ac3_refusals,
            None,
        ),
        (
            "a lossy capture with flagged units",
            Container::MpegTs,
            read("ts/m6-discontinuity.ts"),
            UnitLossPolicy::DeliverFlagged,
            &lossy_refusals,
            Some(LOSSY_LONGEST_PART_SECS),
        ),
        (
            "a doubled lossless capture",
            Container::MpegTs,
            [one.as_slice(), one.as_slice()].concat(),
            UnitLossPolicy::Drop,
            &ac3_refusals,
            None,
        ),
    ];
    let mut failures = Vec::new();
    for (name, container, input, policy, refused, longest_part) in &cases {
        let source = match (*container, *policy) {
            (Container::MpegTs, UnitLossPolicy::DeliverFlagged) => {
                collect::media_from_ts_delivering(input).expect("demux TS")
            }
            _ => collect_input(*container, input),
        };
        for kind in OUTPUTS {
            let mut kind_opts = opts(kind);
            kind_opts.damaged_units = *policy;
            let seekable = run_bytes(input, &kind_opts);
            let forward = (kind.format != OutputFormat::Progressive)
                .then(|| run_bytes_forward(input, &kind_opts));
            for (how, result) in [("seekable", Some(seekable)), ("forward", forward)]
                .into_iter()
                .filter_map(|(how, result)| Some((how, result?)))
            {
                let what = format!("{name} -> {} ({how})", kind.name);
                let output = match result {
                    Ok(output) => output,
                    Err(error) => {
                        let documented = refused.iter().any(|(output, cell)| {
                            *output == kind.name
                                && matches!(cell, Cell::Refused(refusal) if refusal.matches(&error))
                        });
                        if !documented {
                            failures.push(format!("{what}: refused: {error}"));
                        }
                        continue;
                    }
                };
                let outcome = read_back_bounded(kind, &output, *longest_part)
                    .and_then(|back| same_shape(&source, &back.media));
                if let Err(why) = outcome {
                    failures.push(format!("{what}: {why}"));
                }
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// An independent reader (`ffprobe`, and a DASH-capable one where the tools
/// have it) agrees with the staggered-start outputs: the same streams, spans
/// and start offsets between the tracks as it reads in the input. Skips loudly
/// without `ffprobe` and fails under `REQUIRE_FFPROBE=1`.
#[test]
fn cli_matrix_staggered_outside_tools_agree() {
    if !test_fixtures::process::tool_available("ffprobe", "-version") {
        assert!(!require_tools(), "REQUIRE_FFPROBE=1 but ffprobe is missing");
        eprintln!("SKIP cli_matrix_staggered_outside_tools_agree: ffprobe is not installed");
        return;
    }
    let tools = Tools {
        dash_ffprobe: test_fixtures::process::require_capability(
            test_fixtures::process::ffprobe_dash(),
            test_fixtures::process::REQUIRE_FFPROBE_DASH,
        ),
        msv: test_fixtures::process::msv::available(),
    };
    let inputs = scratch("staggered-inputs");
    let mut failures = Vec::new();
    for late in [Late::Video, Late::Audio] {
        let input = staggered_input(late);
        let source_path = inputs.join(format!("staggered-{late:?}.mp4"));
        std::fs::write(&source_path, &input).expect("write input");
        let source_facts = match ffprobe(&source_path) {
            Ok(probe) => facts(&probe),
            Err(why) => {
                failures.push(format!("staggered ({late:?}): {why}"));
                continue;
            }
        };
        for kind in OUTPUTS {
            let what = format!("staggered ({late:?}) -> {}", kind.name);
            let found = run_bytes(&input, &opts(kind))
                .map_err(|error| format!("{what}: refused: {error}"))
                .and_then(|output| oracle_check(&what, kind, &source_facts, &output, &tools));
            if let Err(why) = found {
                failures.push(why);
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// `ts/h264-aac.ts` with its audio moved [`STAGGER_SECS`] later, muxed back to
/// MPEG-2 TS: the video leads and the audio starts a second in.
fn staggered_ts() -> Vec<u8> {
    let mut media = collect::media_from_ts(&read("ts/h264-aac.ts")).expect("demux TS");
    for track in media.tracks.iter_mut().filter(|t| t.spec.config.is_audio()) {
        let delta = STAGGER_SECS * i64::from(track.spec.timescale.get());
        for sample in &mut track.samples {
            if let Some(timing) = sample.timing.as_mut() {
                timing.shift(delta);
            }
        }
    }
    let mut mux = transmux::TsMuxStage::new(
        Some(transmux::DEFAULT_PSI_INTERVAL),
        u64::MAX,
        test_harness::limits::ts_max_pcr_fill(),
    );
    let mut ts = Vec::new();
    for output in
        collect::drive(&mut mux, &media, broadcast_core::stage::Instant::ZERO).expect("mux TS")
    {
        if let transmux::mux_stage::MuxOutput::Bytes(bytes) = output {
            ts.extend_from_slice(&bytes);
        }
    }
    ts
}

fn first_tfdt(segments: &Files, id: &str, number: u64) -> Result<u64, String> {
    let init = file(segments, &format!("init-stream{id}.m4s"))?;
    let chunk = file(segments, &format!("chunk-stream{id}-{number}.m4s"))?;
    mp4_of(init, &[chunk])?
        .tracks
        .first()
        .map(|track| track.start_decode_time)
        .ok_or_else(|| format!("chunk-stream{id}-{number}.m4s holds no track"))
}

/// Every Period of a DASH output states, for each Representation, a start that
/// is its first segment's `tfdt` (`S@t`) and a `@presentationTimeOffset` that
/// is the Period's own start on the media timeline, so a track that starts
/// later keeps its offset inside the Period (ISO/IEC 23009-1:2026 §5.3.9.6 and
/// §5.3.9.4.4, `private/specs-verified/dash/23009-1-2026/05-3-9-6-segment-timeline.md`
/// and `05-3-9-segment-information.md`: `S@t` minus `@presentationTimeOffset`
/// is the start relative to the Period), and the Period's duration is the span
/// from that earliest start to the latest end.
fn check_dash_periods(mpd: &broadcast_dash::Mpd, segments: &Files) -> Result<(), String> {
    const ROUNDING_SECS: f64 = 0.001;
    for (index, period) in mpd.periods.iter().enumerate() {
        let mut earliest = f64::MAX;
        let mut latest = 0.0f64;
        let mut offsets = Vec::new();
        for set in &period.adaptation_sets {
            for rep in &set.representations {
                let template = rep
                    .segment
                    .template
                    .as_ref()
                    .ok_or("a Representation has no SegmentTemplate")?;
                let timeline = template
                    .multi
                    .timeline
                    .as_ref()
                    .ok_or("a Period Representation states no timeline")?;
                let scale = f64::from(
                    template
                        .multi
                        .base
                        .timescale
                        .ok_or("the template states no @timescale")?
                        .get(),
                );
                let first = timeline
                    .entries
                    .first()
                    .and_then(|entry| entry.t)
                    .ok_or("the first S has no @t")?;
                let number = template.multi.start_number.unwrap_or(1);
                let tfdt = first_tfdt(segments, &rep.id, number)?;
                if first != tfdt {
                    return Err(format!(
                        "Period {index} Representation {}: the first S@t is {first}, the first segment's tfdt {tfdt}",
                        rep.id
                    ));
                }
                let offset = template.multi.base.presentation_time_offset.unwrap_or(0);
                offsets.push(offset as f64 / scale);
                let total: u64 = timeline
                    .entries
                    .iter()
                    .map(|entry| entry.d.unwrap_or(0) * (entry.r.max(0) as u64 + 1))
                    .sum();
                earliest = earliest.min(first as f64 / scale);
                latest = latest.max((first + total) as f64 / scale);
            }
        }
        if offsets
            .windows(2)
            .any(|w| (w[0] - w[1]).abs() > ROUNDING_SECS)
        {
            return Err(format!(
                "Period {index}: the Representations' presentationTimeOffsets differ in seconds: {offsets:?}"
            ));
        }
        if (offsets[0] - earliest).abs() > ROUNDING_SECS {
            return Err(format!(
                "Period {index}: presentationTimeOffset {} s is not the Period's earliest start {earliest} s",
                offsets[0]
            ));
        }
        let stated = period
            .duration
            .ok_or("a Period states no duration")?
            .as_secs_f64();
        if (stated - (latest - earliest)).abs() > ROUNDING_SECS {
            return Err(format!(
                "Period {index} states {stated} s but its Representations span {} s",
                latest - earliest
            ));
        }
    }
    Ok(())
}

/// A staggered start combined with a timeline break: the capture's audio starts
/// a second after its video, and the whole capture plays twice.
#[test]
fn cli_matrix_dash_staggered_start_with_a_timeline_break() {
    let one = staggered_ts();
    let input = [one.as_slice(), one.as_slice()].concat();
    let mut failures = Vec::new();
    let tool = test_fixtures::process::require_capability(
        test_fixtures::process::ffprobe_dash(),
        test_fixtures::process::REQUIRE_FFPROBE_DASH,
    );
    for kind in [OUTPUTS[3], OUTPUTS[4]] {
        for forward in [false, true] {
            let how = if forward { "forward" } else { "seekable" };
            let what = format!("staggered with a break -> {} ({how})", kind.name);
            let run = if forward {
                run_bytes_forward(&input, &opts(kind))
            } else {
                run_bytes(&input, &opts(kind))
            };
            let output = match run {
                Ok(output) => output,
                Err(error) => {
                    failures.push(format!("{what}: refused: {error}"));
                    continue;
                }
            };
            let Output::Manifest { text, segments } = &output else {
                failures.push(format!("{what}: not a manifest"));
                continue;
            };
            let mpd = match broadcast_dash::Mpd::parse_with(
                text.as_bytes(),
                &test_harness::limits::dash(),
            ) {
                Ok(mpd) => mpd,
                Err(error) => {
                    failures.push(format!("{what}: the MPD does not parse: {error}"));
                    continue;
                }
            };
            if mpd.periods.len() < 2 {
                failures.push(format!("{what}: the break opens no Period"));
            }
            if let Err(why) = check_dash_periods(&mpd, segments) {
                failures.push(format!("{what}: {why}"));
            }
            if let Some(tool) = &tool {
                let dir = scratch(&what.replace(['/', ' ', '>', '(', ')'], "_"));
                let entry = write_output(&dir, kind, &output);
                match ffprobe_with(tool, &entry) {
                    Ok(probe) => {
                        let found = facts(&probe);
                        if found.len() != 2 {
                            failures.push(format!(
                                "{what}: the DASH-capable ffprobe reads {} stream kinds, not video and audio",
                                found.len()
                            ));
                        }
                    }
                    Err(why) => failures.push(format!("{what}: {why}")),
                }
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// How far before the video's start the audio of [`audio_before_the_origin_input`]
/// begins, in seconds.
const EARLY_AUDIO_SECS: i64 = 2;

/// A transport stream whose video comes first, past the forward CLI's settle
/// budget, and whose audio follows with timestamps [`EARLY_AUDIO_SECS`] before
/// the video's start: a reader that starts the output on the video only learns
/// of the audio when the output has already begun.
fn audio_before_the_origin_input() -> Vec<u8> {
    use broadcast_core::stage::Stage;
    let mut media = collect::media_from_ts(&read("ts/h264-aac.ts")).expect("demux TS");
    let video = media
        .tracks
        .iter_mut()
        .find(|track| track.spec.config.is_video())
        .expect("a video track");
    let one_copy: Vec<_> = video.samples.clone();
    let copy_bytes: usize = one_copy.iter().map(|sample| sample.data.len()).sum();
    let first = one_copy[0].timing.and_then(|t| t.dts()).expect("a dts");
    let last = one_copy.last().expect("samples");
    let covered = last.timing.and_then(|t| t.dts()).expect("a dts") - first;
    let span = covered + covered / (one_copy.len() as i64 - 1);
    let copies = (3 * SETTLE_BUDGET_BYTES).div_ceil(copy_bytes);
    for copy in 1..copies {
        for sample in &one_copy {
            let mut sample = sample.clone();
            if let Some(timing) = sample.timing.as_mut() {
                timing.shift(span * copy as i64);
            }
            video.samples.push(sample);
        }
    }
    let video_shift = EARLY_AUDIO_SECS * i64::from(video.spec.timescale.get());
    for sample in &mut video.samples {
        if let Some(timing) = sample.timing.as_mut() {
            timing.shift(video_shift);
        }
    }
    let mut mux = transmux::FlvMuxStage::new();
    let now = broadcast_core::stage::Instant::ZERO;
    for track in &media.tracks {
        mux.feed(
            transmux::mux_stage::MuxInput::Track(Box::new(track.spec.clone())),
            now,
        )
        .expect("announce");
    }
    let mut ts = Vec::new();
    let mut take = |mux: &mut transmux::FlvMuxStage| {
        while let Some(output) = mux.poll() {
            if let transmux::mux_stage::MuxOutput::Bytes(bytes) = output {
                ts.extend_from_slice(&bytes);
            }
        }
    };
    for index in [0, 1].map(|n| {
        media
            .tracks
            .iter()
            .position(|t| t.spec.config.is_video() == (n == 0))
            .expect("a track")
    }) {
        let track = &media.tracks[index];
        for sample in &track.samples {
            mux.feed(
                transmux::mux_stage::MuxInput::Sample {
                    track: track.spec.track_id,
                    sample: sample.clone(),
                },
                now,
            )
            .expect("mux");
            take(&mut mux);
        }
    }
    mux.finish().expect("finish");
    take(&mut mux);
    ts
}

/// A track whose first sample comes after the forward output began, and
/// precedes the origin the other track set, cannot be placed before that
/// origin: the output has already started. It starts at the origin, the shift is
/// reported on standard error, and no sample is lost; the placement the output
/// states is the one the seekable read states for the same input.
#[test]
fn a_track_first_heard_before_the_origin_starts_there_with_a_warning() {
    use std::io::Write;
    let input = audio_before_the_origin_input();
    let source = collect_input(Container::Flv, &input);
    let dir = scratch("before-origin");
    let forward_out = dir.join("forward.cmaf");
    let mut child = std::process::Command::new(env!("CARGO_BIN_EXE_transmux"))
        .args(["-", "-o"])
        .arg(&forward_out)
        .args(["-f", "cmaf"])
        .stdin(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("spawn the transmux binary");
    child
        .stdin
        .take()
        .expect("a piped stdin")
        .write_all(&input)
        .expect("feed the input");
    let run = child.wait_with_output().expect("wait for the binary");
    let stderr = String::from_utf8_lossy(&run.stderr);
    assert!(run.status.success(), "the forward run failed: {stderr}");
    assert!(
        stderr.contains("first appeared")
            && stderr.contains("ticks before the output's origin and starts at the origin"),
        "the shift is reported: {stderr}"
    );
    let file = dir.join("input.flv");
    std::fs::write(&file, &input).expect("write the input");
    let seekable_out = dir.join("seekable.cmaf");
    let seekable = std::process::Command::new(env!("CARGO_BIN_EXE_transmux"))
        .arg(&file)
        .arg("-o")
        .arg(&seekable_out)
        .args(["-f", "cmaf"])
        .output()
        .expect("spawn the transmux binary");
    assert!(seekable.status.success());
    assert!(
        !String::from_utf8_lossy(&seekable.stderr).contains("ticks before the output's origin"),
        "the seekable read knows every start and warns of none"
    );
    let read_cmaf = |path: &Path| {
        collect::media_from_mp4(
            &std::fs::read(path).expect("read the output"),
            CollectMode::Seekable,
        )
        .expect("the output demuxes")
    };
    let forward = read_cmaf(&forward_out);
    let seeked = read_cmaf(&seekable_out);
    let mut forward_starts = first_decode_secs(&forward);
    let mut seekable_starts = first_decode_secs(&seeked);
    forward_starts.sort_by(|a, b| a.0.cmp(&b.0));
    seekable_starts.sort_by(|a, b| a.0.cmp(&b.0));
    assert_eq!(
        forward_starts, seekable_starts,
        "forward and seekable place the tracks alike"
    );
    let source_starts = first_decode_secs(&source);
    assert!(
        source_starts.iter().any(|(_, secs)| *secs
            < source_starts
                .iter()
                .map(|(_, s)| *s)
                .fold(f64::MIN, f64::max)),
        "the input starts one track before the other: {source_starts:?}"
    );
    let counts = |media: &Collected| {
        let mut shape: Vec<(&'static str, usize)> = media
            .tracks
            .iter()
            .filter(is_av)
            .map(|track| (track.spec.config.name(), track.samples.len()))
            .collect();
        shape.sort_unstable();
        shape
    };
    assert_eq!(
        counts(&forward),
        counts(&source),
        "no sample is lost to the shift"
    );
}

#[test]
fn cli_matrix_lossy_dash_every_period_names_every_track() {
    let input = test_fixtures::read("ts/m6-discontinuity.ts");
    let mut options = opts(OUTPUTS[3]);
    options.damaged_units = UnitLossPolicy::DeliverFlagged;
    let output = run_bytes(&input, &options).expect("DASH packaging");
    let Output::Manifest { text, segments } = &output else {
        panic!("the DASH run wrote no manifest");
    };
    let mpd = broadcast_dash::Mpd::parse_with(text.as_bytes(), &test_harness::limits::dash())
        .expect("parse MPD");
    let back = read_back(OUTPUTS[3], &output)
        .expect("read back DASH")
        .media;
    let reps: Vec<usize> = mpd
        .periods
        .iter()
        .map(|period| {
            period
                .adaptation_sets
                .iter()
                .map(|set| set.representations.len())
                .sum()
        })
        .collect();
    assert_eq!(
        reps,
        vec![back.tracks.len(); mpd.periods.len()],
        "the files hold {} tracks; MPD period Representation counts {reps:?}",
        back.tracks.len()
    );
    assert!(!segments.is_empty());
}

#[test]
fn cli_matrix_doubled_lossless_ll_hls_extinf_matches_media() {
    let one = test_fixtures::read("ts/lossless-synthetic.ts");
    let input = [one.as_slice(), one.as_slice()].concat();
    let output = run_bytes(&input, &opts(OUTPUTS[10])).expect("LL-HLS packaging");
    let Output::Manifest { text, segments } = &output else {
        panic!("the LL-HLS run wrote no manifest");
    };
    let playlist = parse_playlist(text).expect("parse playlist");
    let init = file(segments, "init.mp4").expect("init segment");
    let discontinuity_segments: Vec<_> = playlist
        .segments
        .iter()
        .filter(|segment| segment.discontinuous)
        .map(|segment| segment.uri.clone())
        .collect();
    let source = collect::media_from_ts(&input).expect("demux source");
    let expected = preferred_tracks(&source)
        .iter()
        .map(|track| presentation_secs(track))
        .fold(f64::MIN, f64::max);
    let frame = preferred_tracks(&source)
        .iter()
        .map(|track| frame_secs(track))
        .fold(f64::MIN, f64::max);
    assert!(
        !discontinuity_segments.is_empty(),
        "the timeline break must carry #EXT-X-DISCONTINUITY"
    );
    assert!(
        (playlist_secs(&playlist) - expected).abs() <= frame + 0.001,
        "the playlist sums to {:.3} s but the media lasts {expected:.3} s (one frame {frame:.3} s)",
        playlist_secs(&playlist)
    );
    for segment in &playlist.segments {
        let bytes = file(segments, &segment.uri).expect("media segment");
        let media = mp4_of(init, &[bytes]).expect("demux segment");
        let duration = preferred_tracks(&media)
            .iter()
            .map(|track| presentation_secs(track))
            .fold(f64::MIN, f64::max);
        assert!(
            (segment.duration.get() - duration).abs() <= 0.04 + 0.001,
            "{}: EXTINF {:.3} s but media lasts {duration:.3} s",
            segment.uri,
            segment.duration.get()
        );
    }
}

#[test]
fn cli_matrix_doubled_lossless_ll_hls_msv_agrees() {
    if !test_fixtures::process::msv::available() {
        eprintln!(
            "SKIP cli_matrix_doubled_lossless_ll_hls_msv_agrees: mediastreamvalidator is not installed"
        );
        return;
    }
    let one = test_fixtures::read("ts/lossless-synthetic.ts");
    let input = [one.as_slice(), one.as_slice()].concat();
    let output = run_bytes(&input, &opts(OUTPUTS[10])).expect("LL-HLS packaging");
    let dir = scratch("doubled-lossless-ll-hls-msv");
    write_output(&dir, OUTPUTS[10], &output);
    let json = test_fixtures::process::msv::MsvRun::new(&dir, "out.m3u8")
        .timeout(std::time::Duration::from_secs(60))
        .deadline(std::time::Duration::from_secs(120))
        .run();
    let errors: Vec<_> = test_fixtures::process::msv::findings(&json)
        .into_iter()
        .filter(|(_, level, comment)| *level <= 1 && comment != MSV_RENDITION_REPORT_COMMENT)
        .collect();
    assert!(errors.is_empty(), "mediastreamvalidator: {errors:?}");
}

struct DropSamples {
    target: Option<usize>,
    target_id: Option<TrackId>,
    announced: usize,
    ready: std::collections::VecDeque<MuxInput>,
}

impl DropSamples {
    fn new(target: Option<usize>) -> Self {
        Self {
            target,
            target_id: None,
            announced: 0,
            ready: std::collections::VecDeque::new(),
        }
    }
}

impl Stage for DropSamples {
    type In<'a> = MuxInput;
    type Out = MuxInput;
    type Error = transmux::Error;

    fn feed(&mut self, input: MuxInput, _now: Instant) -> transmux::Result<()> {
        let drop = match &input {
            MuxInput::Track(spec) => {
                let drop = self.target == Some(self.announced);
                if drop {
                    self.target_id = Some(spec.track_id);
                }
                self.announced += 1;
                drop
            }
            MuxInput::Sample { track, .. } => {
                self.target.is_none() || Some(*track) == self.target_id
            }
            _ => false,
        };
        if !drop {
            self.ready.push_back(input);
        }
        Ok(())
    }

    fn poll(&mut self) -> Option<MuxInput> {
        self.ready.pop_front()
    }

    fn finish(&mut self) -> transmux::Result<()> {
        Ok(())
    }
}

#[test]
fn mkv_empty_track_is_readable() {
    if !test_fixtures::process::tool_available("ffprobe", "-version") {
        assert!(!require_tools(), "REQUIRE_FFPROBE=1 but ffprobe is missing");
        eprintln!("SKIP mkv_empty_track_is_readable: ffprobe is not installed");
        return;
    }
    let input = read("mkv/h264-aac.mkv");
    let source = collect::media_from_matroska(&input, CollectMode::Seekable).expect("demux source");
    assert_eq!(source.tracks.len(), 2, "fixture must have two tracks");
    let dir = scratch("mkv-empty-track");
    for case in ["all-empty", "video-empty", "audio-empty"] {
        let target = match case {
            "video-empty" => Some(0),
            "audio-empty" => Some(1),
            _ => None,
        };
        let output = run_bytes_with(
            &input,
            &opts(OUTPUTS[7]),
            DropSamples::new(target),
            u64::try_from(input.len()).unwrap_or(u64::MAX),
        )
        .unwrap_or_else(|error| panic!("{case}: MKV packaging: {error}"));
        let Output::Bytes(bytes) = output else {
            panic!("{case}: MKV output is not a byte stream");
        };
        let path = dir.join(format!("{case}.mkv"));
        std::fs::write(&path, &bytes).expect("write MKV");
        let probe = ffprobe(&path).unwrap_or_else(|error| panic!("{case}: {error}"));
        let streams = probe
            .get("streams")
            .and_then(Value::as_array)
            .expect("ffprobe streams");
        assert_eq!(streams.len(), 2, "{case}: ffprobe lists both tracks");
        let read_back = collect::media_from_matroska(&bytes, CollectMode::Seekable)
            .unwrap_or_else(|error| panic!("{case}: Matroska read-back: {error}"));
        assert_eq!(read_back.tracks.len(), 2, "{case}: both tracks announced");
    }
}
